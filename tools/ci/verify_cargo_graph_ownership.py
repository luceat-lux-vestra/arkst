#!/usr/bin/env python3
from __future__ import annotations

import hashlib
import json
import re
import sys
import tomllib
from pathlib import Path


class CargoGraphOwnershipError(RuntimeError):
    pass


RESEARCH_ROOT = Path("tools/spikes")
AUDITED_RESEARCH_MANIFEST = Path("tools/spikes/typst-in-process/Cargo.toml")
LIFECYCLE_REGISTRY = Path(".github/dependency-update-policy.json")
PAIRED_TYPST_PACKAGES = {"typst", "typst-layout"}
RESEARCH_MANIFESTS = {
    Path("tools/spikes/markdown-final-feasibility/Cargo.toml"),
    Path("tools/spikes/markdown-maintained-substrate-check/Cargo.toml"),
    Path("tools/spikes/markdown-substrate/Cargo.toml"),
    Path("tools/spikes/rushdown-safety-gate/Cargo.toml"),
    AUDITED_RESEARCH_MANIFEST,
    Path("tools/spikes/typst-subprocess/Cargo.toml"),
}
SUPPLY_CHAIN_WORKFLOWS = {
    Path(".github/workflows/ci.yml"): ("deny", "license"),
    Path(".github/workflows/security-audit.yml"): ("audit", None),
}
CARGO_DENY_ACTION_REF = "./.github/actions/cargo-deny-prebuilt"
CARGO_DENY_LOCAL_ACTION = Path(".github/actions/cargo-deny-prebuilt/action.yml")
CARGO_DENY_VERSION = "0.20.2"
CARGO_DENY_TARGET = "aarch64-unknown-linux-musl"
CARGO_DENY_SHA256 = "995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"
DOCS_ONLY_JOB_NEEDS = "[scope]"
DOCS_ONLY_JOB_GUARD = "${{ always() }}"
DOCS_ONLY_STEP_GUARD = "${{ needs.scope.outputs.docs_only != 'true' }}"
CARGO_DENY_ACTION = re.compile(
    rf"^\s*-\s+uses:\s+{re.escape(CARGO_DENY_ACTION_REF)}\s*(?:#.*)?$"
)
HEX40 = re.compile(r"^[0-9a-f]{40}$")
EXACT_VERSION = re.compile(
    r"^=\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$"
)


def load_toml(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise CargoGraphOwnershipError(f"cannot read {path.as_posix()}: {exc}") from exc


def dependency_tables(data: dict) -> list[tuple[str, dict]]:
    result: list[tuple[str, dict]] = []
    for name in ("dependencies", "dev-dependencies", "build-dependencies"):
        table = data.get(name)
        if isinstance(table, dict):
            result.append((name, table))
    targets = data.get("target")
    if isinstance(targets, dict):
        for target_name, target in targets.items():
            if not isinstance(target, dict):
                continue
            for name in ("dependencies", "dev-dependencies", "build-dependencies"):
                table = target.get(name)
                if isinstance(table, dict):
                    result.append((f"target.{target_name}.{name}", table))
    return result


def override_tables(data: dict) -> list[tuple[str, dict]]:
    result: list[tuple[str, dict]] = []
    patch = data.get("patch")
    if isinstance(patch, dict):
        for source, table in patch.items():
            if isinstance(table, dict):
                result.append((f"patch.{source}", table))
    replace = data.get("replace")
    if isinstance(replace, dict):
        result.append(("replace", replace))
    return result


def exact_dependency(value: object) -> bool:
    if isinstance(value, str):
        return EXACT_VERSION.fullmatch(value) is not None
    if not isinstance(value, dict):
        return False
    if "git" in value:
        rev = value.get("rev")
        return isinstance(rev, str) and HEX40.fullmatch(rev) is not None
    version = value.get("version")
    return isinstance(version, str) and EXACT_VERSION.fullmatch(version) is not None


def workspace_members(root: Path, root_data: dict) -> list[Path]:
    workspace = root_data.get("workspace")
    members = workspace.get("members") if isinstance(workspace, dict) else None
    if not isinstance(members, list) or not members:
        raise CargoGraphOwnershipError("Cargo.toml: workspace.members must be a non-empty list")
    result = []
    for member in members:
        if not isinstance(member, str) or any(ch in member for ch in "*?["):
            raise CargoGraphOwnershipError(
                f"Cargo.toml: workspace member {member!r} must be an explicit path"
            )
        result.append((root / member).resolve())
    return result


def verify_research_registry(root: Path) -> None:
    discovered = {
        path.relative_to(root)
        for path in (root / RESEARCH_ROOT).rglob("Cargo.toml")
        if "target" not in path.relative_to(root).parts
    }
    extra = discovered - RESEARCH_MANIFESTS
    missing = RESEARCH_MANIFESTS - discovered
    if extra:
        raise CargoGraphOwnershipError(
            "unregistered research Cargo manifest(s): "
            + ", ".join(sorted(path.as_posix() for path in extra))
        )
    if missing:
        raise CargoGraphOwnershipError(
            "registered research Cargo manifest(s) missing: "
            + ", ".join(sorted(path.as_posix() for path in missing))
        )

    locks = [
        path.relative_to(root)
        for path in (root / RESEARCH_ROOT).rglob("Cargo.lock")
        if "target" not in path.relative_to(root).parts
    ]
    if locks:
        raise CargoGraphOwnershipError(
            "research Cargo recipes must not commit lockfiles: "
            + ", ".join(sorted(path.as_posix() for path in locks))
        )


def verify_research_manifests(root: Path, root_data: dict) -> None:
    workspace = root_data.get("workspace")
    excludes = workspace.get("exclude") if isinstance(workspace, dict) else []
    excluded = {
        (root / value).resolve()
        for value in excludes
        if isinstance(value, str)
    }

    for rel in sorted(RESEARCH_MANIFESTS):
        data = load_toml(root / rel)
        package = data.get("package")
        if not isinstance(package, dict) or package.get("publish") is not False:
            raise CargoGraphOwnershipError(
                f"{rel.as_posix()}: research package must set publish = false"
            )

        research_workspace = data.get("workspace")
        if isinstance(research_workspace, dict) and any(
            key in research_workspace for key in ("members", "exclude", "default-members")
        ):
            raise CargoGraphOwnershipError(
                f"{rel.as_posix()}: containment [workspace] must not declare members/excludes/default-members"
            )
        if (
            not isinstance(research_workspace, dict)
            and (root / rel).parent.resolve() not in excluded
        ):
            raise CargoGraphOwnershipError(
                f"{rel.as_posix()}: must declare containment [workspace] or be listed in root workspace.exclude"
            )

        for table_name, table in dependency_tables(data):
            for name, value in table.items():
                if not exact_dependency(value):
                    raise CargoGraphOwnershipError(
                        f"{rel.as_posix()}: {table_name}.{name} must use an exact full version or immutable git rev"
                    )


def recipe_blob(path: Path) -> str:
    """Git blob identity of the historical input, not a dependency version selector."""
    content = path.read_bytes()
    return hashlib.sha1(b"blob " + str(len(content)).encode() + b"\0" + content).hexdigest()


def verify_lifecycle_ownership(root: Path) -> None:
    try:
        policy = json.loads((root / LIFECYCLE_REGISTRY).read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise CargoGraphOwnershipError(f"cannot read research lifecycle registry: {exc}") from exc
    entries = policy.get("entries") if isinstance(policy, dict) else None
    if not isinstance(entries, list) or any(not isinstance(e, dict) for e in entries):
        raise CargoGraphOwnershipError("invalid research lifecycle registry")
    observed = set()
    for entry in entries:
        provenance = entry.get("provenance")
        if not isinstance(provenance, dict):
            continue
        directory = provenance.get("directory")
        if provenance.get("ecosystem") != "cargo" or not isinstance(directory, str) or not directory.startswith("/tools/spikes/"):
            continue
        manifest = Path(directory.lstrip("/")) / "Cargo.toml"
        if manifest not in RESEARCH_MANIFESTS or directory != "/" + manifest.parent.as_posix() or manifest in observed:
            raise CargoGraphOwnershipError("duplicate or unknown research lifecycle root")
        observed.add(manifest)
        source_paths = entry.get("source_paths")
        if (entry.get("source") != manifest.as_posix()
                or not isinstance(source_paths, list)
                or any(not isinstance(p, str) or not p or Path(p).is_absolute()
                       or ".." in Path(p).parts or not (root / p).is_file() for p in source_paths)
                or len(source_paths) != len(set(source_paths))
                or manifest.as_posix() not in source_paths
                or not all(isinstance(entry.get(k), str) and entry[k].strip()
                           for k in ("authority", "owner", "mechanism", "validation"))):
            raise CargoGraphOwnershipError(f"{manifest}: invalid exact research lifecycle scope")
        if manifest == AUDITED_RESEARCH_MANIFEST:
            if (entry.get("strategy") != "UPDATE_PR"
                    or "revisit" in entry
                    or provenance.get("paired_production_lock") != "Cargo.lock"
                    or provenance.get("packages") != sorted(PAIRED_TYPST_PACKAGES)
                    or "Cargo.lock" not in source_paths or "Cargo.toml" not in source_paths):
                raise CargoGraphOwnershipError("runnable Typst root must retain paired UPDATE_PR ownership")
            continue
        revisit = entry.get("revisit")
        authority = entry["authority"]
        if (entry.get("strategy") != "REVIEWED_FREEZE"
                or not isinstance(revisit, dict) or revisit.get("constraint") != "EVIDENCE"
                or not all(isinstance(revisit.get(k), str) and revisit[k].strip()
                           for k in ("review_by", "rationale", "evidence", "trigger"))
                or authority not in source_paths or not authority.startswith("docs/research/")
                or authority not in revisit["evidence"]):
            raise CargoGraphOwnershipError(f"{manifest}: historical research requires bounded EVIDENCE ownership")
        if provenance.get("manifest_blob") != recipe_blob(root / manifest):
            raise CargoGraphOwnershipError(f"{manifest}: reviewed historical recipe blob drift")
    if observed != RESEARCH_MANIFESTS:
        raise CargoGraphOwnershipError("research lifecycle registry does not cover exactly six registered roots")


def verify_paired_typst_versions(root: Path) -> None:
    """The runnable experiment follows the real production resolution, not today's numeric pins."""
    dependencies = load_toml(root / AUDITED_RESEARCH_MANIFEST).get("dependencies")
    if not isinstance(dependencies, dict) or set(dependencies) != PAIRED_TYPST_PACKAGES:
        raise CargoGraphOwnershipError("runnable Typst direct dependency inventory drift")
    packages = load_toml(root / "Cargo.lock").get("package")
    if not isinstance(packages, list) or any(not isinstance(p, dict) for p in packages):
        raise CargoGraphOwnershipError("invalid production Cargo.lock package inventory")
    for name in sorted(PAIRED_TYPST_PACKAGES):
        matches = [p for p in packages if p.get("name") == name]
        if (len(matches) != 1
                or matches[0].get("source") != "registry+https://github.com/rust-lang/crates.io-index"
                or not isinstance(matches[0].get("version"), str)
                or not isinstance(matches[0].get("checksum"), str)
                or re.fullmatch(r"[0-9a-f]{64}", matches[0]["checksum"]) is None):
            raise CargoGraphOwnershipError(f"{name}: ambiguous or non-registry production lock resolution")
        pin = dependencies[name]
        if isinstance(pin, dict):
            pin = pin.get("version") if not any(k in pin for k in ("git", "path", "registry", "package")) else None
        if pin != "=" + matches[0]["version"]:
            raise CargoGraphOwnershipError(f"{name}: runnable Typst pin must match production Cargo.lock")


def points_into_research(root: Path, manifest: Path, value: object) -> bool:
    if not isinstance(value, dict) or not isinstance(value.get("path"), str):
        return False
    dependency = (manifest.parent / value["path"]).resolve()
    research_root = (root / RESEARCH_ROOT).resolve()
    try:
        dependency.relative_to(research_root)
    except ValueError:
        return False
    return True


def verify_production_boundary(root: Path, root_data: dict) -> None:
    research_root = (root / RESEARCH_ROOT).resolve()
    members = workspace_members(root, root_data)
    for member in members:
        try:
            member.relative_to(research_root)
        except ValueError:
            pass
        else:
            raise CargoGraphOwnershipError(
                f"production workspace must not include research path {member.relative_to(root).as_posix()}"
            )

    manifests = [root / "Cargo.toml", *(member / "Cargo.toml" for member in members)]
    for manifest in manifests:
        data = load_toml(manifest)
        tables = dependency_tables(data) + override_tables(data)
        if manifest == root / "Cargo.toml":
            workspace = data.get("workspace")
            workspace_deps = (
                workspace.get("dependencies") if isinstance(workspace, dict) else None
            )
            if isinstance(workspace_deps, dict):
                tables.append(("workspace.dependencies", workspace_deps))
        for table_name, table in tables:
            for name, value in table.items():
                if points_into_research(root, manifest, value):
                    raise CargoGraphOwnershipError(
                        f"{manifest.relative_to(root).as_posix()}: {table_name}.{name} must not depend on or override from research path"
                    )


def citationberg_patch(data: dict, rel: Path) -> tuple[str, str]:
    patch = data.get("patch")
    crates_io = patch.get("crates-io") if isinstance(patch, dict) else None
    value = crates_io.get("citationberg") if isinstance(crates_io, dict) else None
    git = value.get("git") if isinstance(value, dict) else None
    rev = value.get("rev") if isinstance(value, dict) else None
    if not isinstance(git, str) or not isinstance(rev, str) or HEX40.fullmatch(rev) is None:
        raise CargoGraphOwnershipError(
            f"{rel.as_posix()}: citationberg patch must use git plus immutable 40-hex rev"
        )
    return git, rev


def leading_spaces(line: str) -> int:
    return len(line) - len(line.lstrip(" "))


def job_block(path: Path, job_id: str) -> str:
    lines = path.read_text(encoding="utf-8").splitlines()
    start: int | None = None
    for index, line in enumerate(lines):
        if leading_spaces(line) == 2 and line.strip() == f"{job_id}:":
            start = index
            break
    if start is None:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: required supply-chain job {job_id!r} not found"
        )

    end = len(lines)
    for index in range(start + 1, len(lines)):
        line = lines[index]
        if leading_spaces(line) == 2 and line.strip().endswith(":") and not line.lstrip().startswith("#"):
            end = index
            break
    return "\n".join(lines[start:end])


def direct_field(block: str, name: str, indent: int) -> str | None:
    prefix = f"{name}:"
    for line in block.splitlines():
        if leading_spaces(line) != indent:
            continue
        stripped = line.strip()
        if stripped == prefix or stripped.startswith(prefix + " "):
            value = stripped[len(prefix) :].strip()
            return value.strip("\"'")
    return None


def action_blocks(text: str) -> list[str]:
    lines = text.splitlines()
    result: list[str] = []
    index = 0
    while index < len(lines):
        line = lines[index]
        stripped = line.strip()
        if stripped.startswith("- uses:") and "cargo-deny" in stripped and CARGO_DENY_ACTION.match(line) is None:
            raise CargoGraphOwnershipError(
                f"cargo-deny authority must use exact local action {CARGO_DENY_ACTION_REF}"
            )
        if CARGO_DENY_ACTION.match(line) is None:
            index += 1
            continue
        indent = leading_spaces(line)
        block = [line]
        index += 1
        while index < len(lines):
            stripped = lines[index].lstrip()
            if stripped.startswith("- ") and leading_spaces(lines[index]) == indent:
                break
            block.append(lines[index])
            index += 1
        result.append("\n".join(block))
    return result


def field(block: str, name: str) -> str | None:
    match = re.search(rf"^\s+{re.escape(name)}:\s*(.*?)\s*$", block, re.MULTILINE)
    return None if match is None else match.group(1).strip("\"'")


def step_field(block: str, name: str) -> str | None:
    lines = block.splitlines()
    if not lines:
        return None
    return direct_field(block, name, leading_spaces(lines[0]) + 2)


def verify_local_cargo_deny_action(root: Path) -> None:
    path = root / CARGO_DENY_LOCAL_ACTION
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise CargoGraphOwnershipError(
            f"cannot read reviewed cargo-deny local action {path.as_posix()}: {exc}"
        ) from exc

    required = [
        'version="0.20.2"',
        'target="aarch64-unknown-linux-musl"',
        'expected_sha256="995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"',
        'test "$RUNNER_OS" = "Linux"',
        'test "$RUNNER_ARCH" = "ARM64"',
        'test "$(uname -m)" = "aarch64"',
        "cargo-deny-$version-$target.tar.gz",
        "sha256sum --check --strict",
        '--log-level "$CARGO_DENY_LOG_LEVEL"',
        '--manifest-path "$CARGO_DENY_MANIFEST_PATH"',
    ]
    for fragment in required:
        if fragment not in text:
            raise CargoGraphOwnershipError(
                f"{CARGO_DENY_LOCAL_ACTION.as_posix()}: missing reviewed contract fragment {fragment!r}"
            )

    expected_command_line = "cargo-deny " + chr(92)
    if not any(
        line.strip() == expected_command_line
        for line in text.splitlines()
    ):
        raise CargoGraphOwnershipError(
            f"{CARGO_DENY_LOCAL_ACTION.as_posix()}: missing reviewed cargo-deny command shape"
        )

    if "x86_64" in text:
        raise CargoGraphOwnershipError(
            f"{CARGO_DENY_LOCAL_ACTION.as_posix()}: reviewed authority must not use x86_64"
        )
    if "continue-on-error" in text:
        raise CargoGraphOwnershipError(
            f"{CARGO_DENY_LOCAL_ACTION.as_posix()}: reviewed authority must fail hard"
        )


def verify_authority_step_guard(
    path: Path,
    authority: str,
    block: str,
    expected_if: str | None,
) -> None:
    actual_if = step_field(block, "if")
    if actual_if != expected_if:
        if expected_if is None:
            raise CargoGraphOwnershipError(
                f"{path.as_posix()}: {authority} cargo-deny authority must not be conditional"
            )
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: {authority} cargo-deny authority must use exact "
            f"docs-only guard {expected_if!r}; got {actual_if!r}"
        )
    if step_field(block, "continue-on-error") is not None:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: {authority} cargo-deny authority must not allow failure"
        )


def verify_supply_chain_workflow(
    path: Path, job_id: str, required_name: str | None
) -> None:
    job = job_block(path, job_id)
    if required_name is not None and direct_field(job, "name", 4) != required_name:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: supply-chain job {job_id!r} must produce {required_name!r}"
        )
    job_if = direct_field(job, "if", 4)
    job_needs = direct_field(job, "needs", 4)
    docs_only_fast_path = False

    if required_name is None:
        if job_if is not None or job_needs is not None:
            raise CargoGraphOwnershipError(
                f"{path.as_posix()}: shared deep supply-chain authority job must remain unconditional"
            )
    elif job_if is None and job_needs is None:
        # Legacy/full-validation fixture: still valid and fully unconditional.
        pass
    elif job_if == DOCS_ONLY_JOB_GUARD and job_needs == DOCS_ONLY_JOB_NEEDS:
        docs_only_fast_path = True
    else:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: supply-chain authority job must be unconditional or use "
            f"exact docs-only contract needs={DOCS_ONLY_JOB_NEEDS!r} "
            f"if={DOCS_ONLY_JOB_GUARD!r}; got needs={job_needs!r} if={job_if!r}"
        )

    if direct_field(job, "continue-on-error", 4) is not None:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: supply-chain authority job must not allow failure"
        )

    blocks = action_blocks(job)
    production = [
        block
        for block in blocks
        if field(block, "manifest-path") in {None, "Cargo.toml", "./Cargo.toml"}
    ]
    research = [
        block
        for block in blocks
        if field(block, "manifest-path") == AUDITED_RESEARCH_MANIFEST.as_posix()
    ]
    if len(production) != 1:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: expected exactly one production cargo-deny authority"
        )
    if len(research) != 1:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: expected exactly one audited research cargo-deny authority"
        )
    if len(blocks) != 2:
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: unexpected additional cargo-deny authority in supply-chain job"
        )

    expected_step_if = DOCS_ONLY_STEP_GUARD if docs_only_fast_path else None
    verify_authority_step_guard(path, "production", production[0], expected_step_if)
    verify_authority_step_guard(path, "research", research[0], expected_step_if)

    if (
        field(production[0], "command") != "check"
        or field(production[0], "arguments") != "--all-features"
        or field(production[0], "command-arguments") not in {None, ""}
    ):
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: production cargo-deny must run full check --all-features"
        )
    checks = set((field(research[0], "command-arguments") or "").split())
    if (
        field(research[0], "command") != "check"
        or field(research[0], "arguments") != "--all-features"
        or checks != {"advisories", "sources"}
    ):
        raise CargoGraphOwnershipError(
            f"{path.as_posix()}: audited research cargo-deny must run advisories and sources"
        )


def verify_workflow_containment(root: Path) -> None:
    allowed = AUDITED_RESEARCH_MANIFEST.as_posix()
    allowed_workflows = {path.as_posix() for path in SUPPLY_CHAIN_WORKFLOWS}
    allowed_lines = {
        f"manifest-path: {allowed}",
        f'manifest-path: "{allowed}"',
        f"manifest-path: '{allowed}'",
    }
    for workflow in sorted((root / ".github/workflows").glob("*.y*ml")):
        rel = workflow.relative_to(root).as_posix()
        lines = workflow.read_text(encoding="utf-8").splitlines()
        literal_references = sum(line.strip() in allowed_lines for line in lines)
        if rel in allowed_workflows and literal_references != 1:
            raise CargoGraphOwnershipError(
                f"{rel}: expected exactly one literal audited research manifest reference"
            )
        for number, line in enumerate(lines, 1):
            if RESEARCH_ROOT.as_posix() not in line:
                continue
            if rel in allowed_workflows and line.strip() in allowed_lines:
                continue
            raise CargoGraphOwnershipError(
                f"{rel}:{number}: GitHub Actions must not execute/package unaudited research paths"
            )


def verify_repository(root: Path) -> None:
    root = root.resolve()
    root_data = load_toml(root / "Cargo.toml")
    verify_research_registry(root)
    verify_research_manifests(root, root_data)
    verify_production_boundary(root, root_data)
    verify_lifecycle_ownership(root)
    verify_paired_typst_versions(root)

    production_patch = citationberg_patch(root_data, Path("Cargo.toml"))
    research_patch = citationberg_patch(
        load_toml(root / AUDITED_RESEARCH_MANIFEST), AUDITED_RESEARCH_MANIFEST
    )
    if production_patch != research_patch:
        raise CargoGraphOwnershipError(
            f"{AUDITED_RESEARCH_MANIFEST.as_posix()}: citationberg patch must exactly match production"
        )

    verify_local_cargo_deny_action(root)
    for workflow, (job_id, required_name) in SUPPLY_CHAIN_WORKFLOWS.items():
        verify_supply_chain_workflow(root / workflow, job_id, required_name)
    verify_workflow_containment(root)


def main() -> int:
    try:
        verify_repository(Path("."))
    except (OSError, CargoGraphOwnershipError) as exc:
        print(f"cargo-graph-ownership error: {exc}", file=sys.stderr)
        return 1
    print("research Cargo recipes are registered, isolated, pinned, and contained")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())