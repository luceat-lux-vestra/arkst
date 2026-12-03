#!/usr/bin/env python3
from __future__ import annotations

import base64
import importlib.util
import json
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, HERE / filename)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


AUDIT = load("arkst_hardening_drift_audit", "hardening_drift_audit.py")
REPORT = load("arkst_hardening_drift_report", "report_hardening_drift.py")


class FakeIssueClient:
    def __init__(self, issues=None):
        self.issues = list(issues or [])
        self.created = []
        self.updated = []
        self.comments = []

    def find_owned(self, marker):
        return list(self.issues)

    def create_issue(self, title, body, labels):
        self.created.append((title, body, labels))
        return 77

    def update_issue(self, number, *, body=None, state=None):
        self.updated.append((number, body, state))

    def comment(self, number, body):
        self.comments.append((number, body))


def good_main_ruleset():
    contexts = ["Merge Gate"]
    return {
        "name": "Protect main",
        "source": "fixture/arkst",
        "source_type": "Repository",
        "target": "branch",
        "enforcement": "active",
        "bypass_actors": [],
        "conditions": {"ref_name": {"include": ["refs/heads/main"], "exclude": []}},
        "rules": [
            {"type": "deletion"},
            {"type": "non_fast_forward"},
            {"type": "required_linear_history"},
            {
                "type": "pull_request",
                "parameters": {
                    "required_approving_review_count": 0,
                    "dismiss_stale_reviews_on_push": True,
                    "required_reviewers": [],
                    "require_code_owner_review": False,
                    "require_last_push_approval": False,
                    "allowed_merge_methods": ["squash"],
                    "required_review_thread_resolution": True,
                    "require_extra_approval_for_unattributed_changes": True,
                },
            },
            {
                "type": "required_status_checks",
                "parameters": {
                    "strict_required_status_checks_policy": False,
                    "do_not_enforce_on_create": False,
                    "required_status_checks": [
                        {"context": context, "integration_id": 15368}
                        for context in contexts
                    ],
                },
            },
        ],
    }


def good_tag_ruleset():
    return {
        "name": "Protect immutable release tags",
        "target": "tag",
        "enforcement": "active",
        "bypass_actors": [],
        "current_user_can_bypass": "never",
        "conditions": {"ref_name": {"include": ["refs/tags/v*"], "exclude": []}},
        "rules": [{"type": "deletion"}, {"type": "update"}],
    }


class AuditClassificationTests(unittest.TestCase):
    def test_clean(self):
        self.assertEqual(AUDIT.classification([], []), "clean")

    def test_policy_drift(self):
        self.assertEqual(
            AUDIT.classification([AUDIT.Finding("x", "drift")], []), "policy-drift"
        )

    def test_infrastructure_failure_wins(self):
        self.assertEqual(
            AUDIT.classification(
                [AUDIT.Finding("x", "drift")], [AUDIT.Finding("api", "failed")]
            ),
            "infrastructure-failure",
        )

    def test_synthetic_modes_keep_manual_inventory(self):
        for mode in ("clean", "policy-drift", "infrastructure-failure"):
            payload = AUDIT.synthetic(mode)
            self.assertEqual(payload["classification"], mode)
            self.assertTrue(payload["manual_readback"])


class MainRulesetReadbackTests(unittest.TestCase):
    def test_missing_main_bypass_is_explicit_manual_coverage(self):
        rule = good_main_ruleset()
        self.assertEqual(AUDIT.main_bypass_manual_readback(rule), [])
        rule.pop("bypass_actors")
        self.assertEqual(
            [item["control"] for item in AUDIT.main_bypass_manual_readback(rule)],
            ["protect-main-ruleset.bypass-actors"],
        )
        rule["bypass_actors"] = None
        self.assertEqual(AUDIT.main_bypass_manual_readback(rule), [])
        # Malformed observable values are rejected by verify_gate_policy,
        # not normalized or reclassified as missing/manual.


class TagRulesetTests(unittest.TestCase):
    def test_exact_tag_ruleset_passes(self):
        findings, manual = AUDIT.check_tag_ruleset(good_tag_ruleset())
        self.assertEqual(findings, [])
        self.assertEqual(manual, [])

    def test_missing_update_rule_is_policy_drift(self):
        ruleset = good_tag_ruleset()
        ruleset["rules"] = [{"type": "deletion"}]
        findings, _ = AUDIT.check_tag_ruleset(ruleset)
        self.assertTrue(any(item.control == "release-tag-ruleset" for item in findings))

    def test_omitted_bypass_readback_is_explicit_manual(self):
        ruleset = good_tag_ruleset()
        ruleset.pop("bypass_actors")
        findings, manual = AUDIT.check_tag_ruleset(ruleset)
        self.assertEqual(findings, [])
        self.assertEqual(manual[0]["control"], "release-tag-ruleset.bypass-actors")


class RepositorySettingsTests(unittest.TestCase):
    def good(self):
        return {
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

    def test_clean_repository_settings(self):
        self.assertEqual(AUDIT.check_repository_settings(self.good()), [])

    def test_merge_commit_reenable_is_detected(self):
        repository = self.good()
        repository["allow_merge_commit"] = True
        findings = AUDIT.check_repository_settings(repository)
        self.assertIn("allow_merge_commit", findings[0].details)

    def test_missing_authoritative_field_is_infrastructure_failure(self):
        repository = self.good()
        del repository["allow_update_branch"]
        with self.assertRaises(AUDIT.AuditInfrastructureError):
            AUDIT.check_repository_settings(repository)


class StaticAuthorityTests(unittest.TestCase):
    def make_root(self):
        temp = tempfile.TemporaryDirectory()
        root = Path(temp.name)
        (root / ".github" / "workflows").mkdir(parents=True)
        return temp, root

    def write_codeql_fixture(self, root, *, extra_scanner=False, pr_trigger=False, old_policy=False, adapter_upload="never", adapter_write=False, adapter_pin=None):
        pin = "0123456789012345678901234567890123456789"
        adapter_pin = adapter_pin or pin
        policy = ("schema = 1\n[[producer]]\n" 'workflow = ".github/workflows/ci.yml"\n' 'job = "codeql_runtime"\n' 'classification = "merge_component"\n' 'contexts = ["codeql-runtime"]\n' "always_present = true\n")
        if old_policy:
            policy += ("[[producer]]\n" 'workflow = ".github/workflows/codeql.yml"\n' 'job = "analyze"\n' 'classification = "advisory"\n')
        (root/".github/gate-policy.toml").write_text(policy,encoding="utf-8")
        (root/".github/workflows/codeql.yml").write_text("\n".join(["run-name: CodeQL source","on:","  workflow_dispatch:","    inputs:","      candidate_sha:","  schedule:",'    - cron: "23 3 * * 4"',"  pull_request:" if pr_trigger else "","language: [actions, rust]","build-mode: none","security-events: write","upload: always","persist-credentials: false",'test "$GITHUB_REF" = "refs/heads/main"','remote_main="$(gh api repos/...)"','compare/${EXPECTED_SHA}...${remote_main}',"merge_base_commit.sha","base_commit.sha","source-identity.json","codeql-source-","cancel-in-progress: false","path: ${{ steps.analyze.outputs.sarif-output }}","release-codeql-verdict.py","retention-days: 90",f"uses: github/codeql-action/init@{pin}",f"uses: github/codeql-action/analyze@{pin}"]),encoding="utf-8")
        write_permission = "      security-events: write\n" if adapter_write else ""
        (root/".github/workflows/ci.yml").write_text("jobs:\n  scope:\n    name: docs-only-scope\n  codeql_runtime:\n    name: codeql-runtime\n    needs: [scope]\n    if: ${{ always() }}\n    permissions:\n      contents: read\n      pull-requests: read\n"+write_permission+"    steps:\n      - uses: actions/checkout@0123456789012345678901234567890123456789\n        with:\n          repository: ${{ github.event.pull_request.head.repo.full_name }}\n          ref: ${{ github.event.pull_request.head.sha }}\n          persist-credentials: false\n"+f"      - uses: github/codeql-action/init@{adapter_pin}\n        with:\n          languages: actions\n          build-mode: none\n"+f"      - uses: github/codeql-action/analyze@{adapter_pin}\n        with:\n          category: \"/language:actions\"\n          upload: {adapter_upload}\n          output: ${{ runner.temp }}/pr-codeql-runtime\n"+"      - run: python3 .github/scripts/trusted-codeql-runtime-validation.py verify\n  merge_gate:\n    name: Merge Gate\n    needs: [codeql_runtime]\n",encoding="utf-8")
        if extra_scanner: (root/".github/workflows/shadow.yml").write_text(f"uses: github/codeql-action/analyze@{pin}\n",encoding="utf-8")
    def test_codeql_scheduled_exact_sha_authority_passes(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root); self.assertEqual(AUDIT.check_codeql_authority(root), [])
    def test_third_codeql_consumer_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root, extra_scanner=True); self.assertTrue(any("consumers must be exactly" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_stale_production_pr_codeql_producer_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root, old_policy=True); self.assertTrue(any("production CodeQL must not be" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_production_pr_codeql_trigger_reintroduction_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root, pr_trigger=True); self.assertTrue(any("trigger reintroduced" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_missing_exact_sha_artifact_contract_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root); path=root/".github/workflows/codeql.yml"; path.write_text(path.read_text(encoding="utf-8").replace("steps.analyze.outputs.sarif-output","unverified-output"),encoding="utf-8"); self.assertTrue(any("sarif-output" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_pr_adapter_upload_must_never_promote(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root,adapter_upload="always"); self.assertTrue(any("upload: never" in x.details or "forbidden authority" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_pr_adapter_write_permission_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root,adapter_write=True); self.assertTrue(any("security-events: write" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_pr_adapter_pin_drift_fails(self):
        temp, root = self.make_root(); self.addCleanup(temp.cleanup); self.write_codeql_fixture(root,adapter_pin="f"*40); self.assertTrue(any("does not match production" in x.details for x in AUDIT.check_codeql_authority(root)))
    def test_supply_chain_reporter_removal_fails(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        action = root / ".github" / "actions" / "cargo-deny-prebuilt" / "action.yml"
        action.parent.mkdir(parents=True)
        action.write_text(
            'version="0.20.2"\n'
            'target="aarch64-unknown-linux-musl"\n'
            'expected_sha256="995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"\n'
            'test "$RUNNER_ARCH" = "ARM64"\n'
            'sha256sum --check --strict\n',
            encoding="utf-8",
        )
        component = root / ".github" / "workflows" / "security-audit.yml"
        component.write_text(
            "workflow_call:\nruns-on: ubuntu-26.04-arm\n"
            "uses: ./.github/actions/cargo-deny-prebuilt\narguments: --all-features\n"
            "force_failure\n",
            encoding="utf-8",
        )
        path = root / ".github" / "workflows" / "security.yml"
        path.write_text(
            "schedule:\nworkflow_dispatch:\n"
            "uses: ./.github/workflows/security-audit.yml\nforce_failure\n",
            encoding="utf-8",
        )
        findings = AUDIT.check_supply_chain_authority(root)
        self.assertTrue(any("report-failure" in item.details for item in findings))

    def test_supply_chain_cargo_deny_sha_drift_fails(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        action = root / ".github" / "actions" / "cargo-deny-prebuilt" / "action.yml"
        action.parent.mkdir(parents=True)
        action.write_text(
            'version="0.20.2"\n'
            'target="aarch64-unknown-linux-musl"\n'
            'expected_sha256="095c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"\n'
            'test "$RUNNER_ARCH" = "ARM64"\n'
            'sha256sum --check --strict\n',
            encoding="utf-8",
        )
        component = root / ".github" / "workflows" / "security-audit.yml"
        component.write_text(
            "workflow_call:\nruns-on: ubuntu-26.04-arm\n"
            "uses: ./.github/actions/cargo-deny-prebuilt\narguments: --all-features\n"
            "force_failure\n",
            encoding="utf-8",
        )
        path = root / ".github" / "workflows" / "security.yml"
        path.write_text(
            "schedule:\nworkflow_dispatch:\nuses: ./.github/workflows/security-audit.yml\n"
            "report-failure:\nissues: write\n"
            "<!-- arkst-owned:scheduled-supply-chain-failure -->\nforce_failure\n",
            encoding="utf-8",
        )
        findings = AUDIT.check_supply_chain_authority(root)
        self.assertTrue(any("expected_sha256" in item.details for item in findings))

    def test_supply_chain_reusable_component_cannot_request_issue_write(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        action = root / ".github" / "actions" / "cargo-deny-prebuilt" / "action.yml"
        action.parent.mkdir(parents=True)
        action.write_text(
            'version="0.20.2"\n'
            'target="aarch64-unknown-linux-musl"\n'
            'expected_sha256="995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"\n'
            'test "$RUNNER_ARCH" = "ARM64"\n'
            'sha256sum --check --strict\n',
            encoding="utf-8",
        )
        component = root / ".github" / "workflows" / "security-audit.yml"
        component.write_text(
            "workflow_call:\nruns-on: ubuntu-26.04-arm\n"
            "uses: ./.github/actions/cargo-deny-prebuilt\narguments: --all-features\n"
            "force_failure\nissues: write\n",
            encoding="utf-8",
        )
        wrapper = root / ".github" / "workflows" / "security.yml"
        wrapper.write_text(
            "schedule:\nworkflow_dispatch:\nuses: ./.github/workflows/security-audit.yml\n"
            "report-failure:\nissues: write\n"
            "<!-- arkst-owned:scheduled-supply-chain-failure -->\nforce_failure\n",
            encoding="utf-8",
        )
        findings = AUDIT.check_supply_chain_authority(root)
        self.assertTrue(any("must not request issues: write" in item.details for item in findings))

    def test_codeowners_sensitive_path_removal_fails(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        for rel in (
            "CODE_OF_CONDUCT.md",
            "SECURITY.md",
            ".github/CODEOWNERS",
            ".github/workflows/issue-labeler.yml",
            ".github/workflows/pr-labeler.yml",
        ):
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("", encoding="utf-8")
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(any(item.control == "codeowners" for item in findings))
        self.assertTrue(any(item.control == "security-reporting" for item in findings))


    def test_issue_labeler_requires_dry_run_first_contract(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(
            textwrap.dedent(
                """
                workflow_dispatch:
                  inputs:
                    backfill:
                      default: true
                permissions:
                  contents: read
                jobs:
                  classify:
                    permissions:
                      contents: read
                      issues: write
                type:task
                area:ci
                priority:normal
                DRY_RUN:
                BACKFILL:
                if (!dryRun)
                name !== explicitType && !dryRun
                if (!dryRun && uniqueAdd.length)
                Mutating backfill must run from
                github.rest.issues.updateLabel
                github.rest.issues.createLabel
                github.rest.issues.removeLabel
                github.rest.issues.addLabels
                """
            ),
            encoding="utf-8",
        )
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(
            any("dry_run" in item.details for item in findings if item.control == "label-automation")
        )

    def test_issue_labeler_rejects_missing_default_branch_mutation_guard(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        source = (HERE.parents[1] / ".github" / "workflows" / "issue-labeler.yml").read_text(
            encoding="utf-8"
        )
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(
            source.replace("Mutating backfill must run from", "bulk mutation allowed"),
            encoding="utf-8",
        )
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(
            any(
                "Mutating backfill must run from" in item.details
                for item in findings
                if item.control == "label-automation"
            )
        )

    def test_issue_labeler_allows_comments_inside_classify_permissions(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        source = (HERE.parents[1] / ".github" / "workflows" / "issue-labeler.yml").read_text(
            encoding="utf-8"
        )
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(source, encoding="utf-8")
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertFalse(
            any(
                "isolate exactly contents:read and issues:write" in item.details
                for item in findings
                if item.control == "label-automation"
            )
        )

    def test_issue_labeler_rejects_extra_classify_permission(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        source = (HERE.parents[1] / ".github" / "workflows" / "issue-labeler.yml").read_text(
            encoding="utf-8"
        )
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(
            source.replace(
                "      issues: write\n",
                "      issues: write\n      pull-requests: write\n",
                1,
            ),
            encoding="utf-8",
        )
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(
            any(
                "isolate exactly contents:read and issues:write" in item.details
                for item in findings
                if item.control == "label-automation"
            )
        )

    def test_issue_labeler_rejects_workflow_level_write(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(
            textwrap.dedent(
                """
                workflow_dispatch:
                  inputs:
                    dry_run:
                      default: true
                    backfill:
                      default: false
                permissions:
                  contents: read
                  issues: write
                jobs:
                  classify:
                    permissions:
                      contents: read
                      issues: write
                type:task
                area:ci
                priority:normal
                DRY_RUN:
                BACKFILL:
                if (!dryRun)
                name !== explicitType && !dryRun
                if (!dryRun && uniqueAdd.length)
                Mutating backfill must run from
                github.rest.issues.updateLabel
                github.rest.issues.createLabel
                github.rest.issues.removeLabel
                github.rest.issues.addLabels
                """
            ),
            encoding="utf-8",
        )
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(
            any(
                "top-level permissions read-only" in item.details
                for item in findings
                if item.control == "label-automation"
            )
        )

    def test_issue_labeler_rejects_new_untracked_mutation_surface(self):
        temp, root = self.make_root()
        self.addCleanup(temp.cleanup)
        path = root / ".github" / "workflows" / "issue-labeler.yml"
        path.write_text(
            textwrap.dedent(
                """
                workflow_dispatch:
                  inputs:
                    dry_run:
                      default: true
                    backfill:
                      default: false
                permissions:
                  contents: read
                jobs:
                  classify:
                    permissions:
                      contents: read
                      issues: write
                type:task
                area:ci
                priority:normal
                DRY_RUN:
                BACKFILL:
                if (!dryRun)
                name !== explicitType && !dryRun
                if (!dryRun && uniqueAdd.length)
                Mutating backfill must run from
                github.rest.issues.updateLabel
                github.rest.issues.updateLabel
                github.rest.issues.createLabel
                github.rest.issues.removeLabel
                github.rest.issues.addLabels
                """
            ),
            encoding="utf-8",
        )
        findings = AUDIT.check_governance_docs_and_ownership(root)
        self.assertTrue(
            any(
                "mutation surface drifted" in item.details
                for item in findings
                if item.control == "label-automation"
            )
        )


class WorkflowBoundaryTests(unittest.TestCase):
    def test_production_dispatch_is_live_only_and_commit_pinned(self):
        workflow = (
            HERE.parents[1] / ".github" / "workflows" / "hardening-drift-audit.yml"
        ).read_text(encoding="utf-8")
        self.assertIn("workflow_dispatch:", workflow)
        self.assertIn("--mode live", workflow)
        self.assertNotIn("inputs:", workflow)
        self.assertNotIn("policy-drift", workflow)
        self.assertNotIn("infrastructure-failure", workflow)
        self.assertIn("ref: ${{ github.sha }}", workflow)
        self.assertNotIn("ref: main", workflow)


class ReporterLifecycleTests(unittest.TestCase):
    def payload(self, classification):
        return {
            "classification": classification,
            "policy_findings": [],
            "infrastructure_failures": [],
            "manual_readback": [],
        }

    def test_create_on_first_drift(self):
        client = FakeIssueClient()
        action = REPORT.reconcile(client, self.payload("policy-drift"), "run-url")
        self.assertEqual(action, "created-issue-77")
        self.assertEqual(len(client.created), 1)
        self.assertIn(REPORT.MARKER, client.created[0][1])

    def test_update_existing_open_issue(self):
        client = FakeIssueClient([REPORT.OwnedIssue(12, "open", REPORT.MARKER)])
        action = REPORT.reconcile(client, self.payload("policy-drift"), "run-url")
        self.assertEqual(action, "updated-issue-12")
        self.assertTrue(any(item[0] == 12 and item[1] for item in client.updated))
        self.assertEqual(len(client.comments), 1)

    def test_reopen_closed_issue_on_regression(self):
        client = FakeIssueClient([REPORT.OwnedIssue(12, "closed", REPORT.MARKER)])
        REPORT.reconcile(client, self.payload("infrastructure-failure"), "run-url")
        self.assertIn((12, None, "open"), client.updated)

    def test_clean_recovery_comments_and_closes(self):
        client = FakeIssueClient([REPORT.OwnedIssue(12, "open", REPORT.MARKER)])
        action = REPORT.reconcile(client, self.payload("clean"), "run-url")
        self.assertEqual(action, "closed-recovered-issue-12")
        self.assertIn((12, None, "closed"), client.updated)
        self.assertIn("recovered to clean", client.comments[0][1])

    def test_duplicate_owned_markers_fail_closed(self):
        client = FakeIssueClient(
            [
                REPORT.OwnedIssue(12, "open", REPORT.MARKER),
                REPORT.OwnedIssue(13, "open", REPORT.MARKER),
            ]
        )
        with self.assertRaises(REPORT.ReporterError):
            REPORT.reconcile(client, self.payload("policy-drift"), "run-url")

    def test_missing_detector_output_becomes_infrastructure_failure(self):
        payload = REPORT.decode_result("")
        self.assertEqual(payload["classification"], "infrastructure-failure")

    def test_marker_search_does_not_depend_on_labels(self):
        client = REPORT.GitHubIssueClient("example/repo", "token")
        requested = []

        def fake_request(method, path, payload=None):
            requested.append((method, path, payload))
            return [{"number": 12, "state": "open", "body": REPORT.MARKER}]

        client._request = fake_request
        owned = client.find_owned(REPORT.MARKER)
        self.assertEqual([item.number for item in owned], [12])
        self.assertNotIn("labels=", requested[0][1])

    def test_malformed_clean_payload_is_rejected(self):
        encoded = base64.b64encode(json.dumps({"classification": "clean"}).encode()).decode()
        with self.assertRaises(REPORT.ReporterError):
            REPORT.decode_result(encoded)


if __name__ == "__main__":
    unittest.main()
