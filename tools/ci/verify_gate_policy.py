#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable

ALLOWED_CLASSIFICATIONS = {
    "required",
    "merge_component",
    "advisory",
    "path_scoped_optional",
    "reference_generated_data_deep_check",
    "scheduled_deep",
    "release_only",
}
PR_EVENTS = {"pull_request", "pull_request_target"}


class PolicyError(RuntimeError):
    pass


@dataclass(frozen=True)
class Trigger:
    event: str
    path_filtered: bool = False
    types_restricted: bool = False
    types: tuple[str, ...] | None = None


@dataclass
class Job:
    job_id: str
    name: str
    if_expression: str | None = None
    needs: tuple[str, ...] = ()
    matrix: dict[str, list[str]] = field(default_factory=dict)
    uses: str | None = None
    source: str = ""


@dataclass
class Workflow:
    path: str
    triggers: dict[str, Trigger]
    jobs: dict[str, Job]

    @property
    def is_pr_time(self) -> bool:
        return any(event in self.triggers for event in PR_EVENTS)


def _indent(raw: str) -> int:
    return len(raw) - len(raw.lstrip(" "))


def _strip_comment(value: str) -> str:
    in_single = False
    in_double = False
    escaped = False
    out: list[str] = []
    for ch in value:
        if escaped:
            out.append(ch)
            escaped = False
            continue
        if ch == "\\" and in_double:
            out.append(ch)
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        if ch == "#" and not in_single and not in_double:
            break
        out.append(ch)
    return "".join(out).rstrip()


def _scalar(value: str) -> str:
    value = _strip_comment(value).strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in {"'", '"'}:
        return value[1:-1]
    return value


def _inline_list(value: str) -> list[str] | None:
    value = _strip_comment(value).strip()
    if not (value.startswith("[") and value.endswith("]")):
        return None
    body = value[1:-1].strip()
    if not body:
        return []
    return [_scalar(item.strip()) for item in body.split(",")]


def parse_workflow(path: Path, root: Path) -> Workflow:
    lines = path.read_text(encoding="utf-8").splitlines()
    rel = path.relative_to(root).as_posix()

    triggers: dict[str, Trigger] = {}
    on_index = None
    for idx, raw in enumerate(lines):
        if _indent(raw) == 0 and _strip_comment(raw).strip().startswith("on:"):
            on_index = idx
            remainder = _strip_comment(raw).strip()[3:].strip()
            if remainder:
                inline = _inline_list(remainder)
                if inline is None:
                    raise PolicyError(f"{rel}: unsupported inline on: syntax")
                for event in inline:
                    triggers[event] = Trigger(event)
            break
    if on_index is None:
        raise PolicyError(f"{rel}: missing top-level on: trigger")

    if not triggers:
        idx = on_index + 1
        while idx < len(lines):
            raw = lines[idx]
            stripped = _strip_comment(raw).strip()
            if not stripped:
                idx += 1
                continue
            ind = _indent(raw)
            if ind == 0:
                break
            event_match = re.match(
                r"^\s{2}([A-Za-z0-9_-]+):(?:\s*(.*))?$", _strip_comment(raw)
            )
            if not event_match:
                idx += 1
                continue
            event = event_match.group(1)
            remainder = (event_match.group(2) or "").strip()
            path_filtered = False
            types_restricted = False
            trigger_types: tuple[str, ...] | None = None
            if not remainder:
                sub = idx + 1
                while sub < len(lines):
                    sub_raw = lines[sub]
                    sub_stripped = _strip_comment(sub_raw).strip()
                    if not sub_stripped:
                        sub += 1
                        continue
                    sub_ind = _indent(sub_raw)
                    if sub_ind <= 2:
                        break
                    if sub_ind == 4:
                        key_match = re.match(
                            r"^\s{4}([A-Za-z0-9_-]+):(?:\s*(.*))?$", _strip_comment(sub_raw)
                        )
                        if key_match:
                            key = key_match.group(1)
                            if key in {"paths", "paths-ignore"}:
                                path_filtered = True
                            elif key == "types":
                                types_restricted = True
                                raw_types = (key_match.group(2) or "").strip()
                                parsed_types = _inline_list(raw_types)
                                if parsed_types is not None:
                                    trigger_types = tuple(parsed_types)
                                elif raw_types:
                                    raise PolicyError(
                                        f"{rel}: required PR event types must use a simple scalar list"
                                    )
                                else:
                                    block_types: list[str] = []
                                    item = sub + 1
                                    while item < len(lines):
                                        item_raw = lines[item]
                                        item_stripped = _strip_comment(item_raw).strip()
                                        if not item_stripped:
                                            item += 1
                                            continue
                                        item_ind = _indent(item_raw)
                                        if item_ind <= 4:
                                            break
                                        if item_ind != 6 or not item_stripped.startswith("- "):
                                            raise PolicyError(
                                                f"{rel}: required PR event types must use a simple scalar list"
                                            )
                                        block_types.append(_scalar(item_stripped[2:].strip()))
                                        item += 1
                                    trigger_types = tuple(block_types)
                    sub += 1
            triggers[event] = Trigger(event, path_filtered, types_restricted, trigger_types)
            idx += 1

    jobs_index = None
    for idx, raw in enumerate(lines):
        if _indent(raw) == 0 and _strip_comment(raw).strip() == "jobs:":
            jobs_index = idx
            break
    if jobs_index is None:
        raise PolicyError(f"{rel}: missing top-level jobs:")

    jobs: dict[str, Job] = {}
    idx = jobs_index + 1
    while idx < len(lines):
        raw = lines[idx]
        stripped = _strip_comment(raw).strip()
        if not stripped:
            idx += 1
            continue
        if _indent(raw) == 0:
            break
        match = re.match(r"^\s{2}([A-Za-z0-9_-]+):\s*$", _strip_comment(raw))
        if not match:
            idx += 1
            continue
        job_id = match.group(1)
        end = idx + 1
        while end < len(lines):
            candidate = lines[end]
            candidate_stripped = _strip_comment(candidate).strip()
            if candidate_stripped and _indent(candidate) <= 2:
                break
            end += 1
        block = lines[idx + 1 : end]
        name = job_id
        if_expression: str | None = None
        needs: tuple[str, ...] = ()
        matrix: dict[str, list[str]] = {}
        uses: str | None = None
        matrix_indent = None
        for block_raw in block:
            block_clean = _strip_comment(block_raw)
            block_stripped = block_clean.strip()
            if not block_stripped:
                continue
            block_ind = _indent(block_raw)
            if block_ind == 4:
                name_match = re.match(r"^\s{4}name:\s*(.+)$", block_clean)
                if name_match:
                    name = _scalar(name_match.group(1))
                if_match = re.match(r"^\s{4}if:\s*(.+)$", block_clean)
                if if_match:
                    if_expression = _scalar(if_match.group(1))
                needs_match = re.match(r"^\s{4}needs:\s*(.*)$", block_clean)
                if needs_match:
                    raw_needs = needs_match.group(1).strip()
                    parsed_needs = _inline_list(raw_needs)
                    if parsed_needs is not None:
                        needs = tuple(parsed_needs)
                    elif raw_needs:
                        needs = (_scalar(raw_needs),)
                    else:
                        needs = ("<block-needs>",)
                uses_match = re.match(r"^\s{4}uses:\s*(.+)$", block_clean)
                if uses_match:
                    uses = _scalar(uses_match.group(1))
            if re.match(r"^\s{6}matrix:\s*$", block_clean):
                matrix_indent = 6
                continue
            if matrix_indent is not None:
                if block_ind <= matrix_indent:
                    matrix_indent = None
                    continue
                if block_ind == 8:
                    axis_match = re.match(
                        r"^\s{8}([A-Za-z0-9_-]+):\s*(.+)$", block_clean
                    )
                    if axis_match:
                        values = _inline_list(axis_match.group(2))
                        if values is not None:
                            matrix[axis_match.group(1)] = values
        jobs[job_id] = Job(
            job_id=job_id,
            name=name,
            if_expression=if_expression,
            needs=needs,
            matrix=matrix,
            uses=uses,
            source="\n".join([raw, *block]),
        )
        idx = end

    return Workflow(path=rel, triggers=triggers, jobs=jobs)


def load_policy(path: Path) -> dict:
    with path.open("rb") as stream:
        policy = tomllib.load(stream)
    if policy.get("schema") != 1:
        raise PolicyError(f"{path}: unsupported or missing schema = 1")
    producers = policy.get("producer", [])
    if not producers:
        raise PolicyError(f"{path}: no [[producer]] entries")
    seen_keys: set[tuple[str, str]] = set()
    seen_contexts: set[str] = set()
    for producer in producers:
        key = (producer.get("workflow", ""), producer.get("job", ""))
        if not all(key):
            raise PolicyError(f"{path}: producer missing workflow/job")
        if key in seen_keys:
            raise PolicyError(f"{path}: duplicate producer {key[0]}#{key[1]}")
        seen_keys.add(key)
        classification = producer.get("classification")
        if classification not in ALLOWED_CLASSIFICATIONS:
            raise PolicyError(
                f"{path}: {key[0]}#{key[1]} has invalid classification {classification!r}"
            )
        contexts = producer.get("contexts", [])
        if not contexts:
            raise PolicyError(f"{path}: {key[0]}#{key[1]} has no contexts")
        for context in contexts:
            if context in seen_contexts:
                raise PolicyError(f"{path}: duplicate PR context {context!r}")
            seen_contexts.add(context)
        if classification in {"required", "merge_component"} and producer.get("always_present") is not True:
            raise PolicyError(
                f"{path}: authoritative producer {key[0]}#{key[1]} must set always_present = true"
            )
        declared_trigger = producer.get("trigger", "pull_request")
        if declared_trigger not in PR_EVENTS:
            raise PolicyError(
                f"{path}: {key[0]}#{key[1]} has unsupported required trigger {declared_trigger!r}"
            )
        if declared_trigger == "pull_request_target":
            raise PolicyError(
                f"{path}: {key[0]}#{key[1]} must not use pull_request_target"
            )
    return policy


def discover_workflows(root: Path) -> dict[str, Workflow]:
    workflows_dir = root / ".github" / "workflows"
    workflows: dict[str, Workflow] = {}
    for path in sorted([*workflows_dir.glob("*.yml"), *workflows_dir.glob("*.yaml")]):
        workflow = parse_workflow(path, root)
        workflows[workflow.path] = workflow
    return workflows


def _effective_pr_jobs(workflows: dict[str, Workflow]) -> set[tuple[str, str]]:
    """Resolve PR-time producer jobs through same-repository reusable workflows."""

    actual: set[tuple[str, str]] = set()

    def visit(workflow_path: str, stack: tuple[str, ...]) -> None:
        if workflow_path in stack:
            cycle = " -> ".join([*stack, workflow_path])
            raise PolicyError(f"reusable workflow cycle in PR validation DAG: {cycle}")
        workflow = workflows.get(workflow_path)
        if workflow is None:
            raise PolicyError(f"reusable workflow target is missing: {workflow_path}")

        for job_id, job in workflow.jobs.items():
            if job.uses is None:
                actual.add((workflow_path, job_id))
                continue

            if not job.uses.startswith("./.github/workflows/"):
                raise PolicyError(
                    f"{workflow_path}#{job_id}: PR-time reusable workflow must be "
                    f"same-repository ./.github/workflows/*, got {job.uses!r}"
                )
            target = job.uses[2:]
            called = workflows.get(target)
            if called is None:
                raise PolicyError(
                    f"{workflow_path}#{job_id}: reusable workflow target not found: {target}"
                )
            if "workflow_call" not in called.triggers:
                raise PolicyError(
                    f"{workflow_path}#{job_id}: reusable workflow target {target} "
                    "does not declare workflow_call"
                )
            visit(target, (*stack, workflow_path))

    for workflow in workflows.values():
        if workflow.is_pr_time:
            visit(workflow.path, ())

    return actual


def _producer_contexts(producer: dict, job: Job) -> list[str]:
    axis = producer.get("matrix_axis")
    if axis is None:
        return [job.name]
    expected_values = producer.get("matrix_values", [])
    actual_values = job.matrix.get(axis)
    if actual_values != expected_values:
        raise PolicyError(
            f"{producer['workflow']}#{producer['job']}: matrix {axis!r} changed: "
            f"expected {expected_values}, got {actual_values}"
        )
    marker = "${{ matrix." + axis + " }}"
    if marker not in job.name:
        raise PolicyError(
            f"{producer['workflow']}#{producer['job']}: job name {job.name!r} "
            f"does not contain {marker!r}"
        )
    return [job.name.replace(marker, value) for value in actual_values]


def verify_repository(root: Path, policy: dict, ruleset: dict | None = None) -> None:
    workflows = discover_workflows(root)
    producers = {(item["workflow"], item["job"]): item for item in policy["producer"]}

    actual_pr_jobs = _effective_pr_jobs(workflows)

    policy_jobs = set(producers)
    missing_policy = sorted(actual_pr_jobs - policy_jobs)
    stale_policy = sorted(policy_jobs - actual_pr_jobs)
    if missing_policy:
        rendered = ", ".join(f"{path}#{job}" for path, job in missing_policy)
        raise PolicyError(f"unclassified PR-time producer(s): {rendered}")
    if stale_policy:
        rendered = ", ".join(f"{path}#{job}" for path, job in stale_policy)
        raise PolicyError(f"policy producer(s) missing from workflows: {rendered}")

    required_contexts: set[str] = set()
    merge_component_keys: list[tuple[str, str]] = []
    for key, producer in producers.items():
        workflow = workflows[key[0]]
        job = workflow.jobs[key[1]]
        contexts = _producer_contexts(producer, job)
        expected_contexts = producer["contexts"]
        if contexts != expected_contexts:
            raise PolicyError(
                f"{key[0]}#{key[1]} context drift: expected {expected_contexts}, got {contexts}"
            )

        classification = producer["classification"]
        if classification == "required":
            required_contexts.update(contexts)
        elif classification == "merge_component":
            merge_component_keys.append(key)

        if classification not in {"required", "merge_component"}:
            continue

        expected_trigger = producer.get("trigger", "pull_request")
        trigger = workflow.triggers.get(expected_trigger)
        if trigger is None:
            raise PolicyError(
                f"authoritative producer {key[0]}#{key[1]} must use {expected_trigger}"
            )
        if trigger.path_filtered:
            raise PolicyError(
                f"authoritative producer {key[0]}#{key[1]} has top-level "
                f"{expected_trigger} paths/paths-ignore filtering"
            )
        if trigger.types_restricted:
            canonical_types = {"opened", "reopened", "synchronize", "ready_for_review"}
            if (
                trigger.types is None
                or len(trigger.types) != len(canonical_types)
                or set(trigger.types) != canonical_types
            ):
                raise PolicyError(
                    f"authoritative producer {key[0]}#{key[1]} must use exactly "
                    "opened/reopened/synchronize/ready_for_review when pull_request "
                    "types are declared"
                )
        if job.needs and job.if_expression != "${{ always() }}":
            raise PolicyError(
                f"authoritative producer {key[0]}#{key[1]} has prerequisites {job.needs!r} "
                "but does not use the exact fail-closed job guard ${{ always() }}"
            )
        if job.if_expression not in {None, "${{ always() }}"}:
            raise PolicyError(
                f"authoritative producer {key[0]}#{key[1]} has an unsafe job-level if "
                f"condition: {job.if_expression!r}"
            )

    if merge_component_keys:
        required_keys = [
            key for key, producer in producers.items()
            if producer["classification"] == "required"
        ]
        if len(required_keys) != 1:
            raise PolicyError(
                "merge-component policy requires exactly one aggregate required producer"
            )
        gate_key = required_keys[0]
        gate_producer = producers[gate_key]
        if gate_producer["contexts"] != ["Merge Gate"]:
            raise PolicyError("aggregate required producer must expose exactly 'Merge Gate'")
        gate_job = workflows[gate_key[0]].jobs[gate_key[1]]
        component_workflows = {key[0] for key in merge_component_keys}
        if component_workflows != {gate_key[0]}:
            raise PolicyError(
                "all merge components must live in the same workflow as Merge Gate"
            )
        expected_needs = {key[1] for key in merge_component_keys}
        actual_needs = set(gate_job.needs)
        if len(gate_job.needs) != len(expected_needs) or actual_needs != expected_needs:
            raise PolicyError(
                "Merge Gate dependency set drift: "
                f"expected={sorted(expected_needs)}, got={list(gate_job.needs)}"
            )
        if 'NEEDS_JSON: ${{ toJSON(needs) }}' not in gate_job.source:
            raise PolicyError("Merge Gate must serialize the complete needs graph")
        aggregate_check = 'jq -e \'all(to_entries[]; .value.result == "success")\' <<<"$NEEDS_JSON"'
        if aggregate_check not in gate_job.source:
            raise PolicyError(
                "Merge Gate must fail closed unless every component result is success"
            )

    if ruleset is not None:
        verify_ruleset(policy, ruleset, required_contexts)


def verify_ruleset(policy: dict, ruleset: dict, required_contexts: set[str]) -> None:
    expected = policy["ruleset"]
    if ruleset.get("name") != expected["name"]:
        raise PolicyError(
            f"ruleset name drift: expected {expected['name']!r}, got {ruleset.get('name')!r}"
        )
    if ruleset.get("target") != "branch" or ruleset.get("enforcement") != "active":
        raise PolicyError("Protect main ruleset must target branches with active enforcement")
    source = expected.get("source")
    if not isinstance(source, str) or not source or expected.get("source_type") != "Repository":
        raise PolicyError("ruleset source identity must be explicit")
    if ruleset.get("source") != source or ruleset.get("source_type") != expected["source_type"]:
        raise PolicyError("ruleset source identity drift")
    if "bypass_actors" in ruleset and ruleset["bypass_actors"] != []:
        raise PolicyError("Protect main ruleset must not have bypass actors or malformed bypass data")
    conditions = ruleset.get("conditions")
    ref_name = conditions.get("ref_name") if isinstance(conditions, dict) else None
    if not isinstance(ref_name, dict):
        raise PolicyError("ruleset ref scope missing or malformed")
    for key in ("include", "exclude"):
        configured = expected.get(f"ref_{key}")
        if not isinstance(configured, list) or ref_name.get(key) != configured:
            raise PolicyError(f"ruleset ref {key} drift or missing policy")
    if expected["ref_include"] != ["refs/heads/main"] or expected["ref_exclude"] != []:
        raise PolicyError("ruleset must target only refs/heads/main")
    observed = ruleset.get("rules")
    if not isinstance(observed, list) or any(
        not isinstance(rule, dict) or not isinstance(rule.get("type"), str)
        for rule in observed
    ):
        raise PolicyError("ruleset rules missing or malformed")
    rule_by_type = {rule["type"]: rule for rule in observed}
    if len(rule_by_type) != len(observed):
        raise PolicyError("duplicate ruleset rule types")
    for required_type in (
        "deletion", "non_fast_forward", "required_linear_history",
        "pull_request", "required_status_checks",
    ):
        if required_type not in rule_by_type:
            raise PolicyError(f"ruleset missing {required_type!r} protection")

    pr = rule_by_type["pull_request"].get("parameters", {})
    if not isinstance(pr, dict):
        raise PolicyError("pull_request parameters malformed")
    review_types = {
        "required_approving_review_count": int,
        "dismiss_stale_reviews_on_push": bool,
        "required_reviewers": list,
        "require_code_owner_review": bool,
        "require_last_push_approval": bool,
        "required_review_thread_resolution": bool,
        "require_extra_approval_for_unattributed_changes": bool,
        "allowed_merge_methods": list,
    }
    for key, value_type in review_types.items():
        configured = expected.get(key)
        if type(configured) is not value_type or type(pr.get(key)) is not value_type or pr[key] != configured:
            raise PolicyError(f"pull_request.{key} drift or missing policy")
    if expected["required_approving_review_count"] < 0:
        raise PolicyError("required_approving_review_count must be nonnegative")
    if expected["allowed_merge_methods"] != ["squash"]:
        raise PolicyError("ruleset must remain squash-only")
    if expected["required_review_thread_resolution"] is not True:
        raise PolicyError("ruleset must require review-thread resolution")
    if expected["require_extra_approval_for_unattributed_changes"] is not True:
        raise PolicyError("ruleset must require extra approval for unattributed changes")

    checks = rule_by_type["required_status_checks"].get("parameters", {})
    if not isinstance(checks, dict):
        raise PolicyError("required_status_checks parameters malformed")
    configured_strict = expected.get("strict_required_status_checks_policy")
    if type(configured_strict) is not bool:
        raise PolicyError("ruleset strict_required_status_checks_policy must be an explicit boolean")
    actual_strict = checks.get("strict_required_status_checks_policy")
    if actual_strict is not configured_strict:
        raise PolicyError(
            "ruleset strict_required_status_checks_policy drift: "
            f"expected {configured_strict}, got {actual_strict}"
        )
    configured_create = expected.get("do_not_enforce_on_create")
    if type(configured_create) is not bool or checks.get("do_not_enforce_on_create") is not configured_create:
        raise PolicyError("required_status_checks.do_not_enforce_on_create drift or missing policy")
    live_checks = checks.get("required_status_checks")
    if not isinstance(live_checks, list) or any(
        not isinstance(item, dict) or not isinstance(item.get("context"), str)
        for item in live_checks
    ):
        raise PolicyError("live required checks missing or malformed")
    integration_id = expected.get("required_check_integration_id")
    if type(integration_id) is not int or integration_id <= 0:
        raise PolicyError("required-check integration must be explicit")
    wrong_integrations = sorted(
        item["context"] for item in live_checks
        if type(item.get("integration_id")) is not int or item["integration_id"] != integration_id
    )
    if wrong_integrations:
        raise PolicyError(
            f"required-check integration drift for contexts: {wrong_integrations}; "
            f"expected integration_id={integration_id}"
        )
    live_contexts = {item["context"] for item in live_checks}
    if live_contexts != required_contexts or len(live_checks) != len(live_contexts):
        missing = sorted(required_contexts - live_contexts)
        stale = sorted(live_contexts - required_contexts)
        raise PolicyError(
            f"live required-context drift: missing={missing}, stale={stale}, duplicate={len(live_checks) != len(live_contexts)}"
        )


def _glob_regex(pattern: str) -> re.Pattern[str]:
    out = ["^"]
    i = 0
    while i < len(pattern):
        ch = pattern[i]
        if ch == "*":
            if i + 1 < len(pattern) and pattern[i + 1] == "*":
                out.append(".*")
                i += 2
            else:
                out.append("[^/]*")
                i += 1
        elif ch == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(ch))
            i += 1
    out.append("$")
    return re.compile("".join(out))


def classify_compatibility_path(policy: dict, path: str) -> str:
    scope = policy["compatibility_scope"]
    for pattern in scope["run"]:
        if _glob_regex(pattern).match(path):
            return "run"
    for pattern in scope["skip"]:
        if _glob_regex(pattern).match(path):
            return "skip"
    return "unknown"


def compatibility_scope(policy: dict, paths: Iterable[str]) -> tuple[bool, list[str], list[str]]:
    run_paths: list[str] = []
    unknown: list[str] = []
    for path in sorted(set(paths)):
        classification = classify_compatibility_path(policy, path)
        if classification == "run":
            run_paths.append(path)
        elif classification == "unknown":
            unknown.append(path)
    if unknown:
        raise PolicyError("unclassified compatibility-scope path(s): " + ", ".join(unknown))
    return bool(run_paths), run_paths, unknown


def changed_paths(base_sha: str, head_sha: str) -> list[str]:
    completed = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", f"{base_sha}...{head_sha}"],
        check=True,
        text=True,
        stdout=subprocess.PIPE,
    )
    return [line for line in completed.stdout.splitlines() if line]


def cmd_verify(args: argparse.Namespace) -> None:
    root = Path(args.repository).resolve()
    policy = load_policy(root / args.policy)
    ruleset = None
    if args.ruleset_json:
        ruleset = json.loads(Path(args.ruleset_json).read_text(encoding="utf-8"))
    verify_repository(root, policy, ruleset)
    if ruleset is not None and "bypass_actors" not in ruleset:
        print("UNVERIFIED: Protect main bypass_actors omitted; see scoped live ruleset evidence policy")
    print("merge-gate policy verified")


def cmd_scope(args: argparse.Namespace) -> None:
    root = Path(args.repository).resolve()
    policy = load_policy(root / args.policy)
    if args.paths:
        paths = args.paths
    else:
        paths = changed_paths(args.base_sha, args.head_sha)
    relevant, run_paths, _ = compatibility_scope(policy, paths)
    print(f"compatibility relevant: {str(relevant).lower()}")
    if run_paths:
        print("compatibility-triggering paths:")
        for path in run_paths:
            print(f"  {path}")
    if args.github_output:
        with Path(args.github_output).open("a", encoding="utf-8") as stream:
            stream.write(f"relevant={str(relevant).lower()}\n")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Verify Arkst merge-gate policy and compatibility scope"
    )
    parser.add_argument("--repository", default=".")
    parser.add_argument("--policy", default=".github/gate-policy.toml")
    sub = parser.add_subparsers(dest="command", required=True)

    verify = sub.add_parser("verify")
    verify.add_argument("--ruleset-json")
    verify.set_defaults(func=cmd_verify)

    scope = sub.add_parser("compatibility-scope")
    source = scope.add_mutually_exclusive_group(required=True)
    source.add_argument("--paths", nargs="+")
    source.add_argument("--base-sha")
    scope.add_argument("--head-sha")
    scope.add_argument("--github-output")
    scope.set_defaults(func=cmd_scope)
    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    if args.command == "compatibility-scope" and args.base_sha and not args.head_sha:
        parser.error("--head-sha is required with --base-sha")
    try:
        args.func(args)
    except (
        PolicyError,
        OSError,
        subprocess.CalledProcessError,
        json.JSONDecodeError,
        tomllib.TOMLDecodeError,
    ) as exc:
        print(f"gate-policy error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
