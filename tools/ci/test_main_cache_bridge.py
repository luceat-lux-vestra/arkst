#!/usr/bin/env python3
"""Fail-closed contract for trusted main -> PR macOS/Windows Rust caches."""

from __future__ import annotations

import json
import unittest
from fnmatch import fnmatchcase
from pathlib import Path
import re
import tomllib

import posixpath


ROOT = Path(__file__).resolve().parents[2]
PRODUCER = ROOT / ".github/workflows/sccache-main-producer.yml"
CONSUMER = ROOT / ".github/workflows/ci.yml"
RUST_CACHE = "Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0"
MACOS_PROFILE = ROOT / ".cargo/ci-macos-test.toml"
MACOS_PROFILE_ARGS = "${{ matrix.os == 'macos-latest' && '--config .cargo/ci-macos-test.toml' || '' }}"
MACOS_PROFILE_KEY = "${{ matrix.os == 'macos-latest' && format('macos-test-profile-{0}', hashFiles('.cargo/ci-macos-test.toml')) || '' }}"

# The producer is an optional CI cache warmer, not a second main product-test run.
# Cargo dependency/build configuration changes seed; ordinary source/docs do not.
EXPECTED_SEED_PATHS = {
    "Cargo.toml", "Cargo.lock", "**/Cargo.toml", "**/Cargo.lock",
    ".cargo/**", "**/.cargo/**", "rust-toolchain", "rust-toolchain.toml",
    ".github/workflows/sccache-main-producer.yml",
}


def validate_seed_paths(producer: str) -> None:
    header = producer.split("\njobs:", 1)[0]
    match = re.search(
        r"(?m)^  push:\n    branches: \[main\]\n(?:    #[^\n]*\n)*    paths:\n"
        r"((?:      - '[^']+'\n)+)",
        header,
    )
    if not match:
        raise ValueError("protected-main cache seed requires static path gating")
    actual = set(re.findall(r"(?m)^      - '([^']+)'$", match.group(1)))
    if actual != EXPECTED_SEED_PATHS:
        raise ValueError(f"seed path policy drift: {actual ^ EXPECTED_SEED_PATHS}")
    positive = (
        "Cargo.toml", "Cargo.lock", "crates/arkst-cli/Cargo.toml",
        ".cargo/config.toml", "crates/x/.cargo/config.toml",
        "rust-toolchain.toml", ".github/workflows/sccache-main-producer.yml",
    )
    negative = (
        "README.md", "docs/compatibility/notes.md", "crates/arkst-cli/src/lib.rs",
        "tools/ci/test_main_cache_bridge.py", ".github/workflows/ci.yml",
    )
    for path in positive:
        if not any(fnmatchcase(path, glob) for glob in actual):
            raise ValueError(f"required seed input ignored: {path}")
    for path in negative:
        if any(fnmatchcase(path, glob) for glob in actual):
            raise ValueError(f"source-only CI cache re-seeding: {path}")



def strip_yaml_comment(line: str) -> str:
    """Preserve literal hashes in plain scalars; only separated # starts a comment."""
    single = double = escaped = False
    for i, char in enumerate(line):
        if escaped:
            escaped = False
            continue
        if char == "\\" and double:
            escaped = True
        elif char == "'" and not double:
            single = not single
        elif char == '"' and not single:
            double = not double
        elif char == "#" and not single and not double and (i == 0 or line[i - 1] in " \t"):
            return line[:i].rstrip(" \t")
    return line.rstrip(" \t")


def scalar(value: str) -> str:
    value = strip_yaml_comment(value).strip(" \t")
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        return value[1:-1]
    return value


def job_body(workflow: str, job: str) -> str:
    """Bound a job to its top-level sibling header, ignoring comments."""
    lines = workflow.splitlines()
    matches = [
        i for i, line in enumerate(lines)
        if strip_yaml_comment(line) == f"  {job}:"
    ]
    if len(matches) != 1:
        raise ValueError(f"expected one job {job}")
    body = []
    for line in lines[matches[0] + 1:]:
        clean = strip_yaml_comment(line)
        if clean.strip() and len(clean) - len(clean.lstrip(" ")) <= 2:
            break
        body.append(line)
    return "\n".join(body)


def step_body(job: str, name: str) -> str:
    """Bound a named step, including when followed by an unnamed step."""
    lines = job.splitlines()
    matches = [
        i for i, line in enumerate(lines)
        if strip_yaml_comment(line) == f"      - name: {name}"
    ]
    if len(matches) != 1:
        raise ValueError(f"expected one step {name}")
    body = []
    for line in lines[matches[0] + 1:]:
        if re.match(r"^      -(?:[ \t]|$)", line):
            break
        body.append(line)
    return "\n".join(body)


def scalar_fields(step: str, mapping: str) -> dict[str, str]:
    """Read the restricted block mapping used by the cache and test steps.

    Reject duplicate keys, unsupported mapping syntax and non-scalar fields.
    """
    lines = [strip_yaml_comment(line) for line in step.splitlines()]
    matches = [
        i for i, line in enumerate(lines)
        if re.match(rf"^        {re.escape(mapping)}:", line)
    ]
    if len(matches) != 1 or lines[matches[0]] != f"        {mapping}:":
        raise ValueError(f"expected one block mapping {mapping}")
    fields: dict[str, str] = {}
    for line in lines[matches[0] + 1:]:
        if not line.strip():
            continue
        if len(line) - len(line.lstrip(" ")) <= 8:
            break
        field = re.fullmatch(r"""          (['"]?)([\w-]+)\1:[ \t]*(.+)""", line)
        if not field:
            raise ValueError(f"unsupported scalar field in {mapping}: {line!r}")
        key = field.group(2)
        if key in fields:
            raise ValueError(f"duplicate {mapping} field {key}")
        fields[key] = scalar(field.group(3))
    return fields


def require_profile_key(step: str, save_if: str) -> None:
    fields = scalar_fields(step, "with")
    if fields != {"key": MACOS_PROFILE_KEY, "save-if": save_if}:
        raise ValueError("platform cache inputs must match the exact role-specific contract")


def validate(producer: str, consumer: str) -> None:
    """Refuse a cache producer that cannot populate the PR test cache family."""
    def require(haystack: str, needle: str, reason: str) -> None:
        if needle not in haystack:
            raise ValueError(f"{reason}: missing {needle!r}")

    require(producer, "on:\n  push:\n    branches: [main]", "trusted main-only event")
    require(producer, "\n  workflow_dispatch:\n", "manual cache recovery")
    validate_seed_paths(producer)
    if "\n  pull_request:" in producer or "\n  pull_request_target:" in producer:
        raise ValueError("untrusted events must not populate protected-main cache")

    # rust-cache hashes variables beginning with CARGO, including CARGO_INCREMENTAL.
    # Unlike the ARM sccache producer, the PR test cache is keyed before
    # rust-cache injects CARGO_INCREMENTAL=0; prevent producer-only key drift.
    producer_global = producer.split("\njobs:\n", 1)[0]
    if "CARGO_INCREMENTAL:" in producer_global:
        raise ValueError("producer-only CARGO_INCREMENTAL must not alter test cache keys")
    require(producer, '  produce:\n    env:\n', "bounded ARM producer environment")
    require(producer.split("\n  test:\n", 1)[0], 'CARGO_INCREMENTAL: "0"', "ARM producer incremental policy")

    require(producer, "\n  test:\n", "matching PR job ID")
    seed = job_body(producer, "test")
    test_consumer = job_body(consumer, "test")
    require(seed, "os: [macos-latest, windows-latest]", "both platforms")
    require(seed, "runs-on: " + "$" + "{{ matrix.os }}", "OS-matched runner")
    require(seed, "test \"$GITHUB_REF\" = \"refs/heads/$DEFAULT_BRANCH\"", "main authority")
    require(seed, 'test "$(git rev-parse HEAD)" = "$EXPECTED_SHA"', "SHA authority")
    require(seed, RUST_CACHE, "same pinned Rust cache action")
    require(seed, "id: platform-rust-cache", "cache hit identity")
    cache_miss_guard = "if: " + "$" + "{{ steps.platform-rust-cache.outputs.cache-hit != 'true' }}"
    for named_step in (
        "Install Typst 0.15.1 (pinned)",
        "Test default CLI feature boundary",
        "Test workspace (Typst required)",
    ):
        step_prefix = "      - name: " + named_step + "\n"
        require(seed, step_prefix, "main producer step identity")
        body = step_body(seed, named_step)
        require(body, cache_miss_guard, "cache-hit skip protection")

    require(seed, "save-if: " + "$" + "{{ github.ref == 'refs/heads/main' }}", "main-only cache writer")
    require(seed, "CARGO_PROFILE_TEST_DEBUG=1", "Windows debug parity")
    require(seed, "toolchain: stable", "toolchain parity")
    require(consumer, "toolchain: stable", "PR toolchain parity")
    require(producer, "  RUSTUP_TOOLCHAIN: stable", "producer stable environment")
    require(consumer, "  RUSTUP_TOOLCHAIN: stable", "PR stable environment")
    require(seed, "typst-version: 0.15.1", "Typst parity")
    for command in (
        "cargo test --locked -p arkst-cli --no-default-features",
        "cargo test --locked --workspace --all-targets --all-features",
        'ARKST_REQUIRE_TYPST: "1"',
    ):
        require(seed, command, "test workload parity")
        require(consumer, command, "PR test workload parity")

    name = "      - name: Restore Rust cache (macOS/Windows)"
    require(consumer, name, "PR restore-only cache")
    section = step_body(test_consumer, "Restore Rust cache (macOS/Windows)")
    require(section, RUST_CACHE, "same pinned PR Rust cache action")
    require(section, "matrix.os != 'ubuntu-26.04-arm'", "non-Linux matrix guard")
    require(section, "save-if: false", "PR cannot create per-merge-ref cache")
    # The profile must select the same workload and distinct fallback family
    # in the producer and consumer, without changing the Windows cache key.
    seed_cache = step_body(seed, "Restore and populate protected-main Rust test cache")
    require_profile_key(seed_cache, "${{ github.ref == 'refs/heads/main' }}")
    require_profile_key(section, "false")
    for job, workspace_step in (
        (seed, "Test workspace (Typst required)"),
        (test_consumer, "Test (Typst required)"),
    ):
        for name, command in (
            ("Test default CLI feature boundary", "cargo test --locked -p arkst-cli --no-default-features"),
            (workspace_step, "cargo test --locked --workspace --all-targets --all-features"),
        ):
            step = step_body(job, name)
            lines = [strip_yaml_comment(line) for line in step.splitlines()]
            run_lines = [i for i, line in enumerate(lines) if re.match(r"""^        (?:run|'run'|"run"):""", line)]
            expected = f"        run: {command} {MACOS_PROFILE_ARGS}"
            if len(run_lines) != 1 or lines[run_lines[0]] != expected:
                raise ValueError(f"macOS test profile missing from {name}")
            # Plain YAML scalars can fold subsequent indented lines into the
            # command. This restricted contract permits only a single line.
            following = next((line for line in lines[run_lines[0] + 1:] if line.strip()), "")
            if following.startswith("         "):
                raise ValueError(f"multiline native run scalar in {name}")
        if scalar_fields(step_body(job, workspace_step), "env").get("ARKST_REQUIRE_TYPST") != "1":
            raise ValueError("Typst required workspace must set ARKST_REQUIRE_TYPST=1")
    for workflow in (producer, consumer):
        active = "\n".join(strip_yaml_comment(line) for line in workflow.splitlines())
        if active.count(MACOS_PROFILE_ARGS) != 2:
            raise ValueError("macOS test profile escaped platform test steps")
        # The two exact named commands are already required. Check additional
        # literal --config selections, not ordinary references to the filename.
        # This is a restricted workflow contract, not a general shell parser.
        # Decode the JSON-compatible subset of YAML double-quoted commands.
        # Fall back to the raw scalar for unrelated valid YAML escapes, while
        # failing closed if an unsupported double-quoted scalar references
        # cargo --config or the macOS profile filename.
        def _decode_run_scalar(match: re.Match[str]) -> str:
            raw = match.group(1)
            try:
                return json.loads(raw)
            except json.JSONDecodeError as exc:
                if "ci-macos-test.toml" in raw.lower() or "--config" in raw:
                    raise ValueError(f"unsupported YAML double-quoted run scalar: {raw!r}") from exc
                return raw

        extra = re.sub(
            r"""(?m)^[ \t]*(?:-[ \t]+)?(?:run|'run'|"run"):[ \t\r\n]*(".*)$""",
            _decode_run_scalar,
            active.replace(MACOS_PROFILE_ARGS, ""),
        )
        for match in re.finditer(
            r"""--config(?:[ \t\r\n]+|=)((?:"[^"\n]*"|'[^'\n]*'|[^ \t\r\n;&|<>()"']+)+)""",
            extra,
        ):
            # Resolve shell quote concatenation (e.g. ".cargo/ci-"macos-test.toml)
            # and strip surrounding YAML/shell quotes. Compare case-insensitively
            # because macOS runners use case-insensitive APFS by default.
            raw_token = match.group(1)
            dequoted = raw_token.replace('"', "").replace("'", "")
            norm = posixpath.normpath(dequoted).lower()
            norm_glob = posixpath.normpath(dequoted.rstrip("*?")).lower()
            if (
                norm.endswith("/ci-macos-test.toml")
                or norm == "ci-macos-test.toml"
                or norm_glob.endswith("/ci-macos-test.toml")
                or norm_glob == "ci-macos-test.toml"
                or (any(ch in dequoted for ch in "*?$`") and "ci-macos-test" in dequoted.lower())
            ):
                raise ValueError("unexpected direct macOS profile selection")
    if "save-if: true" in section:
        raise ValueError("PR Rust cache must not be writable")
    # This CI-only LGPL-3.0 action was already pinned in CI before the
    # producer was introduced. Any license-policy exception must be scoped
    # to that exact reviewed SHA, never LGPL globally or a wildcard action.
    exception = "pkg:githubactions/Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0"
    lines = [line for line in consumer.splitlines() if "allow-dependencies-licenses:" in line]
    if len(lines) != 1:
        raise ValueError("expected one authoritative dependency license exception list")
    allowed = lines[0].split("allow-dependencies-licenses:", 1)[1]
    action_exemptions = [item.strip() for item in allowed.split(",") if item.strip().startswith("pkg:githubactions/")]
    if action_exemptions != [exception]:
        raise ValueError("GitHub Actions license exception must match reviewed SHA exactly")
    license_allow = [line for line in consumer.splitlines() if "allow-licenses:" in line]
    if any("LGPL" in line for line in license_allow):
        raise ValueError("must not globally allow LGPL")



class MainCacheBridgeContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.producer = PRODUCER.read_text(encoding="utf-8")
        cls.consumer = CONSUMER.read_text(encoding="utf-8")

    def test_current_repository_contract(self) -> None:
        validate(self.producer, self.consumer)

    def test_macos_profile_preserves_workspace_and_other_profiles(self) -> None:
        self.assertEqual(
            tomllib.loads(MACOS_PROFILE.read_text(encoding="utf-8")),
            {"profile": {"test": {"package": {"*": {"debug": 0}}}}},
        )

    def test_macos_profile_cache_identity_must_match(self) -> None:
        for side in ("producer", "consumer"):
            with self.subTest(side=side):
                seed = self.producer.replace(MACOS_PROFILE_KEY, "'other-profile'", 1) if side == "producer" else self.producer
                pr = self.consumer.replace(MACOS_PROFILE_KEY, "'other-profile'", 1) if side == "consumer" else self.consumer
                with self.assertRaises(ValueError):
                    validate(seed, pr)

    def test_macos_profile_applies_to_both_test_commands(self) -> None:
        for side in ("producer", "consumer"):
            for command in (
                "cargo test --locked -p arkst-cli --no-default-features",
                "cargo test --locked --workspace --all-targets --all-features",
            ):
                with self.subTest(side=side, command=command):
                    source = self.producer if side == "producer" else self.consumer
                    configured = f"run: {command} {MACOS_PROFILE_ARGS}"
                    self.assertEqual(source.count(configured), 1)
                    bad = source.replace(configured, f"run: {command}", 1)
                    seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                    with self.assertRaises(ValueError):
                        validate(seed, pr)

    def test_profile_command_continuation_rejected(self) -> None:
        for side in ("producer", "consumer"):
            for command in (
                "cargo test --locked -p arkst-cli --no-default-features",
                "cargo test --locked --workspace --all-targets --all-features",
            ):
                for continuation in ("\n          -- --list", "\n          # comment\n          -- --list"):
                    with self.subTest(side=side, command=command, continuation=continuation):
                        source = self.producer if side == "producer" else self.consumer
                        configured = f"run: {command} {MACOS_PROFILE_ARGS}"
                        self.assertEqual(source.count(configured), 1)
                        bad = source.replace(configured, configured + continuation, 1)
                        seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                        with self.assertRaises(ValueError):
                            validate(seed, pr)

    def test_profile_command_unicode_whitespace_rejected(self) -> None:
        for side in ("producer", "consumer"):
            for command in (
                "cargo test --locked -p arkst-cli --no-default-features",
                "cargo test --locked --workspace --all-targets --all-features",
            ):
                source = self.producer if side == "producer" else self.consumer
                configured = f"run: {command} {MACOS_PROFILE_ARGS}"
                for suffix in ("\u00a0", "\u2003", "\u00a0#not-a-comment"):
                    with self.subTest(side=side, command=command, suffix=suffix):
                        self.assertEqual(source.count(configured), 1)
                        bad = source.replace(configured, configured + suffix, 1)
                        seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                        with self.assertRaises(ValueError):
                            validate(seed, pr)

    def test_quoted_and_folded_extra_profile_commands_rejected(self) -> None:
        for run in (
            "run: cargo check --locked --config=.cargo/ci-macos-test.toml&& true",
            "run: cargo check --config .cargo/ci-macos-test.toml|cat",
            "run: cargo check --config=.cargo/ci-macos-test.toml>log",
            "run: 'cargo test --locked --config .cargo/ci-macos-test.toml'",
            'run: "cargo test --locked --config .cargo/ci-macos-test.toml"',
            r'run: "cargo test --locked --config \".cargo/ci-macos-test.toml\""',
            'run: # quoted scalar below key\n\n          ' + r'"cargo test --locked --config \".cargo/ci-macos-test.toml\""',
            r'run: "cargo test --config=\u0022.cargo/ci-macos-test.toml\u0022"',
            "run: >-\n        cargo test --locked --config\n        .cargo/ci-macos-test.toml",
            "run: cargo check --config=.cargo/ci-macos-test.toml*",
            'run: cargo check --config ".cargo/ci-"macos-test.toml',
            "run: cargo check --config .cargo/CI-MACOS-TEST.TOML",
            r'run: "cargo test --config \x22.cargo/ci-macos-test.toml\x22"',
        ):
            for side in ("producer", "consumer"):
                with self.subTest(run=run, side=side):
                    source = self.producer if side == "producer" else self.consumer
                    bad = source + f"\n  decoy:\n    steps:\n      - {run}\n"
                    seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                    with self.assertRaises(ValueError):
                        validate(seed, pr)

    def test_unrelated_yaml_escape_in_double_quoted_run_allowed(self) -> None:
        run = r'run: "printf \x22ok\x22"'
        for side in ("producer", "consumer"):
            with self.subTest(side=side):
                source = self.producer if side == "producer" else self.consumer
                ok = source + f"\n  decoy:\n    steps:\n      - {run}\n"
                seed, pr = (ok, self.consumer) if side == "producer" else (self.producer, ok)
                validate(seed, pr)

    def test_profile_command_in_later_job_cannot_satisfy_native_step(self) -> None:
        command = "cargo test --locked --workspace --all-targets --all-features"
        configured = f"run: {command} {MACOS_PROFILE_ARGS}"
        bad = self.consumer.replace(configured, f"run: {command}", 1)
        for header in ("  decoy:", "  decoy: # sibling job"):
            with self.subTest(header=header):
                candidate = bad + f"\n{header}\n    steps:\n      - name: Decoy\n        {configured}\n"
                with self.assertRaises(ValueError):
                    validate(self.producer, candidate)

    def test_shared_key_cannot_replace_or_override_profile_key(self) -> None:
        for side in ("producer", "consumer"):
            for replacement in (
                f"shared-key: {MACOS_PROFILE_KEY}",
                f"'shared-key': {MACOS_PROFILE_KEY}",
                f'"shared-key": {MACOS_PROFILE_KEY}',
                f"key: {MACOS_PROFILE_KEY}\n          shared-key: other",
                f"key: {MACOS_PROFILE_KEY}\n          'shared-key': other",
                f'key: {MACOS_PROFILE_KEY}\n          "shared-key": other',
            ):
                with self.subTest(side=side, replacement=replacement):
                    source = self.producer if side == "producer" else self.consumer
                    bad = source.replace(f"key: {MACOS_PROFILE_KEY}", replacement, 1)
                    self.assertNotEqual(bad, source)
                    seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                    with self.assertRaises(ValueError):
                        validate(seed, pr)

    def test_commented_typst_requirement_is_not_a_requirement(self) -> None:
        for side in ("producer", "consumer"):
            with self.subTest(side=side):
                source = self.producer if side == "producer" else self.consumer
                # Producer also has the Linux job; mutate the profiled step only.
                command = f"cargo test --locked --workspace --all-targets --all-features {MACOS_PROFILE_ARGS}"
                original = f'run: {command}\n        env:\n          ARKST_REQUIRE_TYPST: "1"'
                bad = source.replace(original, f'run: {command}\n        env:\n          # ARKST_REQUIRE_TYPST: "1"\n          UNUSED: "1"', 1)
                self.assertNotEqual(bad, source)
                seed, pr = (bad, self.consumer) if side == "producer" else (self.producer, bad)
                with self.assertRaises(ValueError):
                    validate(seed, pr)

    def test_direct_profile_use_outside_native_steps_rejected(self) -> None:
        bad = self.consumer + "\n  decoy:\n    steps:\n      - run: cargo check --config .cargo/ci-macos-test.toml\n"
        with self.assertRaises(ValueError):
            validate(self.producer, bad)

    def test_literal_hash_and_unapproved_cache_inputs_rejected(self) -> None:
        for source, other, producer_side in (
            (self.producer, self.consumer, True),
            (self.consumer, self.producer, False),
        ):
            for replacement in (
                f"key: {MACOS_PROFILE_KEY}#v2",
                f"key: {MACOS_PROFILE_KEY}\n          prefix-key: other",
                f"key: {MACOS_PROFILE_KEY}\n          cache-targets: false",
            ):
                with self.subTest(producer=producer_side, replacement=replacement):
                    bad = source.replace(f"key: {MACOS_PROFILE_KEY}", replacement, 1)
                    self.assertNotEqual(bad, source)
                    with self.assertRaises(ValueError):
                        validate(bad, other) if producer_side else validate(other, bad)

    def test_bare_step_marker_cannot_supply_typst_env(self) -> None:
        command = f"cargo test --locked --workspace --all-targets --all-features {MACOS_PROFILE_ARGS}"
        original = f'run: {command}\n        env:\n          ARKST_REQUIRE_TYPST: "1"'
        for marker in ("      -", "      - # next action"):
            with self.subTest(marker=marker):
                replacement = f'run: {command}\n{marker}\n        uses: owner/action@sha\n        env:\n          ARKST_REQUIRE_TYPST: "1"'
                bad = self.consumer.replace(original, replacement, 1)
                self.assertNotEqual(bad, self.consumer)
                with self.assertRaises(ValueError):
                    validate(self.producer, bad)

    def test_commented_sibling_is_excluded(self) -> None:
        fixture = "jobs:\n  test:\n    steps:\n      - name: Native\n  sibling: # unrelated\n    steps:\n      - name: Decoy\n"
        self.assertEqual(job_body(fixture, "test"), "    steps:\n      - name: Native")

    def test_profile_comments_and_diagnostic_references_allowed(self) -> None:
        original = "      - name: Test default CLI feature boundary\n"
        annotated = self.consumer.replace(original, f"      # {MACOS_PROFILE_ARGS}\n{original}", 1)
        annotated += "\n  diagnostic:\n    steps:\n      - run: cat .cargo/ci-macos-test.toml\n"
        annotated += r'      - run: "cargo check --config \"other.toml\""' + "\n"
        annotated += '      - run:\n          "cargo check --config other.toml"\n'
        validate(self.producer, annotated)

    def test_normalized_extra_profile_selection_rejected(self) -> None:
        for flag in ("--config .cargo/./ci-macos-test.toml", '--config="./.cargo/ci-macos-test.toml"'):
            with self.subTest(flag=flag):
                bad = self.consumer + f"\n  decoy:\n    steps:\n      - run: cargo check {flag}\n"
                with self.assertRaises(ValueError):
                    validate(self.producer, bad)

    def test_dependency_only_seed_scope(self) -> None:
        validate_seed_paths(self.producer)

    def test_manual_recovery_required(self) -> None:
        bad = self.producer.replace("  workflow_dispatch:\n", "", 1)
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_unbounded_seed_scope_rejected(self) -> None:
        bad = self.producer.replace("      - 'Cargo.toml'", "      - '**'", 1)
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_missing_lockfile_trigger_rejected(self) -> None:
        bad = self.producer.replace("      - 'Cargo.lock'\n", "", 1)
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_producer_without_main_identity_rejected(self) -> None:
        bad = self.producer.replace("    branches: [main]", "    branches: [feature]", 1)
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_single_platform_rejected(self) -> None:
        bad = self.producer.replace(
            "os: [macos-latest, windows-latest]", "os: [macos-latest]", 1
        )
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_main_warm_cache_cannot_repeat_full_tests(self) -> None:
        bad = self.producer.replace(
            "if: " + "$" + "{{ steps.platform-rust-cache.outputs.cache-hit != 'true' }}",
            "if: " + "$" + "{{ steps.platform-rust-cache.outputs.cache-hit == 'true' }}",
            1,
        )
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)

    def test_pr_cache_writes_rejected(self) -> None:
        bad = self.consumer.replace("save-if: false", "save-if: true", 1)
        with self.assertRaises(ValueError):
            validate(self.producer, bad)

    def test_broad_action_license_exception_rejected(self) -> None:
        bad = self.consumer.replace(
            "pkg:githubactions/Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0",
            "pkg:githubactions/Swatinem/rust-cache",
            1,
        )
        with self.assertRaises(ValueError):
            validate(self.producer, bad)

    def test_wrong_producer_cache_action_rejected(self) -> None:
        bad = self.producer.replace(
            RUST_CACHE, "Swatinem/rust-cache@unreviewed", 1
        )
        with self.assertRaises(ValueError):
            validate(bad, self.consumer)


if __name__ == "__main__":
    unittest.main()
