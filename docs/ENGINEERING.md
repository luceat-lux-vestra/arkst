# Engineering Standard — Arkst

This document defines the engineering quality contract for Arkst. It is a
project standard for compiler and toolchain implementation, review, testing,
and maintenance. It is not a formatting guide.

Arkst implementations are reviewed against the standard expected of a
mature production compiler/toolchain, even while the project is pre-alpha.
The current implementation may be incomplete or in migration; incompleteness
must be represented honestly rather than hidden by a narrow passing test.

## Authority and implementation state

The authority order for engineering work is:

1. the latest explicit maintainer or task constraint;
2. accepted and superseding ADRs;
3. `docs/ARCHITECTURE.md`;
4. product and domain compatibility specifications;
5. this document;
6. `docs/ROADMAP.md` for sequencing and context; and
7. current code and tests as evidence of implementation and migration state.

Current physical code does not override accepted target architecture. A
temporary physical location, migration artifact, or compatibility alias is
not evidence of target ownership.

## ADR history discipline

Accepted ADRs are historical decision records. Later decisions supersede or
amend them through explicit metadata, addenda, or new ADRs; they do not
silently rewrite the original decision, considered options, consequences, or
rationale.

## Rust and library implementation discipline

The following forward-looking rules apply to Rust implementation work:

- `unsafe` is prohibited by default. Introducing it requires an accepted
  architecture or security decision, or equivalent maintainer approval, and a
  narrowly localized boundary with documented safety invariants, justification
  for why safe Rust is insufficient, and appropriate tests and review.
- Production/library code must not use `unwrap` or `expect` for
  user-controlled input, malformed documents, recoverable operational failures,
  or normal compiler/backend failure paths. They are permitted in tests,
  bootstrap/test infrastructure, or where an invariant is statically or
  trivially guaranteed and the reason is obvious or documented.
- Hidden global mutable state is prohibited. Compiler behavior remains
  explicit and deterministic; state is passed through explicit ownership and
  context unless an accepted architecture decision says otherwise.
- Platform-independent compiler and project abstractions must not leak native
  `PathBuf` or filesystem assumptions across their accepted boundaries. Native
  paths belong in CLI, host, and native-adapter layers where appropriate.
- Libraries do not call `process::exit`. Use structured errors and
  user-facing diagnostics as separate concepts, with no silent fallback and no
  user-facing panic.

## Correctness over velocity

Correctness comes before shortcut implementation. Work must account for valid,
malformed, adversarial, boundary, and resource-amplifying input. In particular:

- preserve documented invariants explicitly;
- return a structured error or diagnostic instead of silently degrading
  semantics;
- produce deterministic results for identical normalized inputs and options;
- never expose a user-visible panic;
- do not game acceptance criteria by weakening coverage or special-casing a
  visible fixture; and
- treat an unsupported behavior as a deliberate state, not as successful
  compilation.

When fixing a bug, identify the violated invariant, repair the owning
abstraction or state transition, and add regression coverage. A local patch is
acceptable only when it is the correct owner of the behavior.

## Architecture over convenience

Accepted architecture is a constraint on implementation choices. In
particular, implementation work must preserve:

- one authoritative Markdown `BlockParser` owned by the Markdown frontend;
- Markdown frontend → Quarkdown grammar dependency direction;
- Quarkdown grammar-only responsibility for the Quarkdown grammar crate;
- the accepted `arkst-source`, `arkst-project`, `arkst-engine`,
  `arkst-diagnostics`, `arkst-compat`, and `arkst-ir` ownership;
- one backend-neutral `IrDocument`, without an unapproved HIR/MIR split;
- separate Typst lowering and concrete compiler execution;
- no core → Typst dependency;
- no `RawTypst`, `BackendRaw`, or generic backend-code escape hatch in the
  backend-neutral IR;
- separation of raw-HTML input interoperability from HTML output: the current
  bounded raw-HTML normalization lives in `arkst-engine`, while ADR-0015
  reserves the not-yet-physical `arkst-html` target boundary (#469);
- Pandoc as an optional development/compatibility oracle only; and
- host-owned filesystem, network, and process boundaries.

Forbidden convenience changes include adding a `arkst-project` dependency
to `arkst-typst`, filesystem access inside platform-independent compiler
crates, Markdown implementing Quarkdown semantic evaluation, Typst-specific
types leaking into the IR, Quarkdown grammar depending on the Markdown AST,
and introducing a generic plugin framework without an accepted ADR.

Temporary architecture violations are not permitted unless explicitly
approved with a documented removal condition. If current physical placement
conflicts with the target, implement the smallest migration step that respects
the target; do not make the target conform to the accident.

## Invariant-driven design

Important invariants should be visible in types, ownership, control flow, and
tests. Prefer domain representations that make invalid states difficult to
construct when the added complexity is justified. Relevant invariants include:

- one owner for each parser, evaluator, lowering, and lifecycle state
  transition;
- explicit lifecycle and compatibility state rather than scattered booleans;
- backend-neutral semantic representations;
- deterministic normalization and stable ordering;
- exact source identity preservation;
- typed diagnostic categories and stable diagnostic ownership; and
- explicit distinction between the tracked upstream target and the verified
  compatibility baseline.

Type-level cleverness is not required for its own sake. The design should make
the important invariant easier to see, test, and maintain.

## No speculative abstraction

High quality does not mean maximal abstraction. Prefer the simplest design that
fully satisfies accepted architecture and documented foreseeable requirements.
Do not add frameworks, generic extension systems, abstraction layers,
configuration mechanisms, or traits solely for hypothetical future use.

Avoid unnecessary generic plugin systems, premature HIR/MIR proliferation,
backend abstractions with no concrete consumer, generic escape hatches, and
traits introduced only to make code look extensible. Every abstraction should
have a concrete ownership or variability reason that can be explained in the
review.

## No patch-shaped implementation

Do not accumulate chains of special-case conditionals for individual
regressions. Do not duplicate parser state across recognizers, represent
compiler states as strings when domain types are appropriate, or place
compatibility hacks in unrelated layers. Do not swallow an unsupported
construct as ordinary text merely to avoid an error. Do not claim completion
while knowingly deferring correctness in an untracked TODO. Do not copy and
paste lowering logic or update snapshots without semantic review.

A regression fixture is evidence of an invariant or contract problem. It is not
an instruction to hard-code that fixture.

## Compatibility is correctness

Quarkdown compatibility is part of Arkst's correctness contract, not a
best-effort optional feature. The product target is complete compatibility with
the publicly documented Quarkdown document language and document-observable
semantics for the tracked stable upstream release. This is independent
clean-room work; it is not implementation identity.

For the tracked target:

- a missing public-language feature is explicit compatibility debt;
- unsupported behavior must not silently masquerade as different Arkst
  semantics;
- deliberate divergences require visible documentation and rationale; and
- a current compatibility claim requires conformance evidence.

Full-target ambition must never be used to make false claims about the current
partial implementation. The compatibility matrix records verified claims; it
does not define a permanent selected subset.

## Source provenance is correctness

Source provenance is a correctness property. Future work must not casually:

- discard the original `SourceId`;
- reduce span precision without a documented reason;
- fabricate precise original spans from transformed or generated data;
- map generated offsets to source locations without reliable evidence; or
- lose source identity during parsing, normalization, evaluation, expansion,
  or lowering.

Where exact provenance is impossible, represent that uncertainty honestly with
fragment-level or optional provenance. Do not invent precision. This applies
especially to parser/container refactors, HTML normalization, evaluation and
expansion, generated Typst source maps, and backend diagnostics.

## Public API discipline

Public APIs should be the smallest useful stable surface. Keep implementation
details private, export stable domain concepts rather than migration artifacts,
and never make a type public solely because a test needs access. Public types
must follow accepted ownership boundaries and have documentation.

Do not prematurely freeze Rust types that ADR-0015 intentionally leaves
conceptual or deferred. A public API change needs an explicit compatibility,
ownership, and migration assessment.

## Error and diagnostic discipline

Typed Rust operational errors and user-facing diagnostics are separate
concepts. Preserve the diagnostic ownership and E1xxx–E9xxx ranges defined by
the accepted ADRs.

Require:

- structured diagnostics with stable categories and codes;
- producer-owned diagnostic semantics;
- typed domain errors rather than a generic string-error funnel;
- no panic-based user errors and no silent fallback;
- original-source spans when reliably available; and
- optional spans when no reliable original location exists.

Never fabricate a source location just to populate a field. Libraries do not
call `process::exit`; the native CLI/host owns process-level reporting and exit
behavior.

## Testing quality standard

Tests verify behavior and invariants, not private implementation structure. Use
the combinations appropriate to the change:

| Area | Required evidence |
|------|-------------------|
| Parser/frontend | focused units, malformed and boundary input, regressions, source-span assertions, and property/fuzz tests when parser risk warrants them |
| Quarkdown compatibility | independently authored fixtures, public-specification provenance, compatibility-level evidence, permitted black-box evidence where needed, and tracked-target/verified-baseline metadata |
| Engine/IR | semantic invariants, evaluation order, scope rules, determinism, normalization properties, and idempotency where promised |
| Typst lowering | deterministic golden output, source-map behavior, generated-source compilation through a verified compiler where appropriate, and the Typst compatibility corpus |
| Architecture migration | before/after regression evidence; observable behavior remains unchanged unless the task explicitly changes semantics |

Do not delete or weaken a test because a migration makes it inconvenient.
Malformed input, adversarial input, source provenance, and deterministic output
are first-class test concerns. Snapshot changes require semantic review and an
explanation in the change.

## Performance and resource discipline

Avoid obvious asymptotic regressions and gratuitous copying or allocation on
compiler hot paths. Enforce bounded processing and resource limits where an
untrusted document can amplify work. Measure non-obvious performance-driven
complexity, and include benchmark evidence when claiming a meaningful
optimization.

Do not sacrifice maintainability to remove an allocation without measurement
or an architectural constraint. Do not introduce unnecessary lifetime or
generic complexity merely because the project is written in Rust.

## Dependency discipline

Evaluate every new dependency for architectural ownership, maintenance
quality, license compatibility, security, platform and WASM implications,
transitive dependency cost, deterministic behavior, and whether a simpler
project-local solution is preferable. Dependencies are not categorically
forbidden, but they must solve a concrete problem and belong to the layer that
owns it. Do not add one merely to avoid understanding a small domain problem.

## Security and robustness

Preserve the accepted host/security boundaries. Compiler documents must not
gain arbitrary shell execution, process execution, filesystem access, network
access, or executable selection. Security capabilities belong to accepted
host/project architecture.

Untrusted or malformed documents must not reasonably cause uncontrolled
recursion, uncontrolled expansion, pathological unbounded evaluation,
panic-based failure, or path escape through compiler-core abstractions. Do not
weaken explicit resource-limit or virtual-path architecture for convenience.

## Architecture-review boundary for agents

Implementation agents may analyze current code, choose local details inside
accepted architecture, refactor locally when required by the assigned task,
add tests, and improve naming/internal structure within scope.

Agents must not independently decide:

- new crate ownership or dependency direction;
- a new semantic layer or IR tier;
- compatibility-policy exceptions or permanent upstream divergences;
- security-model changes;
- generic plugin/extension mechanisms or backend escape hatches;
- breaking public API strategy; or
- architecture-wide migration sequencing.

When one of these decisions becomes necessary, stop architectural invention,
document the blocking question and its evidence, and request architecture
review. Human review and merge remain the authority boundary for automated
adaptation work.

## Review evidence

Every implementation change should make it possible to answer:

- Which accepted contract or invariant does this change implement or preserve?
- What malformed, boundary, regression, provenance, and security cases were
  considered?
- Which compatibility evidence supports any changed claim?
- Which checks were run, and what was intentionally not run?
- Does the change alter public API, dependencies, security boundaries, or
  architecture ownership?

The answer belongs in the PR description or linked design record. A passing
narrow test is necessary evidence when relevant, but never the complete quality
argument.

## Arkst-specific agent operating boundaries

[Agent instructions](../AGENTS.md) identify the shared execution and recovery reference for owner-governed work. The following scoped requirements
summarize domain obligations; accepted ADRs and architecture remain the
authority for ownership. Do not infer new architecture from a summary.
Confirm checkout and task attachment using `git status --short --branch`
and `git log -1 --oneline --decorate` where a local checkout exists.
Do not use sibling/external worktrees without explicit approval.

### Candidate and current-composition evidence

Retain Arkst's exact current-composition proof through [Merge Gate](engineering/MERGE_GATE_POLICY.md) and its component inventory, independently from native loose/strict branch policy. Verify current candidate, native producer and required evidence, applicable compiler/compatibility/security and final-review obligations; changed HEAD invalidates prior HEAD-specific proof, and affected review-relevant content cannot rely on the old final result.

For an unchanged HEAD after base advancement, record PR number, old/new base, exact HEAD, required-check SHA/event/producer provenance and outcome, mergeability, inspected PR/base deltas, material semantic interactions, target rules, revalidation and `REUSE`, `REVALIDATE` or `BLOCKED_UNKNOWN` decision. Reuse only evidence applicable to the actual unchanged input and independently establish current composition as required; an old synthetic merge run is not current composition evidence. Consider compatibility/oracle assumptions, source/test/configuration, dependency/toolchain, generated/classifier inputs, ADR/security and other affected contracts. Distinct paths or a green badge do not establish independence; missing required or unknown material evidence blocks merge. No automatic rebase or reuse, or weakening native/project gates. Retain distinct clean-room, compiler, platform, semantic, security and distribution verification.

### Architecture guardrails

ADR-0014, ADR-0015, and `docs/ARCHITECTURE.md` define target ownership even
when crates have not yet been physically extracted. Do not infer target design
from current file placement.

- One authoritative `BlockParser` belongs to the Markdown frontend.
- `arkst-markdown -> arkst-quarkdown`; the Quarkdown crate owns grammar
  only and does not depend on Markdown AST/parser types.
- `arkst-project` owns the in-memory project model; host code owns native
  filesystem/configuration/process composition.
- `arkst-engine` owns semantic analysis/evaluation/normalization.
- `arkst-compat` owns compatibility policy; current core compatibility
  modules are migration state, not a new ownership decision.
- `arkst-ir` owns one backend-neutral `IrDocument`; do not introduce HIR,
  MIR, Typst-oriented IR, or backend-specific raw escape variants.
- `arkst-typst` owns pure IR→Typst lowering and the platform-neutral
  backend contract; concrete execution belongs to the selected host adapter.
- No core→Typst dependency, `RawTypst`, `BackendRaw`, or generic backend-code
  escape hatch.
- ADR-0015 reserves `arkst-html` as the target HTML input-interoperability
  boundary, but that crate is not physically present yet. Today
  `arkst-markdown` preserves parser-owned raw HTML and `arkst-engine`
  performs the bounded semantic normalization/E8001 handling. #469 owns the
  physical extraction; #320 separately owns HTML output architecture. Pandoc
  remains an optional development/compatibility oracle only.
- Platform-neutral compiler crates remain filesystem-, process-, and
  network-free and WASM-capable. Security capabilities require accepted host
  architecture.
- Rushdown is Arkst's Markdown parsing substrate. Do not implement
  CommonMark/GFM parsing from scratch unless a later accepted architecture
  decision explicitly requires it.
- Do not add Markdown or Quarkdown parser implementations back to
  `arkst-core`.
- Quarkdown extensions belong in `arkst-markdown` and
  `arkst-quarkdown`, never in a Rushdown fork. Rushdown types must not
  escape `arkst-markdown`.
- Any Rushdown version change requires parser, provenance, WASM, CommonMark/
  GFM, and safety validation; exact revisions are reviewed rather than
  automatically upgraded.

Do not start crate extraction, BlockParser refactoring, IR migration, Typst
crate splitting, new Quarkdown semantics, or mature upstream automation in a
documentation/governance task.

### Compatibility operating rules

ADR-0016 is the authority for compatibility policy:

- the **tracked upstream target** is the latest stable Quarkdown release and
  automatically becomes adaptation work;
- the **verified compatibility baseline** is the last release supported by
  reviewed public evidence, independent fixtures, passing tests, and
  documented divergences;
- current matrix claims must be evidence-backed and may be partial;
- missing public language behavior is compatibility debt, not a permanent
  selected-subset product goal; and
- stable upstream changes may use public documentation, release notes,
  reference/API docs, independent fixtures, and permitted black-box evidence,
  never copied/translated upstream source or tests.

The existing Quarkdown release observer is an early foundation: release
detection → drift issue. Its target evolution is evidence/delta → impact
analysis → independent conformance → adaptation PR → verification → baseline
promotion. Agents must stop for architecture review when adaptation requires
new ownership, dependency direction, abstractions, semantics/IR, security
capabilities, intentional divergences, weakened invariants, plugins, or
backend escape hatches. Human review/merge remains authoritative.

Typst is tracked separately as a generated-source/backend contract. Do not
reimplement Typst grammar. See `docs/compatibility/typst/README.md`.

### Domain failure classification before remediation

A failing compiler test, compatibility/oracle observation, evidence gate,
hardening check, or CI signal is an **observation**, not a remediation
instruction. Before a non-trivial remediation, classify the observed failure
as exactly one of:

- `implementation defect` — Arkst compiler/tooling implementation violates an
  accepted architecture, language, or observable compatibility contract;
- `test defect` — an Arkst test, independent fixture, harness, oracle, golden,
  snapshot, or assertion is wrong for the intended contract;
- `evidence defect` — upstream observation, compatibility provenance,
  attribution, capture, freshness, parsing, or proof construction is wrong or
  insufficient;
- `workflow-policy drift` — CI, compatibility workflow, repository
  hardening/review policy, live settings, or their assumptions have diverged;
- `environment failure` — compiler/toolchain, runner, platform, backend
  executable, service/network, or other execution environment caused the
  failure;
- `UNKNOWN` — available evidence does not justify any of the five classes.

Material `UNKNOWN`, `UNVERIFIED`, and `INSUFFICIENT EVIDENCE` block dependent decisions. Report the actual evidence status, not a fabricated test failure.
Classification is itself a proof obligation. Preserve at least:

```text
Observed:
Classification:
Basis:
Root cause:
Remediation:
Proof:
```

The `Basis` must justify the selected owner and identify plausible
alternatives that were rejected or remain unresolved. An upstream Quarkdown
behavior observation is not automatically an Arkst defect: first establish
whether the accepted upstream contract changed, the oracle/fixture is wrong,
the evidence is insufficient, Arkst violates the accepted contract, or the
toolchain/environment produced the symptom.

A deterministic/reproducible failure does not become an
`environment failure` merely because a rerun later passes. Never weaken a
valid compatibility test, oracle, evidence/provenance requirement, required
check, or hardening/review policy merely to obtain green.

If remediation changes Arkst implementation, a test/oracle, compatibility
evidence/provenance, workflow/policy, compiler/toolchain premise, or another
premise of an exact-final-HEAD proof, invalidate the affected evidence. Rerun
the relevant targeted validation and configured required CI on the new exact
final HEAD before merge.

### Local validation

During local or agent work, run the narrowest checks that exercise the changed
behavior and affected contract. Expand validation in proportion to risk. Do
not run the complete workspace suite solely as a routine local baseline for an
unrelated narrow change.

Repository development, CI, and release checks use the floating Rust `stable`
channel from `rust-toolchain.toml`. Update local rustup with
`rustup update stable`; CI installs current stable at execution time.
No numeric MSRV is claimed for this unpublished workspace: Cargo's
`rust-version` does not accept the `stable` channel name. The required CI job
`msrv` retains its existing identity but validates current stable compilation,
not compatibility with a historical compiler. Dependency-resolving Cargo
validation uses the checked-in `Cargo.lock` and must run with `--locked`.

The following commands are repository-wide validation examples. Run them when
the change risk requires them or when reproducing the authoritative CI gate;
they are not a mandatory local baseline for every task:

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
cargo test --locked -p arkst-core
cargo run --locked -p arkst-cli -- build examples/hello/main.qd
cargo run --locked -p arkst-cli -- build examples/hello/main.qd --format pdf
cargo run --locked -p arkst-cli -- inspect examples/hello/main.qd --emit typst
```

Run relevant targeted checks proportional to risk and report checks that could
not be run. Do not disable CI or weaken a test to make a change pass.

| Change | Minimum evidence |
|--------|------------------|
| Parser/frontend | unit, snapshot/golden as applicable, malformed and boundary input, provenance/span assertions |
| Semantic/engine | unit, golden, error case, evaluation-order/scope/determinism invariants |
| Typst lowering | deterministic golden output, source-map behavior, real compiler validation where appropriate |
| Diagnostics | source-span and structured diagnostic snapshots |
| CLI/config | integration/help snapshots and invalid/default/migration cases |
| Compatibility | independent fixture, provenance record, compatibility level, target/baseline metadata |
| Architecture migration | observable before/after regression evidence; no behavior change unless explicitly requested |

### Merge and task completion

The canonical [merge-gate policy](engineering/MERGE_GATE_POLICY.md) and
machine inventory own required checks, trusted scope and native rules.
A green gate is necessary, not sufficient for correctness. Current
composition and relevant local evidence remain required. Do not broaden
fast-path scope, disable CI or weaken tests.

#### End-of-task checklist

1. Run relevant targeted tests locally; run the full suite locally only when
   the change risk requires it. Configured required CI remains authoritative.
2. Update affected product, compatibility, architecture, ADR, and changelog
   documentation; do not duplicate the full engineering standard in PR text.
3. Search the repository for stale policy/ownership statements.
4. Review `git diff --check`, the complete diff, and unrelated changes.
5. Keep commits focused; substantial agent-authored commits include:
   `Co-Authored-By: OpenAI Codex <codex@openai.com>`.
6. Report implementation, tests/CI, merge state, and working-tree state
   separately. Do not imply a physical/device check from logs or unit tests.

#### Forbidden actions

- Copying Quarkdown source, upstream tests, or prior port code.
- Deleting/weakening failing tests or batch-updating snapshots without review.
- Disabling CI, hiding fixture provenance, or committing secrets.
- Arbitrary shell/network/process execution in compiler documents or core.
- Large-scale refactors, opportunistic API redesign, or architecture invention
  outside the assigned scope.
- Overwriting unrelated user-authored files.
