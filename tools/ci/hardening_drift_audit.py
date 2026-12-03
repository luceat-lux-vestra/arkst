#!/usr/bin/env python3
"""Compose Arkst's canonical hardening controls into one read-mostly drift audit."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

ROOT = Path(__file__).resolve().parents[2]
GATE_POLICY = ROOT / ".github" / "gate-policy.toml"
WORKFLOWS = ROOT / ".github" / "workflows"


class AuditInfrastructureError(RuntimeError):
    pass


@dataclass(frozen=True)
class Finding:
    control: str
    details: str

    def json(self) -> dict[str, str]:
        return {"control": self.control, "details": self.details}


class GitHubReadClient:
    def __init__(self, repository: str, token: str) -> None:
        self.base = f"https://api.github.com/repos/{repository}"
        self.headers = {
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "arkst-hardening-drift-audit",
        }

    def get(self, path: str) -> Any:
        request = urllib.request.Request(self.base + path, headers=self.headers, method="GET")
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                body = response.read()
                return json.loads(body) if body else None
        except (urllib.error.URLError, TimeoutError) as exc:
            raise AuditInfrastructureError(f"GET {path} failed: {exc}") from exc
        except urllib.error.HTTPError as exc:
            raise AuditInfrastructureError(f"GET {path} failed with HTTP {exc.code}") from exc

    def optional(self, path: str) -> tuple[int, Any | None]:
        request = urllib.request.Request(self.base + path, headers=self.headers, method="GET")
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                body = response.read()
                return response.status, json.loads(body) if body else None
        except urllib.error.HTTPError as exc:
            if exc.code in {401, 403, 404}:
                return exc.code, None
            raise AuditInfrastructureError(f"GET {path} failed with HTTP {exc.code}") from exc
        except (urllib.error.URLError, TimeoutError) as exc:
            raise AuditInfrastructureError(f"GET {path} failed: {exc}") from exc


def _run(argv: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        argv,
        cwd=ROOT,
        check=False,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )


def _command_check(
    control: str,
    argv: list[str],
    run: Callable[[list[str]], subprocess.CompletedProcess[str]],
) -> list[Finding]:
    completed = run(argv)
    if completed.returncode == 0:
        return []
    detail = completed.stdout.strip() or f"exit {completed.returncode}"
    return [Finding(control, detail[-8000:])]


def canonical_static_checks(
    run: Callable[[list[str]], subprocess.CompletedProcess[str]] = _run,
) -> list[Finding]:
    checks = [
        (
            "distribution-policy",
            [sys.executable, "tools/ci/verify_distribution_policy.py"],
        ),
        (
            "release-codeql-policy",
            [sys.executable, "tools/ci/verify_release_codeql_policy.py"],
        ),
        (
            "workflow-security",
            [sys.executable, "tools/ci/verify_workflow_security.py"],
        ),
        (
            "reference-provenance-tests",
            [sys.executable, "tools/ci/test_reference_provenance.py"],
        ),
        (
            "reference-provenance",
            [sys.executable, "tools/verify_reference_provenance.py"],
        ),
        (
            "upstream-ingestion-guards",
            [sys.executable, "tools/ci/test_upstream_quarkdown_ingestion.py"],
        ),
        (
            "license-provenance-tests",
            [sys.executable, "tools/ci/test_verify_license_provenance.py"],
        ),
        (
            "license-provenance",
            [sys.executable, "tools/ci/verify_license_provenance.py"],
        ),
    ]
    findings: list[Finding] = []
    for control, argv in checks:
        findings.extend(_command_check(control, argv, run))
    findings.extend(check_codeql_authority())
    findings.extend(check_supply_chain_authority())
    findings.extend(check_governance_docs_and_ownership())
    return findings


def _codeql_job_block(source: str, job: str) -> str:
    match = re.search(rf"(?ms)^  {re.escape(job)}:\n(?P<body>.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", source)
    return match.group(0) if match else ""

def _codeql_action_pins(source: str) -> dict[str, list[str]]:
    found = {"init": [], "analyze": []}
    for match in re.finditer(r"github/codeql-action/(init|analyze)@([0-9a-f]{40})(?:\s+#.*)?", source):
        found[match.group(1)].append(match.group(2))
    return found

def check_codeql_authority(root: Path = ROOT) -> list[Finding]:
    """Keep one production evidence authority plus one constrained PR runtime adapter."""
    findings = []
    try:
        with (root / ".github" / "gate-policy.toml").open("rb") as stream:
            policy = tomllib.load(stream)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        return [Finding("codeql-authority", f"cannot load gate policy: {exc}")]
    if [x for x in policy.get("producer", []) if x.get("workflow") == ".github/workflows/codeql.yml"]:
        findings.append(Finding("codeql-authority", "production CodeQL must not be a PR-time gate producer"))
    adapters = [x for x in policy.get("producer", []) if x.get("workflow") == ".github/workflows/ci.yml" and x.get("job") == "codeql_runtime"]
    if len(adapters) != 1 or adapters[0].get("classification") != "merge_component" or adapters[0].get("contexts") != ["codeql-runtime"] or adapters[0].get("always_present") is not True:
        findings.append(Finding("codeql-authority", "canonical PR CodeQL runtime adapter is not registered as one always-present merge component"))
    consumers=[]
    for path in sorted((root / ".github" / "workflows").glob("*.y*ml")):
        try: workflow_source=path.read_text(encoding="utf-8")
        except OSError as exc:
            findings.append(Finding("codeql-authority", f"cannot read {path}: {exc}")); continue
        if "github/codeql-action/" in workflow_source: consumers.append(path.relative_to(root).as_posix())
    if consumers != [".github/workflows/ci.yml", ".github/workflows/codeql.yml"]:
        findings.append(Finding("codeql-authority", f"CodeQL consumers must be exactly production codeql.yml plus canonical ci.yml adapter, found {consumers!r}"))
    try: source=(root/".github/workflows/codeql.yml").read_text(encoding="utf-8")
    except OSError as exc: return findings+[Finding("codeql-authority",f"cannot read codeql workflow: {exc}")]
    try: ci=(root/".github/workflows/ci.yml").read_text(encoding="utf-8")
    except OSError as exc: return findings+[Finding("codeql-authority",f"cannot read canonical CI workflow: {exc}")]
    if re.search(r"(?m)^  (?:pull_request|pull_request_target|push):",source): findings.append(Finding("codeql-authority","routine PR/push CodeQL trigger reintroduced"))
    for fragment in ["run-name: CodeQL source","workflow_dispatch:","candidate_sha:","schedule:","language: [actions, rust]","build-mode: none","security-events: write","upload: always","persist-credentials: false",'GITHUB_REF" = "refs/heads/main',"compare/${EXPECTED_SHA}...${remote_main}","merge_base_commit.sha","base_commit.sha","source-identity.json","codeql-source-","cancel-in-progress: false","steps.analyze.outputs.sarif-output","release-codeql-verdict.py","retention-days: 90"]:
        if fragment not in source: findings.append(Finding("codeql-authority",f"CodeQL exact-SHA evidence contract missing {fragment!r}"))
    pp=_codeql_action_pins(source)
    if len(pp["init"])!=1 or len(pp["analyze"])!=1 or pp["init"][0]!=pp["analyze"][0]: findings.append(Finding("codeql-authority","production CodeQL init/analyze immutable pin contract drifted"))
    adapter=_codeql_job_block(ci,"codeql_runtime")
    if not adapter: findings.append(Finding("codeql-authority","canonical ci.yml CodeQL runtime adapter is missing")); return findings
    for fragment in ["name: codeql-runtime","needs: [scope]","contents: read","pull-requests: read","github.event.pull_request.head.repo.full_name","github.event.pull_request.head.sha","persist-credentials: false","languages: actions","build-mode: none",'category: "/language:actions"',"upload: never","runner.temp","trusted-codeql-runtime-validation.py verify"]:
        if fragment not in adapter: findings.append(Finding("codeql-authority",f"PR CodeQL runtime adapter missing {fragment!r}"))
    if ("if: "+"$"+"{{ always() }}") not in adapter: findings.append(Finding("codeql-authority","PR CodeQL runtime adapter must be always-present"))
    for forbidden in ("security-events: write","actions: write","id-token: write","packages: write","pull_request_target","upload-artifact@","upload: always"):
        if forbidden in adapter: findings.append(Finding("codeql-authority",f"PR CodeQL runtime adapter gained forbidden authority {forbidden!r}"))
    ap=_codeql_action_pins(adapter)
    if len(ap["init"])!=1 or len(ap["analyze"])!=1 or ap["init"][0]!=ap["analyze"][0] or len(pp["init"])!=1 or ap["init"][0]!=pp["init"][0]: findings.append(Finding("codeql-authority","PR CodeQL runtime immutable pin does not match production"))
    if "codeql_runtime" not in _codeql_job_block(ci,"merge_gate"): findings.append(Finding("codeql-authority","Merge Gate does not directly depend on codeql_runtime"))
    return findings

def check_supply_chain_authority(root: Path = ROOT) -> list[Finding]:
    workflow_path = root / ".github" / "workflows" / "security.yml"
    component_path = root / ".github" / "workflows" / "security-audit.yml"
    action_path = root / ".github" / "actions" / "cargo-deny-prebuilt" / "action.yml"
    findings: list[Finding] = []

    try:
        workflow = workflow_path.read_text(encoding="utf-8")
    except OSError as exc:
        return [Finding("supply-chain-authority", f"cannot read security workflow: {exc}")]

    workflow_required = [
        "schedule:",
        "workflow_dispatch:",
        "uses: ./.github/workflows/security-audit.yml",
        "report-failure:",
        "issues: write",
        "<!-- arkst-owned:scheduled-supply-chain-failure -->",
        "force_failure",
    ]
    findings.extend(
        Finding("supply-chain-authority", f"security workflow missing {fragment!r}")
        for fragment in workflow_required
        if fragment not in workflow
    )
    if "pull_request:" in workflow or "workflow_call:" in workflow:
        findings.append(
            Finding(
                "supply-chain-authority",
                "privileged security wrapper must remain scheduled/manual only",
            )
        )

    try:
        component = component_path.read_text(encoding="utf-8")
    except OSError as exc:
        findings.append(
            Finding("supply-chain-authority", f"cannot read security audit component: {exc}")
        )
        component = ""

    component_required = [
        "workflow_call:",
        "runs-on: ubuntu-26.04-arm",
        "uses: ./.github/actions/cargo-deny-prebuilt",
        "arguments: --all-features",
        "force_failure",
    ]
    findings.extend(
        Finding("supply-chain-authority", f"security audit component missing {fragment!r}")
        for fragment in component_required
        if fragment not in component
    )
    if "issues: write" in component:
        findings.append(
            Finding(
                "supply-chain-authority",
                "read-only security audit component must not request issues: write",
            )
        )

    try:
        action = action_path.read_text(encoding="utf-8")
    except OSError as exc:
        findings.append(
            Finding("supply-chain-authority", f"cannot read cargo-deny local action: {exc}")
        )
        return findings

    action_required = [
        'version="0.20.2"',
        'target="aarch64-unknown-linux-musl"',
        'expected_sha256="995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"',
        'test "$RUNNER_ARCH" = "ARM64"',
        "sha256sum --check --strict",
    ]
    findings.extend(
        Finding("supply-chain-authority", f"cargo-deny local action missing {fragment!r}")
        for fragment in action_required
        if fragment not in action
    )
    if "x86_64" in action:
        findings.append(
            Finding("supply-chain-authority", "cargo-deny local action reintroduced x86_64")
        )
    return findings


def check_governance_docs_and_ownership(root: Path = ROOT) -> list[Finding]:
    findings: list[Finding] = []
    required_files = [
        "CODE_OF_CONDUCT.md",
        "SECURITY.md",
        ".github/CODEOWNERS",
        ".github/workflows/issue-labeler.yml",
        ".github/workflows/pr-labeler.yml",
    ]
    for rel in required_files:
        if not (root / rel).is_file():
            findings.append(Finding("governance-files", f"required file missing: {rel}"))

    try:
        security = (root / "SECURITY.md").read_text(encoding="utf-8")
        if "/security/advisories/new" not in security:
            findings.append(
                Finding("security-reporting", "SECURITY.md no longer points to private vulnerability reporting")
            )
        if "Do not report security vulnerabilities via public GitHub issues" not in security:
            findings.append(
                Finding("security-reporting", "SECURITY.md lost the public-issue prohibition")
            )
    except OSError as exc:
        findings.append(Finding("security-reporting", f"cannot read SECURITY.md: {exc}"))

    try:
        codeowners = (root / ".github" / "CODEOWNERS").read_text(encoding="utf-8")
        required_owner_paths = [
            "/.github/ @luceat-lux-vestra",
            "/Cargo.toml @luceat-lux-vestra",
            "/Cargo.lock @luceat-lux-vestra",
            "/deny.toml @luceat-lux-vestra",
            "/LICENSE @luceat-lux-vestra",
            "/NOTICE @luceat-lux-vestra",
        ]
        for line in required_owner_paths:
            if line not in codeowners:
                findings.append(Finding("codeowners", f"sensitive ownership rule missing: {line}"))
    except OSError as exc:
        findings.append(Finding("codeowners", f"cannot read CODEOWNERS: {exc}"))

    try:
        labeler = (root / ".github" / "workflows" / "issue-labeler.yml").read_text(
            encoding="utf-8"
        )
        for label in ("type:task", "area:ci", "priority:normal"):
            if label not in labeler:
                findings.append(Finding("label-automation", f"managed label definition missing: {label}"))
        required_dispatch_fragments = (
            "workflow_dispatch:",
            "dry_run:",
            "backfill:",
            "DRY_RUN:",
            "BACKFILL:",
            "if (!dryRun)",
            "name !== explicitType && !dryRun",
            "if (!dryRun && uniqueAdd.length)",
            "Mutating backfill must run from",
        )
        for fragment in required_dispatch_fragments:
            if fragment not in labeler:
                findings.append(
                    Finding("label-automation", f"issue reconciliation safety contract missing: {fragment}")
                )
        if not re.search(r"(?ms)^      dry_run:\n.*?^        default: true\s*$", labeler):
            findings.append(
                Finding("label-automation", "issue reconciliation dry_run must default to true")
            )
        if not re.search(r"(?ms)^      backfill:\n.*?^        default: false\s*$", labeler):
            findings.append(
                Finding("label-automation", "issue reconciliation backfill must default to false")
            )
        expected_mutations = {
            "github.rest.issues.updateLabel": 1,
            "github.rest.issues.createLabel": 1,
            "github.rest.issues.removeLabel": 1,
            "github.rest.issues.addLabels": 1,
        }
        for call, expected_count in expected_mutations.items():
            observed = labeler.count(call)
            if observed != expected_count:
                findings.append(
                    Finding(
                        "label-automation",
                        f"issue labeler mutation surface drifted for {call}: expected {expected_count}, got {observed}",
                    )
                )
        if not re.search(
            r"(?m)^permissions:\n  contents: read\n(?:\n)*(?=\S)",
            labeler,
        ):
            findings.append(
                Finding(
                    "label-automation",
                    "issue labeler workflow must keep top-level permissions read-only",
                )
            )
        classify_match = re.search(
            r"(?ms)^  classify:\n(?P<body>.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)",
            labeler,
        )
        classify_block = classify_match.group("body") if classify_match else ""
        permissions_match = re.search(
            r"(?ms)^    permissions:\n(?P<body>(?:      [^\n]*(?:\n|\Z))*)",
            classify_block,
        )
        classify_permissions: dict[str, str] = {}
        if permissions_match:
            for line in permissions_match.group("body").splitlines():
                stripped = line.strip()
                if not stripped or stripped.startswith("#") or ":" not in stripped:
                    continue
                key, value = stripped.split(":", 1)
                classify_permissions[key.strip()] = value.strip()
        if classify_permissions != {"contents": "read", "issues": "write"}:
            findings.append(
                Finding(
                    "label-automation",
                    "issue labeler must isolate exactly contents:read and issues:write to the classify job",
                )
            )
    except OSError as exc:
        findings.append(Finding("label-automation", f"cannot read issue labeler: {exc}"))
    return findings


def _ruleset_by_name(client: GitHubReadClient, name: str) -> dict[str, Any]:
    raw = client.get("/rulesets")
    if not isinstance(raw, list):
        raise AuditInfrastructureError("rulesets endpoint returned a non-list payload")
    matches = [item for item in raw if isinstance(item, dict) and item.get("name") == name]
    if len(matches) != 1:
        raise AuditInfrastructureError(
            f"expected exactly one live ruleset named {name!r}, found {len(matches)}"
        )
    ruleset_id = matches[0].get("id")
    if not isinstance(ruleset_id, int):
        raise AuditInfrastructureError(f"ruleset {name!r} has no numeric id")
    detail = client.get(f"/rulesets/{ruleset_id}")
    if not isinstance(detail, dict):
        raise AuditInfrastructureError(f"ruleset {name!r} detail is not an object")
    return detail


def check_tag_ruleset(ruleset: dict[str, Any]) -> tuple[list[Finding], list[dict[str, str]]]:
    findings: list[Finding] = []
    manual: list[dict[str, str]] = []
    if ruleset.get("target") != "tag":
        findings.append(Finding("release-tag-ruleset", f"target is {ruleset.get('target')!r}, expected 'tag'"))
    if ruleset.get("enforcement") != "active":
        findings.append(
            Finding("release-tag-ruleset", f"enforcement is {ruleset.get('enforcement')!r}, expected 'active'")
        )
    include = ruleset.get("conditions", {}).get("ref_name", {}).get("include", [])
    if include != ["refs/tags/v*"]:
        findings.append(Finding("release-tag-ruleset", f"include drift: {include!r}"))
    types = {item.get("type") for item in ruleset.get("rules", []) if isinstance(item, dict)}
    if types != {"deletion", "update"}:
        findings.append(Finding("release-tag-ruleset", f"rule types drift: {sorted(types)!r}"))
    if "bypass_actors" in ruleset:
        if ruleset.get("bypass_actors"):
            findings.append(Finding("release-tag-ruleset", "bypass actors are configured"))
    else:
        manual.append(
            {
                "control": "release-tag-ruleset.bypass-actors",
                "reason": "low-privilege ruleset response omitted bypass_actors",
            }
        )
    if "current_user_can_bypass" in ruleset and ruleset.get("current_user_can_bypass") != "never":
        findings.append(
            Finding(
                "release-tag-ruleset",
                f"current_user_can_bypass={ruleset.get('current_user_can_bypass')!r}",
            )
        )
    return findings, manual


def check_repository_settings(repository: dict[str, Any]) -> list[Finding]:
    expected = {
        "visibility": "public",
        "default_branch": "main",
        "allow_squash_merge": True,
        "allow_merge_commit": False,
        "allow_rebase_merge": False,
        "delete_branch_on_merge": True,
        "allow_update_branch": True,
        "squash_merge_commit_title": "PR_TITLE",
        "squash_merge_commit_message": "PR_BODY",
        "has_wiki": False,
        "has_discussions": False,
    }
    findings: list[Finding] = []
    for key, value in expected.items():
        if key not in repository:
            raise AuditInfrastructureError(f"repository readback omitted required field {key!r}")
        if repository[key] != value:
            findings.append(
                Finding("repository-settings", f"{key}: expected {value!r}, got {repository[key]!r}")
            )
    return findings


def _optional_security_checks(
    client: GitHubReadClient, repository: dict[str, Any]
) -> tuple[list[Finding], list[dict[str, str]]]:
    findings: list[Finding] = []
    manual: list[dict[str, str]] = []

    security = repository.get("security_and_analysis")
    if isinstance(security, dict):
        for key in ("secret_scanning", "secret_scanning_push_protection"):
            value = security.get(key)
            if isinstance(value, dict) and value.get("status") != "enabled":
                findings.append(
                    Finding("security-settings", f"{key} expected enabled, got {value.get('status')!r}")
                )
    else:
        manual.append(
            {
                "control": "secret-scanning-and-push-protection",
                "reason": "repository readback omitted security_and_analysis",
            }
        )

    status, payload = client.optional("/private-vulnerability-reporting")
    if status == 200:
        if not isinstance(payload, dict) or payload.get("enabled") is not True:
            findings.append(
                Finding("private-vulnerability-reporting", f"expected enabled=true, got {payload!r}")
            )
    else:
        manual.append(
            {
                "control": "private-vulnerability-reporting",
                "reason": f"scheduled token readback unavailable (HTTP {status})",
            }
        )

    status, payload = client.optional("/dependency-graph/sbom")
    if status == 200:
        if not isinstance(payload, dict) or not isinstance(payload.get("sbom"), dict):
            raise AuditInfrastructureError("dependency graph SBOM readback was malformed")
    else:
        manual.append(
            {
                "control": "dependency-graph",
                "reason": f"scheduled token readback unavailable (HTTP {status})",
            }
        )

    manual.extend(
        [
            {
                "control": "codeql-default-setup-disabled",
                "reason": "Administration readback is intentionally not delegated to the scheduled GITHUB_TOKEN",
            },
            {
                "control": "actions-token-fork-and-allowlist-policy",
                "reason": "Administration readback remains an explicit manual control; no privileged PAT is introduced",
            },
        ]
    )
    return findings, manual


def main_bypass_manual_readback(ruleset: dict[str, Any]) -> list[dict[str, str]]:
    if "bypass_actors" in ruleset:
        return []
    return [{
        "control": "protect-main-ruleset.bypass-actors",
        "reason": "low-privilege ruleset response omitted bypass_actors",
    }]


def live_checks(
    client: GitHubReadClient,
    run: Callable[[list[str]], subprocess.CompletedProcess[str]] = _run,
) -> tuple[list[Finding], list[dict[str, str]]]:
    findings: list[Finding] = []
    manual: list[dict[str, str]] = []

    repository = client.get("")
    if not isinstance(repository, dict):
        raise AuditInfrastructureError("repository endpoint returned a non-object payload")
    findings.extend(check_repository_settings(repository))

    main_ruleset = _ruleset_by_name(client, "Protect main")
    manual.extend(main_bypass_manual_readback(main_ruleset))
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "ruleset.json"
        path.write_text(json.dumps(main_ruleset), encoding="utf-8")
        findings.extend(
            _command_check(
                "protect-main-ruleset",
                [
                    sys.executable,
                    "tools/ci/verify_gate_policy.py",
                    "verify",
                    "--ruleset-json",
                    str(path),
                ],
                run,
            )
        )

    tag_ruleset = _ruleset_by_name(client, "Protect immutable release tags")
    tag_findings, tag_manual = check_tag_ruleset(tag_ruleset)
    findings.extend(tag_findings)
    manual.extend(tag_manual)

    security_findings, security_manual = _optional_security_checks(client, repository)
    findings.extend(security_findings)
    manual.extend(security_manual)
    return findings, manual


def classification(policy_findings: list[Finding], infrastructure: list[Finding]) -> str:
    if infrastructure:
        return "infrastructure-failure"
    if policy_findings:
        return "policy-drift"
    return "clean"


def result_payload(
    policy_findings: list[Finding],
    infrastructure: list[Finding],
    manual: list[dict[str, str]],
) -> dict[str, Any]:
    return {
        "schema_version": 1,
        "classification": classification(policy_findings, infrastructure),
        "policy_findings": [item.json() for item in policy_findings],
        "infrastructure_failures": [item.json() for item in infrastructure],
        "manual_readback": manual,
    }


def synthetic(mode: str) -> dict[str, Any]:
    manual = [
        {
            "control": "synthetic-manual-readback",
            "reason": "fixture proving explicit manual coverage inventory",
        }
    ]
    if mode == "clean":
        return result_payload([], [], manual)
    if mode == "policy-drift":
        return result_payload([Finding("synthetic", "safe synthetic policy drift")], [], manual)
    if mode == "infrastructure-failure":
        return result_payload([], [Finding("synthetic", "safe synthetic readback failure")], manual)
    raise ValueError(mode)


def run_live() -> dict[str, Any]:
    findings = canonical_static_checks()
    infrastructure: list[Finding] = []
    manual: list[dict[str, str]] = []
    repository = os.environ.get("GITHUB_REPOSITORY")
    token = os.environ.get("GITHUB_TOKEN")
    if not repository or not token:
        infrastructure.append(
            Finding("live-readback", "GITHUB_REPOSITORY and GITHUB_TOKEN are required")
        )
        return result_payload(findings, infrastructure, manual)
    try:
        live_findings, manual = live_checks(GitHubReadClient(repository, token))
        findings.extend(live_findings)
    except (AuditInfrastructureError, OSError, json.JSONDecodeError) as exc:
        infrastructure.append(Finding("live-readback", str(exc)))
    return result_payload(findings, infrastructure, manual)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--mode",
        choices=("live", "clean", "policy-drift", "infrastructure-failure"),
        default="live",
    )
    args = parser.parse_args()
    try:
        payload = run_live() if args.mode == "live" else synthetic(args.mode)
    except (OSError, ValueError, tomllib.TOMLDecodeError) as exc:
        payload = result_payload([], [Finding("audit-runner", str(exc))], [])
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(payload, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
