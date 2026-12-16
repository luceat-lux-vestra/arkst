#!/usr/bin/env python3
from __future__ import annotations

import importlib.util
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).with_name("verify_gate_policy.py")
spec = importlib.util.spec_from_file_location("verify_gate_policy", MODULE_PATH)
assert spec and spec.loader
mod = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = mod
spec.loader.exec_module(mod)

BASE_CI = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  fmt:
    name: fmt
    runs-on: ubuntu-latest
    steps:
      - run: true
"""

POLICY = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**", "tools/**", "tests/**", "docs/compatibility/**"]
skip = ["docs/**", "*.md", ".github/**", ".cargo/config.toml", ".cargo/ci-macos-test.toml", ".mailmap", "clippy.toml"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "fmt"
classification = "required"
contexts = ["fmt"]
always_present = true
rationale = "fixture"
"""


def ruleset(contexts: list[str]) -> dict:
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
                        {"context": value, "integration_id": 15368}
                        for value in contexts
                    ],
                },
            },
        ],
    }


class GatePolicyNegativeTests(unittest.TestCase):
    def make_repo(
        self, workflow: str = BASE_CI, policy: str = POLICY
    ) -> tuple[tempfile.TemporaryDirectory, Path, dict]:
        tmp = tempfile.TemporaryDirectory()
        root = Path(tmp.name)
        (root / ".github" / "workflows").mkdir(parents=True)
        (root / ".github" / "workflows" / "ci.yml").write_text(
            textwrap.dedent(workflow).lstrip(), encoding="utf-8"
        )
        (root / ".github" / "gate-policy.toml").write_text(
            textwrap.dedent(policy).lstrip(), encoding="utf-8"
        )
        return tmp, root, mod.load_policy(root / ".github" / "gate-policy.toml")

    def test_live_strict_true_mismatches_committed_false_policy(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        live = ruleset(["fmt"])
        checks = next(rule for rule in live["rules"] if rule["type"] == "required_status_checks")
        checks["parameters"]["strict_required_status_checks_policy"] = True
        with self.assertRaisesRegex(mod.PolicyError, "strict_required_status_checks_policy drift"):
            mod.verify_repository(root, policy, live)

    def test_missing_committed_strict_policy_rejected(self):
        broken = POLICY.replace("strict_required_status_checks_policy = false\n", "", 1)
        tmp, root, policy = self.make_repo(policy=broken)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "must be an explicit boolean"):
            mod.verify_repository(root, policy, ruleset(["fmt"]))

    def test_live_review_fields_and_status_creation_are_explicit(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        for key, wrong in (
            ("required_approving_review_count", 1),
            ("dismiss_stale_reviews_on_push", False),
            ("required_reviewers", [{"id": 7}]),
            ("require_code_owner_review", True),
            ("require_last_push_approval", True),
            ("required_review_thread_resolution", False),
            ("require_extra_approval_for_unattributed_changes", False),
            ("allowed_merge_methods", ["merge"]),
        ):
            for missing in (False, True):
                with self.subTest(key=key, missing=missing):
                    live = ruleset(["fmt"])
                    pr = next(r["parameters"] for r in live["rules"] if r["type"] == "pull_request")
                    if missing:
                        del pr[key]
                    else:
                        pr[key] = wrong
                    with self.assertRaisesRegex(mod.PolicyError, key):
                        mod.verify_repository(root, policy, live)
        for value in (None, True):
            live = ruleset(["fmt"])
            checks = next(r["parameters"] for r in live["rules"] if r["type"] == "required_status_checks")
            checks["do_not_enforce_on_create"] = value
            with self.assertRaisesRegex(mod.PolicyError, "do_not_enforce_on_create"):
                mod.verify_repository(root, policy, live)

    def test_source_scope_duplicates_and_producer_drift_fail_closed(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        cases = [
            (lambda r: r.update(source="other/repo"), "source identity"),
            (lambda r: r["conditions"]["ref_name"].pop("exclude"), "ref exclude"),
            (lambda r: r["conditions"]["ref_name"].update(exclude=["refs/heads/main"]), "ref exclude"),
            (lambda r: r.update(bypass_actors=None), "bypass"),
            (lambda r: r["rules"].append(r["rules"][0]), "duplicate ruleset"),
            (lambda r: r["rules"].append(None), "malformed"),
            (lambda r: r["rules"][-1]["parameters"]["required_status_checks"].append({"context": "fmt", "integration_id": 15368}), "required-context drift"),
            (lambda r: r["rules"][-1]["parameters"]["required_status_checks"][0].pop("integration_id"), "integration drift"),
            (lambda r: r["rules"][-1]["parameters"]["required_status_checks"][0].update(integration_id=42), "integration drift"),
        ]
        for mutate, expected in cases:
            with self.subTest(expected=expected):
                live = ruleset(["fmt"])
                mutate(live)
                with self.assertRaisesRegex(mod.PolicyError, expected):
                    mod.verify_repository(root, policy, live)

    def test_clean_fixture_passes(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        mod.verify_repository(root, policy, ruleset(["fmt"]))

    def test_required_job_rename_fails(self):
        tmp, root, policy = self.make_repo(
            BASE_CI.replace("  fmt:\n", "  format:\n", 1)
        )
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "unclassified PR-time producer"):
            mod.verify_repository(root, policy)

    def test_required_job_removal_fails(self):
        workflow = (
            BASE_CI.split("jobs:\n", 1)[0]
            + "jobs:\n  other:\n    name: other\n    runs-on: ubuntu-latest\n"
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        with self.assertRaises(mod.PolicyError):
            mod.verify_repository(root, policy)

    def test_policy_required_context_omission_fails(self):
        bad = POLICY.replace('contexts = ["fmt"]', 'contexts = ["format"]')
        tmp, root, policy = self.make_repo(policy=bad)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "context drift"):
            mod.verify_repository(root, policy)

    def test_stale_live_required_context_fails(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, r"stale=\['old-context'\]"):
            mod.verify_repository(root, policy, ruleset(["fmt", "old-context"]))

    def test_required_producer_path_suppression_fails(self):
        workflow = BASE_CI.replace(
            "  pull_request:\n    branches: [main]",
            '  pull_request:\n    branches: [main]\n    paths: ["crates/**"]',
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "paths/paths-ignore"):
            mod.verify_repository(root, policy)

    def test_required_producer_ready_for_review_event_set_passes(self):
        workflow = BASE_CI.replace(
            "  pull_request:\n    branches: [main]",
            "  pull_request:\n    branches: [main]\n"
            "    types: [opened, reopened, synchronize, ready_for_review]",
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        mod.verify_repository(root, policy, ruleset(["fmt"]))

    def test_required_producer_noncanonical_event_restriction_fails(self):
        workflow = BASE_CI.replace(
            "  pull_request:\n    branches: [main]",
            "  pull_request:\n    branches: [main]\n"
            "    types: [opened, reopened, synchronize]",
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(
            mod.PolicyError,
            "must use exactly opened/reopened/synchronize/ready_for_review",
        ):
            mod.verify_repository(root, policy)

    def test_required_producer_prerequisite_without_always_fails(self):
        workflow = BASE_CI.replace(
            "jobs:\n",
            "jobs:\n"
            "  scope:\n"
            "    name: docs-only-scope\n"
            "    runs-on: ubuntu-latest\n",
        ).replace(
            "    name: fmt\n",
            "    name: fmt\n    needs: [scope]\n",
        )
        policy_text = POLICY + """
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "scope"
classification = "advisory"
contexts = ["docs-only-scope"]
always_present = true
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "does not use the exact fail-closed"):
            mod.verify_repository(root, policy)

    def test_required_producer_always_condition_passes(self):
        workflow = BASE_CI.replace(
            "    name: fmt\n", "    name: fmt\n    if: ${{ always() }}\n"
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        mod.verify_repository(root, policy, ruleset(["fmt"]))

    def test_required_producer_job_condition_fails(self):
        workflow = BASE_CI.replace(
            "    name: fmt\n", "    name: fmt\n    if: github.actor != 'nobody'\n"
        )
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "job-level if"):
            mod.verify_repository(root, policy)

    def test_unclassified_pr_job_fails(self):
        workflow = BASE_CI + "  surprise:\n    name: surprise\n    runs-on: ubuntu-latest\n"
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "unclassified PR-time producer"):
            mod.verify_repository(root, policy)

    def test_unknown_compatibility_path_fails_closed(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "unclassified compatibility-scope"):
            mod.compatibility_scope(policy, ["new-runtime/kernel.rs"])

    def test_new_crate_and_tool_paths_run_compatibility(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        relevant, paths, _ = mod.compatibility_scope(
            policy, ["crates/new-crate/src/lib.rs", "tools/new-oracle.py"]
        )
        self.assertTrue(relevant)
        self.assertEqual(paths, ["crates/new-crate/src/lib.rs", "tools/new-oracle.py"])

    def test_repository_metadata_paths_skip_compatibility(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        relevant, paths, unknown = mod.compatibility_scope(
            policy, [".cargo/config.toml", ".cargo/ci-macos-test.toml", ".mailmap", "clippy.toml"]
        )
        self.assertFalse(relevant)
        self.assertEqual(paths, [])
        self.assertEqual(unknown, [])

    def test_matrix_contexts_are_exact(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  test:
    name: test (${{ matrix.os }})
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-26.04-arm, macos-latest, windows-latest]
    runs-on: ${{ matrix.os }}
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "test"
classification = "required"
contexts = ["test (ubuntu-26.04-arm)", "test (macos-latest)", "test (windows-latest)"]
always_present = true
matrix_axis = "os"
matrix_values = ["ubuntu-26.04-arm", "macos-latest", "windows-latest"]
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        mod.verify_repository(
            root,
            policy,
            ruleset(
                [
                    "test (ubuntu-26.04-arm)",
                    "test (macos-latest)",
                    "test (windows-latest)",
                ]
            ),
        )

    def test_jdk25_reference_paths_run_compatibility(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        for path in [
            "crates/arkst-engine/src/locale.rs",
            "tools/generate_jdk25_locale_data.py",
            "tests/compat/corpus/jdk25.json",
            "docs/compatibility/quarkdown/reference-jvm.toml",
        ]:
            relevant, _, _ = mod.compatibility_scope(policy, [path])
            self.assertTrue(relevant, path)

    def test_docs_only_path_can_skip(self):
        tmp, root, policy = self.make_repo()
        self.addCleanup(tmp.cleanup)
        relevant, paths, _ = mod.compatibility_scope(policy, ["docs/guide.md"])
        self.assertFalse(relevant)
        self.assertEqual(paths, [])


    def test_other_pull_request_target_required_producer_fails_closed(self):
        bad_policy = POLICY + """
[[producer]]
workflow = ".github/workflows/other.yml"
job = "other"
trigger = "pull_request_target"
classification = "required"
contexts = ["other"]
always_present = true
rationale = "must not be allowed"
"""
        tmp, root, _ = self.make_repo()
        self.addCleanup(tmp.cleanup)
        (root / ".github" / "gate-policy.toml").write_text(
            textwrap.dedent(bad_policy).lstrip(), encoding="utf-8"
        )
        with self.assertRaisesRegex(
            mod.PolicyError,
            "must not use pull_request_target",
        ):
            mod.load_policy(root / ".github" / "gate-policy.toml")


    def test_merge_component_graph_passes_with_single_aggregate(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  fmt:
    name: fmt
    runs-on: ubuntu-latest
  clippy:
    name: clippy
    runs-on: ubuntu-latest
  merge_gate:
    name: Merge Gate
    needs: [fmt, clippy]
    if: ${{ always() }}
    runs-on: ubuntu-latest
    steps:
      - name: Aggregate
        env:
          NEEDS_JSON: ${{ toJSON(needs) }}
        run: |
          jq -e 'all(to_entries[]; .value.result == "success")' <<<"$NEEDS_JSON"
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "fmt"
classification = "merge_component"
contexts = ["fmt"]
always_present = true
rationale = "fixture"
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "clippy"
classification = "merge_component"
contexts = ["clippy"]
always_present = true
rationale = "fixture"
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "merge_gate"
classification = "required"
contexts = ["Merge Gate"]
always_present = true
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        mod.verify_repository(root, policy, ruleset(["Merge Gate"]))

    def test_merge_gate_missing_component_dependency_fails(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  fmt:
    name: fmt
    runs-on: ubuntu-latest
  clippy:
    name: clippy
    runs-on: ubuntu-latest
  merge_gate:
    name: Merge Gate
    needs: [fmt]
    if: ${{ always() }}
    runs-on: ubuntu-latest
    steps:
      - name: Aggregate
        env:
          NEEDS_JSON: ${{ toJSON(needs) }}
        run: |
          jq -e 'all(to_entries[]; .value.result == "success")' <<<"$NEEDS_JSON"
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "fmt"
classification = "merge_component"
contexts = ["fmt"]
always_present = true
rationale = "fixture"
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "clippy"
classification = "merge_component"
contexts = ["clippy"]
always_present = true
rationale = "fixture"
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "merge_gate"
classification = "required"
contexts = ["Merge Gate"]
always_present = true
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "Merge Gate dependency set drift"):
            mod.verify_repository(root, policy)

    def test_merge_gate_non_fail_closed_aggregate_fails(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  fmt:
    name: fmt
    runs-on: ubuntu-latest
  merge_gate:
    name: Merge Gate
    needs: [fmt]
    if: ${{ always() }}
    runs-on: ubuntu-latest
    steps:
      - name: Aggregate
        env:
          NEEDS_JSON: ${{ toJSON(needs) }}
        run: echo "not an aggregate"
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "fmt"
classification = "merge_component"
contexts = ["fmt"]
always_present = true
rationale = "fixture"
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "merge_gate"
classification = "required"
contexts = ["Merge Gate"]
always_present = true
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        with self.assertRaisesRegex(mod.PolicyError, "fail closed"):
            mod.verify_repository(root, policy)



    def test_local_reusable_workflow_jobs_are_discovered_as_pr_producers(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  deep:
    name: Deep
    uses: ./.github/workflows/deep.yml
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/deep.yml"
job = "verify"
classification = "advisory"
contexts = ["deep-verify"]
always_present = false
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        (root / ".github/workflows/deep.yml").write_text(
            textwrap.dedent(
                """
                name: Deep
                on:
                  workflow_call:
                jobs:
                  verify:
                    name: deep-verify
                    runs-on: ubuntu-latest
                    steps:
                      - run: true
                """
            ).lstrip(),
            encoding="utf-8",
        )
        mod.verify_repository(root, policy)

    def test_unclassified_reusable_child_job_fails(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  anchor:
    name: anchor
    runs-on: ubuntu-latest
  deep:
    name: Deep
    uses: ./.github/workflows/deep.yml
"""
        policy_text = """
schema = 1
[ruleset]
name = "Protect main"
source = "fixture/arkst"
source_type = "Repository"
ref_include = ["refs/heads/main"]
ref_exclude = []
required_approving_review_count = 0
dismiss_stale_reviews_on_push = true
required_reviewers = []
require_code_owner_review = false
require_last_push_approval = false
required_review_thread_resolution = true
require_extra_approval_for_unattributed_changes = true
allowed_merge_methods = ["squash"]
do_not_enforce_on_create = false
required_check_integration_id = 15368
strict_required_status_checks_policy = false
[compatibility_scope]
run = ["crates/**"]
skip = ["docs/**"]
[[producer]]
workflow = ".github/workflows/ci.yml"
job = "anchor"
classification = "advisory"
contexts = ["anchor"]
always_present = false
rationale = "fixture"
"""
        tmp, root, policy = self.make_repo(workflow, policy_text)
        self.addCleanup(tmp.cleanup)
        (root / ".github/workflows/deep.yml").write_text(
            textwrap.dedent(
                """
                name: Deep
                on:
                  workflow_call:
                jobs:
                  verify:
                    name: deep-verify
                    runs-on: ubuntu-latest
                    steps:
                      - run: true
                """
            ).lstrip(),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.PolicyError, r"unclassified PR-time producer.*deep.yml#verify"
        ):
            mod.verify_repository(root, policy)

    def test_reusable_workflow_cycle_fails_closed(self):
        workflow = """
name: CI
on:
  pull_request:
    branches: [main]
jobs:
  deep:
    name: Deep
    uses: ./.github/workflows/deep.yml
"""
        tmp, root, policy = self.make_repo(workflow)
        self.addCleanup(tmp.cleanup)
        (root / ".github/workflows/deep.yml").write_text(
            textwrap.dedent(
                """
                name: Deep
                on:
                  workflow_call:
                jobs:
                  recurse:
                    name: recurse
                    uses: ./.github/workflows/deep.yml
                """
            ).lstrip(),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.PolicyError, "reusable workflow cycle"):
            mod.verify_repository(root, policy)


class NativeLinuxSupplyChainScopeTests(unittest.TestCase):
    """The native ARM runner must not silently narrow the cargo-deny graph."""

    def test_x64_and_arm64_linux_are_both_audited(self):
        import tomllib

        policy_path = Path(__file__).resolve().parents[2] / "deny.toml"
        with policy_path.open("rb") as stream:
            targets = tomllib.load(stream)["graph"]["targets"]
        triples = {entry["triple"] for entry in targets}
        self.assertIn("x86_64-unknown-linux-gnu", triples)
        self.assertIn("aarch64-unknown-linux-gnu", triples)



if __name__ == "__main__":
    unittest.main()
