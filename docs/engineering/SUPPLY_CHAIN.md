# Supply-chain check authority

Arkst uses complementary dependency and supply-chain controls. They are intentionally not interchangeable: the production workspace is distribution authority, while disposable research Cargo roots are containment-controlled evidence.

## Production PR-time blocking authority

The `license` job in `.github/workflows/ci.yml` is the authoritative merge-time supply-chain component for the production workspace. It is always materialized inside the `Merge Gate` dependency graph and must not be made path-scoped or advisory. For substantive changes it executes full `cargo deny check --all-features`, covering advisories, licenses, bans, and dependency sources. A trusted-base-proven documentation-only pull request may skip that heavy Cargo work only through the exact reviewed fast-path contract described below.

The same authoritative component also runs `advisories` and `sources` checks for `tools/spikes/typst-in-process/Cargo.toml`. That spike is a narrow exception because its checked-in research instructions keep it directly runnable and a previously committed research lockfile resolved the vulnerable pre-fix `citationberg -> quick-xml` line. The spike carries the same immutable `citationberg` patch as the production workspace until #203 removes that temporary security pin.

This extra scan does not make the spike production or distribution input. Production license and ban policy remains owned only by the production workspace.

## Research Cargo containment

`tools/spikes/` contains disposable research recipes rather than adopted dependencies. `tools/ci/verify_cargo_graph_ownership.py` is the fail-closed containment authority for those manifests. It requires that:

- every checked-in research `Cargo.toml` is explicitly registered;
- every research package sets `publish = false`;
- each research Cargo root is isolated either by its own containment-only `[workspace]` or by explicit root `workspace.exclude` ownership;
- research direct registry dependencies use complete exact semantic versions and Git dependencies use immutable 40-hex revisions;
- no `Cargo.lock` is committed below `tools/spikes/`;
- no production workspace member, path dependency, or path-based Cargo `[patch]`/`[replace]` override points into `tools/spikes/`;
- the runnable Typst spike's `citationberg` patch exactly matches the production patch;
- both production and research checks use the reviewed cargo-deny action identity `EmbarkStudios/cargo-deny-action@3c6349835b2b7b196a839186cb8b78e02f7b5f25`; an arbitrary different 40-hex action revision is not equivalent authority;
- the shared deep production/research cargo-deny component remains unconditional and fail-hard; the authoritative PR-time pair in `ci.yml` may use only the exact trusted docs-only step guard `${{ needs.scope.outputs.docs_only != 'true' }}`, and `continue-on-error` remains forbidden everywhere;
- the PR-time authority stays inside `ci.yml` job `deny` with status name `license`; its only conditional form is the exact fail-closed combination `needs: [scope]` plus job guard `${{ always() }}`, while `security-audit.yml` provides the unconditional read-only deep component reused by both canonical PR routing and the scheduled/manual wrapper; and
- GitHub Actions cannot execute or package the `tools/spikes` root or descendants, except for exactly one literal cargo-deny `manifest-path` reference to the runnable Typst spike in each of `ci.yml` and `security-audit.yml`.

The verifier and its adversarial self-tests run in the authoritative `fmt` component. They explicitly prove the one reviewed PR-time fast-path shape and reject missing/wrong scope prerequisites, arbitrary job or step conditions, conditional scheduled audits, and every `continue-on-error`. Adding an unregistered research manifest, making a spike publishable, committing a research lockfile, weakening a direct pin (including a partial exact pin such as `=0.15`), creating a production path dependency or path override into research, drifting the Typst security patch, changing the reviewed cargo-deny action identity, removing or soft-disabling a cargo-deny authority step or job, moving the Typst audit outside the authoritative `license` component, changing its component status name, adding another cargo-deny authority, duplicating the otherwise allowed research manifest reference, or introducing another workflow reference to the research root or descendants fails closed.

Historical Markdown substrate PoCs deliberately remain research evidence. In particular, the recorded `markdown-it 0.6.1 -> mdurl 0.3.1 -> idna 0.3.0` advisory is not reclassified as safe and is not placed on an advisory allow-list. The manifests preserve complete exact direct-version research recipes while generated lockfiles remain uncommitted, matching the authority recorded in `docs/research/markdown-substrate-final-feasibility.md`.

## Lifecycle ownership (EG-DEP-001)

The root production Cargo workspace and immutable GitHub Actions use native Dependabot. Actionlint is a separate native Go tool module built on the official stable Go channel; zizmor follows the official immutable Action's bundled verified CLI. No additional updater service, write credential, or generic binary/hash scanner is required.

The repository-local lifecycle registry records current GA ARM64 runner ownership as ordinary reviewed migration (`UPDATE_PR`), not a freeze. The ARM cache producer and consumer include the same OS release identity so a new distribution does not inherit an old cache family. The maintained matrix retains macOS and Windows coverage and the required Merge Gate components.

All six independent research Cargo roots have exact path-specific ownership. Four historical Markdown/Rushdown experiments and the dependency-free subprocess comparison are bounded `EVIDENCE` freezes (review by 2027-02-22). Their exact historical manifest blobs and existing evidence reports are verified in the containment gate; changing a comparison subject requires a separately reviewed experiment, not a silent dependency upgrade. A recorded adverse advisory or safety observation remains adverse evidence, not a security exception. Direct version recipes are retained, not a claim of a completely reproducible transitive graph.

The directly runnable in-process Typst recipe remains `UPDATE_PR`: its exact direct `typst` and `typst-layout` pins must match the unique registry-resolved versions in the production `Cargo.lock`. A production Typst update must review the coupled recipe and security patch in the same change; unrelated production dependency updates remain native. Existing advisory/source scans and the citationberg patch parity check remain mandatory. Independent native updates that introduce research lockfiles or alter historical experimental subjects are incompatible with the existing containment contract. The central detector's independent paired-root proof remains a separate obligation; a local check alone is not central verification and must not be replaced by a false freeze. No new updater, credentials or production dependency change.

### Temporary local-reference syntax compatibility

The official GitHub `$/` self-repository syntax is preferred once the maintained actionlint release supports it. actionlint 1.7.12 rejects that syntax ([upstream #711](https://github.com/rhysd/actionlint/issues/711), [#760](https://github.com/rhysd/actionlint/issues/760)); the bundled current zizmor reports the old local reference syntax as `self-repository`. Retain exactly the eight existing local references in CI and the security audit/caller with line-scoped `self-repository` ignores, not a global suppression. Their existing checkout, path ownership, workflow permission and graph validation remain mandatory. Revisit by 2027-02-22 or immediately when a released actionlint supports the official syntax; then migrate all eight together and remove the inline ignores. No other zizmor finding is excluded.

## Diff-scoped dependency review

`.github/workflows/ci.yml` job `dependency_review` produces the `dependency-review` authoritative merge component. Its authority is diff-scoped admission: reject newly introduced vulnerable dependencies and GitHub Actions references represented by GitHub's dependency graph.

For substantive changes, the `license` component remains independently authoritative for the resulting production Rust dependency graph through full `cargo deny check --all-features`. The documentation-only fast path cannot include Cargo/dependency inputs, workflow/policy files, `LICENSE`/`NOTICE`, or `docs/legal/**`; only after trusted-base classification proves that bounded scope may both dependency controls report successful component results without repeating dependency work. Dependency Review does not replace cargo-deny, and cargo-deny does not substitute for GitHub's multi-ecosystem diff admission.

## Post-merge and scheduled detection

`.github/workflows/security-audit.yml` owns the unconditional read-only `audit` component that mirrors merge-time supply-chain detection: it executes full configured cargo-deny checks for the production workspace plus `advisories` and `sources` for the directly runnable Typst research spike. Canonical PR CI invokes this component only for the pre-existing dependency/security path class; uncertainty routes to execution.

`.github/workflows/security.yml` remains the scheduled/manual wrapper. It invokes the same read-only audit component weekly or on manual dispatch, so scheduled evidence and PR deep evidence cannot drift into separate cargo-deny implementations. The scheduled caller remains outside the PR merge graph: the always-present `license` component supplies merge-time authority through `Merge Gate`.

## Scheduled failure ownership

When a scheduled audit fails, `report-failure` owns one tracker issue titled `ci: scheduled supply-chain audit is failing`. The issue carries `type:bug`, `area:ci`, and `priority:normal` and contains an ownership marker so unrelated issues with a similar title are not mutated. A later failure comments on the existing issue; if the owned issue was closed, it is reopened before the new run is recorded. This keeps recurring failures visible without creating one issue per run.

The reporter has `issues: write` only at the `report-failure` job in the scheduled/manual wrapper. The reusable `security-audit.yml` component is read-only and therefore safe to call from the read-only PR DAG; reusable workflow permissions cannot be used to elevate that caller. A manual `workflow_dispatch` with `force_failure: true` passes the flag into the shared audit component after the real cargo-deny checks so the create/reopen path can be validated without altering dependency policy.

## Policy ownership

`deny.toml` remains the production cargo-deny policy source. Its source restrictions and explicit Git dependency allowlist are not broadened by research containment. #203 continues to own removal of the temporary production `citationberg` patch after a safe upstream release; this containment work does not implement #249 release/signing scope.

Changes to Cargo ownership, the merge gate, scheduled audit, dependency review, research direct pins, or workflow references must preserve the distinction between production distribution authority, explicitly audited runnable research, historical research evidence, post-merge detection, and failure ownership.