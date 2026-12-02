#!/usr/bin/env python3
from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).with_name("verify_cargo_graph_ownership.py")
spec = importlib.util.spec_from_file_location("verify_cargo_graph_ownership", MODULE_PATH)
assert spec and spec.loader
mod = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = mod
spec.loader.exec_module(mod)

PATCH = '''[patch.crates-io.citationberg]
git = "https://github.com/typst/citationberg.git"
rev = "06a591e2f237d25e1dfdedac3f3d1494c496c52d"
'''

ACTION = "./.github/actions/cargo-deny-prebuilt"
ACTION_YAML = r'''name: cargo-deny official ARM64 prebuilt
runs:
  using: composite
  steps:
    - shell: bash
      run: |
        version="0.20.2"
        target="aarch64-unknown-linux-musl"
        expected_sha256="995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d"
        test "$RUNNER_OS" = "Linux"
        test "$RUNNER_ARCH" = "ARM64"
        test "$(uname -m)" = "aarch64"
        archive="$RUNNER_TEMP/cargo-deny-$version-$target.tar.gz"
        echo "$expected_sha256  $archive" | sha256sum --check --strict
        cargo-deny \
          --log-level "$CARGO_DENY_LOG_LEVEL" \
          --manifest-path "$CARGO_DENY_MANIFEST_PATH"
'''
DOCS_ONLY_STEP_GUARD = "${{ needs.scope.outputs.docs_only != 'true' }}"
CI_WORKFLOW = f'''jobs:
  deny:
    name: license
    steps:
      - uses: {ACTION}
        with:
          command: check
          arguments: --all-features
      - uses: {ACTION}
        with:
          manifest-path: tools/spikes/typst-in-process/Cargo.toml
          command: check
          arguments: --all-features
          command-arguments: advisories sources
'''
SECURITY_WORKFLOW = f'''jobs:
  audit:
    steps:
      - uses: {ACTION}
        with:
          command: check
          arguments: --all-features
      - uses: {ACTION}
        with:
          manifest-path: tools/spikes/typst-in-process/Cargo.toml
          command: check
          arguments: --all-features
          command-arguments: advisories sources
'''


class CargoGraphOwnershipTests(unittest.TestCase):
    def make_repo(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / ".github/workflows").mkdir(parents=True)
        (root / ".github/actions/cargo-deny-prebuilt").mkdir(parents=True)
        (root / ".github/actions/cargo-deny-prebuilt/action.yml").write_text(
            ACTION_YAML, encoding="utf-8"
        )
        (root / "crates/app").mkdir(parents=True)
        (root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/app"]\nexclude = [\n'
            '  "tools/spikes/typst-in-process",\n'
            '  "tools/spikes/typst-subprocess",\n]\n\n'
            + PATCH,
            encoding="utf-8",
        )
        (root / "crates/app/Cargo.toml").write_text(
            '[package]\nname = "app"\nversion = "0.1.0"\n', encoding="utf-8"
        )
        manifests = {
            "markdown-final-feasibility": '[package]\nname="a"\nversion="0.1.0"\npublish=false\n\n[workspace]\n\n[dependencies]\nmarkdown="=1.0.0"\n',
            "markdown-maintained-substrate-check": '[package]\nname="b"\nversion="0.1.0"\npublish=false\n\n[workspace]\n\n[dependencies]\nrushdown="=0.18.0"\n',
            "markdown-substrate": '[package]\nname="c"\nversion="0.1.0"\npublish=false\n\n[workspace]\n\n[dependencies]\nmarkdown-it="=0.6.1"\n',
            "rushdown-safety-gate": '[package]\nname="d"\nversion="0.1.0"\npublish=false\n\n[workspace]\n\n[dependencies]\nrushdown="=0.18.0"\n',
            "typst-in-process": '[package]\nname="e"\nversion="0.1.0"\npublish=false\n\n[dependencies]\ntypst="=0.15.1"\ntypst-layout="=0.15.1"\n\n'
            + PATCH,
            "typst-subprocess": '[package]\nname="f"\nversion="0.1.0"\npublish=false\n',
        }
        for name, content in manifests.items():
            directory = root / "tools/spikes" / name
            directory.mkdir(parents=True)
            (directory / "Cargo.toml").write_text(content, encoding="utf-8")
        (root / "Cargo.lock").write_text(
            "version = 4\n" + "".join(
                f'\n[[package]]\nname = "{name}"\nversion = "0.15.1"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                f'checksum = "{"a" * 64}"\n' for name in sorted(mod.PAIRED_TYPST_PACKAGES)
            ), encoding="utf-8"
        )
        entries = []
        for rel in sorted(mod.RESEARCH_MANIFESTS):
            entry = {
                "id": "research-" + rel.parent.name, "source": rel.as_posix(),
                "source_paths": [rel.as_posix()], "owner": "fixture",
                "authority": "https://crates.io/crates/typst",
                "mechanism": "fixture mechanism", "validation": "fixture validation",
                "provenance": {"ecosystem": "cargo", "directory": "/" + rel.parent.as_posix()},
            }
            if rel == mod.AUDITED_RESEARCH_MANIFEST:
                entry["strategy"] = "UPDATE_PR"
                entry["source_paths"] += ["Cargo.toml", "Cargo.lock"]
                entry["provenance"].update({
                    "paired_production_lock": "Cargo.lock",
                    "packages": sorted(mod.PAIRED_TYPST_PACKAGES),
                })
            else:
                evidence = Path("docs/research") / (rel.parent.name + ".md")
                (root / evidence).parent.mkdir(parents=True, exist_ok=True)
                (root / evidence).write_text("fixture historical report\n", encoding="utf-8")
                entry["strategy"] = "REVIEWED_FREEZE"
                entry["authority"] = evidence.as_posix()
                entry["source_paths"].append(evidence.as_posix())
                entry["provenance"]["manifest_blob"] = mod.recipe_blob(root / rel)
                entry["revisit"] = {"constraint": "EVIDENCE", "review_by": "2099-01-01",
                                    "rationale": "fixture comparison", "evidence": evidence.as_posix(),
                                    "trigger": "new approved research"}
            entries.append(entry)
        (root / mod.LIFECYCLE_REGISTRY).write_text(json.dumps({"entries": entries}), encoding="utf-8")
        (root / ".github/workflows/ci.yml").write_text(CI_WORKFLOW, encoding="utf-8")
        (root / ".github/workflows/security-audit.yml").write_text(
            SECURITY_WORKFLOW, encoding="utf-8"
        )
        return root

    def test_contained_repository_passes(self):
        mod.verify_repository(self.make_repo())

    def mutate_policy(self, root, change):
        path = root / mod.LIFECYCLE_REGISTRY
        policy = json.loads(path.read_text(encoding="utf-8"))
        change(policy["entries"])
        path.write_text(json.dumps(policy), encoding="utf-8")

    def test_missing_historical_constraint_fails_closed(self):
        root = self.make_repo()
        self.mutate_policy(root, lambda entries: entries[0]["revisit"].pop("constraint"))
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "bounded EVIDENCE"):
            mod.verify_repository(root)

    def test_historical_recipe_drift_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/markdown-final-feasibility/Cargo.toml"
        path.write_text(path.read_text().replace("=1.0.0", "=1.0.1"), encoding="utf-8")
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "historical recipe blob drift"):
            mod.verify_repository(root)

    def test_missing_lifecycle_root_fails_closed(self):
        root = self.make_repo()
        self.mutate_policy(root, lambda entries: entries.pop(0))
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "exactly six registered roots"):
            mod.verify_repository(root)

    def test_duplicate_lifecycle_root_fails_closed(self):
        root = self.make_repo()
        self.mutate_policy(root, lambda entries: entries.append(entries[0]))
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "duplicate or unknown"):
            mod.verify_repository(root)

    def test_runnable_typst_cannot_be_frozen(self):
        root = self.make_repo()
        def freeze(entries):
            next(e for e in entries if e["source"] == mod.AUDITED_RESEARCH_MANIFEST.as_posix())["strategy"] = "REVIEWED_FREEZE"
        self.mutate_policy(root, freeze)
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "paired UPDATE_PR ownership"):
            mod.verify_repository(root)

    def test_typst_locked_version_drift_fails_closed(self):
        root = self.make_repo()
        lock = root / "Cargo.lock"
        lock.write_text(lock.read_text().replace('version = "0.15.1"', 'version = "0.15.2"'), encoding="utf-8")
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "must match production Cargo.lock"):
            mod.verify_repository(root)

    def test_paired_new_version_passes_without_hardcoded_target(self):
        root = self.make_repo()
        lock = root / "Cargo.lock"
        lock.write_text(lock.read_text().replace('version = "0.15.1"', 'version = "0.16.2"'), encoding="utf-8")
        manifest = root / mod.AUDITED_RESEARCH_MANIFEST
        manifest.write_text(manifest.read_text().replace("=0.15.1", "=0.16.2"), encoding="utf-8")
        mod.verify_repository(root)

    def test_unregistered_manifest_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/rogue/Cargo.toml"
        path.parent.mkdir(parents=True)
        path.write_text(
            '[package]\nname="rogue"\nversion="0.1.0"\npublish=false\n\n[workspace]\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "unregistered research Cargo manifest"
        ):
            mod.verify_repository(root)

    def test_unisolated_manifest_fails_closed(self):
        root = self.make_repo()
        path = root / "Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                '  "tools/spikes/typst-subprocess",\n', ""
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must declare containment"
        ):
            mod.verify_repository(root)

    def test_publishable_research_package_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/typst-subprocess/Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8").replace("publish=false\n", ""),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "publish = false"
        ):
            mod.verify_repository(root)

    def test_non_exact_dependency_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/typst-in-process/Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                'typst="=0.15.1"', 'typst="0.15.1"'
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "exact full version"):
            mod.verify_repository(root)

    def test_partial_exact_dependency_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/typst-in-process/Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                'typst="=0.15.1"', 'typst="=0.15"'
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "exact full version"):
            mod.verify_repository(root)

    def test_research_lockfile_fails_closed(self):
        root = self.make_repo()
        (root / "tools/spikes/typst-in-process/Cargo.lock").write_text(
            "version=4\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must not commit lockfiles"
        ):
            mod.verify_repository(root)

    def test_production_path_dependency_fails_closed(self):
        root = self.make_repo()
        path = root / "crates/app/Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8")
            + '\n[dependencies]\nspike={path="../../tools/spikes/typst-subprocess"}\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must not depend on or override from research path"
        ):
            mod.verify_repository(root)

    def test_production_patch_path_fails_closed(self):
        root = self.make_repo()
        path = root / "Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8")
            + '\n[patch."https://example.invalid/index"]\nspike={path="tools/spikes/typst-subprocess"}\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must not depend on or override from research path"
        ):
            mod.verify_repository(root)

    def test_patch_drift_fails_closed(self):
        root = self.make_repo()
        path = root / "tools/spikes/typst-in-process/Cargo.toml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "06a591e2f237d25e1dfdedac3f3d1494c496c52d",
                "16a591e2f237d25e1dfdedac3f3d1494c496c52d",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must exactly match production"
        ):
            mod.verify_repository(root)

    def test_required_license_name_drift_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace("    name: license\n", "    name: audit\n"),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "must produce 'license'"):
            mod.verify_repository(root)

    def test_cargo_deny_action_identity_drift_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "./.github/actions/cargo-deny-prebuilt",
                "EmbarkStudios/cargo-deny-action@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                1,
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must use exact local action"
        ):
            mod.verify_repository(root)

    def test_cargo_deny_version_drift_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/actions/cargo-deny-prebuilt/action.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace('version="0.20.2"', 'version="0.20.3"'),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "version"):
            mod.verify_repository(root)

    def test_cargo_deny_asset_sha_drift_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/actions/cargo-deny-prebuilt/action.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d",
                "095c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "expected_sha256"):
            mod.verify_repository(root)

    def test_cargo_deny_command_shape_drift_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/actions/cargo-deny-prebuilt/action.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "        cargo-deny ",
                "        cargo-audit ",
                1,
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "cargo-deny command shape"
        ):
            mod.verify_repository(root)

    def test_cargo_deny_x64_reintroduction_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/actions/cargo-deny-prebuilt/action.yml"
        path.write_text(path.read_text(encoding="utf-8") + "\nx86_64\n", encoding="utf-8")
        with self.assertRaisesRegex(mod.CargoGraphOwnershipError, "must not use x86_64"):
            mod.verify_repository(root)

    def test_missing_typst_audit_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            f'''jobs:
  deny:
    name: license
    steps:
      - uses: {ACTION}
        with:
          command: check
          arguments: --all-features
''',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "audited research cargo-deny"
        ):
            mod.verify_repository(root)

    def test_exact_docs_only_supply_chain_contract_passes(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        content = path.read_text(encoding="utf-8")
        content = content.replace(
            "  deny:\n    name: license\n",
            "  deny:\n    name: license\n    needs: [scope]\n    if: ${{ always() }}\n",
        )
        content = content.replace(
            f"      - uses: {ACTION}\n",
            f"      - uses: {ACTION}\n        if: {DOCS_ONLY_STEP_GUARD}\n",
        )
        path.write_text(content, encoding="utf-8")
        mod.verify_repository(root)

    def test_docs_only_supply_chain_needs_without_always_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "  deny:\n    name: license\n",
                "  deny:\n    name: license\n    needs: [scope]\n",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must be unconditional or use exact docs-only contract"
        ):
            mod.verify_repository(root)

    def test_docs_only_supply_chain_wrong_step_guard_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        content = path.read_text(encoding="utf-8")
        content = content.replace(
            "  deny:\n    name: license\n",
            "  deny:\n    name: license\n    needs: [scope]\n    if: ${{ always() }}\n",
        )
        content = content.replace(
            f"      - uses: {ACTION}\n",
            f"      - uses: {ACTION}\n        if: {DOCS_ONLY_STEP_GUARD}\n",
        )
        content = content.replace(
            DOCS_ONLY_STEP_GUARD,
            "${{ github.actor != 'nobody' }}",
            1,
        )
        path.write_text(content, encoding="utf-8")
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must use exact docs-only guard"
        ):
            mod.verify_repository(root)

    def test_shared_deep_supply_chain_job_cannot_use_docs_only_contract(self):
        root = self.make_repo()
        path = root / ".github/workflows/security-audit.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "  audit:\n",
                "  audit:\n    needs: [scope]\n    if: ${{ always() }}\n",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "shared deep supply-chain authority job must remain unconditional"
        ):
            mod.verify_repository(root)

    def test_conditional_research_audit_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                f"      - uses: {ACTION}\n        with:\n          manifest-path: tools/spikes/typst-in-process/Cargo.toml",
                f"      - uses: {ACTION}\n        if: false\n        with:\n          manifest-path: tools/spikes/typst-in-process/Cargo.toml",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "research cargo-deny authority must not be conditional"
        ):
            mod.verify_repository(root)

    def test_research_continue_on_error_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                f"      - uses: {ACTION}\n        with:\n          manifest-path: tools/spikes/typst-in-process/Cargo.toml",
                f"      - uses: {ACTION}\n        continue-on-error: true\n        with:\n          manifest-path: tools/spikes/typst-in-process/Cargo.toml",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "research cargo-deny authority must not allow failure"
        ):
            mod.verify_repository(root)

    def test_conditional_production_audit_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                f"      - uses: {ACTION}\n        with:\n          command: check",
                f"      - uses: {ACTION}\n        if: false\n        with:\n          command: check",
                1,
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "production cargo-deny authority must not be conditional"
        ):
            mod.verify_repository(root)

    def test_production_continue_on_error_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                f"      - uses: {ACTION}\n        with:\n          command: check",
                f"      - uses: {ACTION}\n        continue-on-error: true\n        with:\n          command: check",
                1,
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "production cargo-deny authority must not allow failure"
        ):
            mod.verify_repository(root)

    def test_conditional_authority_job_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "  deny:\n    name: license\n",
                "  deny:\n    name: license\n    if: false\n",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "must be unconditional or use exact docs-only contract"
        ):
            mod.verify_repository(root)

    def test_authority_job_continue_on_error_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8").replace(
                "  deny:\n    name: license\n",
                "  deny:\n    name: license\n    continue-on-error: true\n",
            ),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "supply-chain authority job must not allow failure"
        ):
            mod.verify_repository(root)

    def test_typst_audit_outside_required_job_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            f'''jobs:
  deny:
    name: license
    steps:
      - uses: {ACTION}
        with:
          command: check
          arguments: --all-features
  research:
    steps:
      - uses: {ACTION}
        with:
          manifest-path: tools/spikes/typst-in-process/Cargo.toml
          command: check
          arguments: --all-features
          command-arguments: advisories sources
''',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "audited research cargo-deny"
        ):
            mod.verify_repository(root)

    def test_additional_cargo_deny_authority_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8")
            + f'''      - uses: {ACTION}
        with:
          manifest-path: tools/other/Cargo.toml
          command: check
          arguments: --all-features
''',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError, "unexpected additional cargo-deny authority"
        ):
            mod.verify_repository(root)

    def test_other_workflow_cannot_run_research_manifest(self):
        root = self.make_repo()
        (root / ".github/workflows/rogue.yml").write_text(
            'jobs:\n  x:\n    steps:\n      - run: cargo run --manifest-path tools/spikes/markdown-substrate/Cargo.toml\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError,
            "must not execute/package unaudited research",
        ):
            mod.verify_repository(root)

    def test_other_workflow_cannot_cd_to_research_root(self):
        root = self.make_repo()
        (root / ".github/workflows/rogue.yml").write_text(
            'jobs:\n  x:\n    steps:\n      - run: cd tools/spikes && cargo metadata\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError,
            "must not execute/package unaudited research",
        ):
            mod.verify_repository(root)

    def test_duplicate_allowed_manifest_reference_fails_closed(self):
        root = self.make_repo()
        path = root / ".github/workflows/ci.yml"
        path.write_text(
            path.read_text(encoding="utf-8")
            + '''      - uses: example/other-action@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
        with:
          manifest-path: tools/spikes/typst-in-process/Cargo.toml
''',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(
            mod.CargoGraphOwnershipError,
            "expected exactly one literal audited research manifest reference",
        ):
            mod.verify_repository(root)


if __name__ == "__main__":
    unittest.main()