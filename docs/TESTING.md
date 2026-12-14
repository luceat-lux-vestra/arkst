# Testing — Arkst

## Test Pyramid

```
        ╱╲
       ╱  ╲          End-to-end (CLI → PDF)
      ╱    ╲
     ╱──────╲        Integration (crate combinations)
    ╱        ╲
   ╱──────────╲      Golden + Snapshot (Typst output, diagnostics)
  ╱            ╲
 ╱──────────────╲    Unit (parser, span, value, lowering, escaping)
```

## Unit Tests

Target areas:

- Span conversion (byte ↔ line/column, both directions)
- Parser nodes (each AST construct)
- Escape functions (Typst text, code, string)
- Value operations (comparison, concatenation, type coercion)
- Evaluator (variable lookup, function call, conditional, iteration)
- Resource limits
- Lowering functions (each IR node → Typst)
- Diagnostic mapping (generated span → original span)
- Config merge (CLI args + config file + defaults)

## Snapshot Tests

Snapshot targets:

- AST output (`arkst inspect --emit ast`)
- Semantic tree (`arkst inspect --emit semantic`)
- IR output (`arkst inspect --emit ir`)
- Generated Typst (`arkst inspect --emit typst`)
- Diagnostics (error snapshots)
- CLI help text

**Snapshot update rules:**
- Change reason must be explained in the PR
- No batch updates without per-change review
- Normalize paths, timestamps, and versions before comparison
- Keep snapshots reviewable (not thousands of lines per change)

## Golden Tests

Golden test structure:

```
fixtures/lowering/
├── basic-paragraph/
│   ├── input.qd
│   ├── expected.typ
│   └── expected.diagnostics.json
├── function-call/
│   ├── input.qd
│   ├── expected.typ
│   └── expected.diagnostics.json
└── ...
```

Golden tests verify:
- Generated Typst output matches expected
- Typst compilation succeeds (exit code 0)
- Diagnostic JSON output matches expected
- Page count text extraction (when stable)

## End-to-End Tests

CLI integration tests:

- `arkst build input.qd` → output PDF exists
- `arkst check input.qd` → exit code reflects validity
- `arkst inspect input.qd --emit typst` → Typst output
- Invalid input → appropriate exit code + diagnostic
- Missing Typst backend → clear error
- Config discovery from parent dirs
- Project root detection
- Include resolution
- Cross-platform path handling
- Output overwrite protection

## macOS CI Test Profile

The macOS native test job and its protected-main cache producer use
`.cargo/ci-macos-test.toml` for both Cargo test commands. It removes debug
information only from non-workspace dependencies in the test profile; Arkst
workspace test debug information and debug assertions stay enabled. Dependency
internal source-line diagnostics may be reduced. Linux, Windows, release builds,
and ordinary local Cargo commands keep their existing profiles. The explicit
profile-content cache key separates both exact and fallback macOS caches from the
previous configuration; the first run after migration may be cold. The existing
main-only producer remains the only reusable platform-cache writer.

The [profile-only paired experiment](https://github.com/luceat-lux-vestra/arkst/actions/runs/49257912349)
measured 1.996 GB less logical target data, a 46.15% smaller compressed archive,
and mean cache-restore through workspace completion of 243 s to 196 s.
The separate [combined experiment](https://github.com/luceat-lux-vestra/arkst/actions/runs/49262860365)
changed both the test harness (#858) and dependency debug profile: logical target
10.307 GB to 7.627 GB and mean restore-through-workspace 245.50 s to 197.75 s.
The combined gains cannot be attributed to the profile alone. Both are warm-cache
experimental results, not whole Merge Gate timing or guaranteed production gains.

## Typst Integration Tests

Backend tests that invoke a **real** `typst` executable live in
`crates/arkst-typst-subprocess/tests/backend_integration.rs`, separate from
the subprocess unit tests in `crates/arkst-typst-subprocess/src/lib.rs`
(which use fake executable fixtures and never
require a Typst install, so the ordinary Rust suite is environment-independent).

The integration tests locate an executable via (in order) `ARKST_TYPST_PATH`,
`typst` on `PATH`, or the Homebrew default `/opt/homebrew/bin/typst`. When none
is found they **skip with a notice**; set `ARKST_REQUIRE_TYPST=1` to turn a
missing executable into a hard failure. CI installs a pinned Typst version
explicitly (see `.github/workflows/ci.yml`) and runs the suite with
`ARKST_REQUIRE_TYPST=1` on the Ubuntu/macOS/Windows matrix, so the variants
that produce and validate a real `%PDF-` PDF always run in CI without relying
on the runner image.

The native in-process adapter is covered by
`crates/arkst-typst-inprocess/tests/consolidated/backend_integration.rs`. Its focused
suite validates generated Arkst Typst, multi-page PDFs, VirtualProject
images and fonts, repeated loads, missing/traversal failures, in-process
package-capability denial (including a runtime-generated request), invalid
entry paths, deterministic diagnostics, and source-map handoff. CLI selection
tests cover the subprocess default, explicit values, invalid values, and an
explicit in-process PDF build. The cross-platform parity corpus and its CI
coverage were completed under issue #201 and remain regression evidence.

The five Typst-heavy in-process integration suites share the `consolidated`
test target to reduce duplicate linked artifacts. The original cases remain
separate modules; Cargo still automatically discovers new standalone test
targets. A failure is reported with the module-qualified test name.
The [paired footprint experiment](https://github.com/luceat-lux-vestra/arkst/actions/runs/49246156652)
measured 778 MB less linked test output, with a mean 16.25 s increase in the
combined CLI and workspace test sequence (not Merge Gate time). This is an
[accepted footprint trade-off](https://github.com/luceat-lux-vestra/arkst/issues/857#issuecomment-7694381742),
not a CI speedup. The fixture-level semantic oracle completed under #201 can still be run alone:

~~~
ARKST_REQUIRE_TYPST=1 \
  cargo test --locked -p arkst-typst-inprocess \
  --test consolidated --all-features -- backend_parity:: \
  --skip slides_backend_parity:: --nocapture
~~~

The oracle requires Typst 0.15.1, runs the generated Arkst source through
both native adapters, compares success/document behavior and normalized
failure semantics, and checks logical diagnostics, source-map availability,
resource/font policy, project-boundary behavior, and host-path leakage. Static
package preflight cases are an intentional architectural divergence: the
subprocess case records best-effort validation while the in-process case
records hard denial at the Arkst-owned World boundary; this is not a
package/network isolation parity assertion. Runtime-generated package access
is tested only against InProcessBackend and is never executed by the
subprocess parity oracle. The oracle does not compare PDF bytes. The CI native
OS matrix runs it through the general workspace test with the Typst requirement
enabled so a missing executable cannot produce a false green result. See
[docs/research/typst-parity-201.md](research/typst-parity-201.md) for the
fixture matrix and intentional divergences.

## Property Tests

Invariants:

- Parser does not panic on arbitrary UTF-8 input
- Source spans never exceed source bounds
- Lowering output is deterministic
- Source map ranges are non-overlapping and sorted
- Config serialization round-trips

## Compatibility Tests

Each compatibility fixture records:

```yaml
specification_source: public-docs
reference_version: 2.5.0
feature: dot-prefixed-call
expected_level: output-equivalent
notes: basic case, single positional argument
```

The latest stable upstream release is the tracked adaptation target; the
reference/verified version is the last baseline supported by reviewed evidence.
Those values must remain distinguishable. A public feature documented upstream
but not yet implemented is compatibility debt, not evidence of support and not
a permanent exclusion.

Compatibility levels are executable policies enforced by
`arkst_test_support::ConformanceCase::verify()` for every corpus case:

- `Unsupported` — compares `expected/diagnostics.json` by diagnostic code,
  severity, primary span, and secondary spans, and requires a deliberate
  non-parser error.
- `Parsed` — requires only parser acceptance (no `E2xxx` diagnostic); evaluator
  and lowering diagnostics remain allowed.
- `Semantically supported` — requires no diagnostics and exact
  `expected/ir.json` equality with the compiled `IrDocument`.
- `Output-equivalent` — adds exact pure Typst lowering equality against
  `expected/typst.typ`; it does not invoke a Typst subprocess.
- `Known divergence` — requires a non-empty `known_divergence` explanation and
  an explicit expected IR assertion for Arkst's deliberate behavior.

Fixture loading fails closed for unknown levels, directory/metadata ID mismatch,
duplicate metadata IDs, and missing level-specific artifacts. The generic
`quarkdown_conformance_corpus_obeys_declared_levels` test runs the complete corpus
through the existing workspace test gate. Semantic goldens preserve IR node
structure and source spans; no automatic golden-update mode is provided.

## CI Checks

The live ruleset requires only `Merge Gate`. The rows below are authoritative
internal components of that aggregate.

| Component | What it runs | Merge authority |
|-------|-------------|------|
| fmt | `cargo fmt --all --check` plus deterministic policy/hardening verifiers | Merge Gate component |
| clippy | `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, then `cargo +stable check --workspace --all-targets --all-features --locked` (floating Stable; no numeric MSRV) | Merge Gate component |
| test (macos-latest) | `cargo test --locked --workspace --all-targets --all-features`, plus the CLI feature-boundary and Typst backend parity checks | Merge Gate component |
| test (ubuntu-24.04-arm) | The same workspace, CLI, and parity checks, plus the CLI dependency-tree and public-example smoke checks | Merge Gate component |
| test (windows-latest) | `cargo test --locked --workspace --all-targets --all-features`, plus the CLI feature-boundary and Typst backend parity checks | Merge Gate component |
| docs | `cargo doc --locked --workspace --all-features --no-deps` | Merge Gate component |
| license | `cargo deny check --all-features` through the repository's cargo-deny action | Merge Gate component |
| compatibility | Markdown/Quarkdown differential campaign for relevant changes, explicit successful no-op otherwise | Merge Gate component |
| wasm | `cargo check --locked -p arkst-core -p arkst-typst --target wasm32-unknown-unknown --all-features` | Merge Gate component |
| dependency-review | Diff-scoped GitHub dependency admission for newly introduced vulnerable dependencies and Actions references | Merge Gate component |
| Merge Gate | Fail-closed `needs` aggregation; every component result must be exactly `success` | Sole live required context |

Clippy and the floating Stable compiler check run as separate required steps of
one `clippy` component, sharing a Cargo target and the existing Clippy cache.
The [paired reuse experiment](https://github.com/luceat-lux-vestra/arkst/actions/runs/49282625462)
measured the check after Clippy at 9.29 s versus 47.59 s in a clean target, with
identical 612 compiler units in both paths. This is not a measured Merge Gate
speedup; both commands and their existing scope conditions remain required.

The WASM build check ensures core + lowering crates remain compatible with
browser deployment targets. It only checks that compilation passes — no WASM
test runner is required. If the check is slow, it may use `--target-dir`
caching.

For a trusted-base-proven documentation-only pull request, the authoritative
`fmt`, `clippy`, native test matrix, `docs`, `license`, `wasm`,
and `dependency-review` components still materialize but skip their heavy
product/toolchain work. `Merge Gate` still waits for and aggregates them. The documentation spelling workflow remains applicable,
and `compatibility` independently decides whether compatibility evidence is
required. Any uncertainty in documentation-only classification falls back to
the full paths above.
