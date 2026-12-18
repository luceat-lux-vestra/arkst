# Arkst — Agent bootstrap

Read the repository-local authorities before work:

- [Portable AI-assisted execution governance](docs/engineering/agent-execution-policy.md): EG-AI-001 (v2) — 3-layer governance (Layer 1 + Layer 3; no local Layer 2 contract adopted), authorization, bounded work units, review isolation, replacement-first design, native CI observation, and anti-hardcoding; paired with [recovery](docs/engineering/agent-recovery.md)
- [Accepted and superseding ADRs](docs/adr/README.md), [architecture](docs/ARCHITECTURE.md), relevant product/compatibility specifications, [engineering standard](docs/ENGINEERING.md), and [roadmap](docs/ROADMAP.md)
- [Merge-gate policy](docs/engineering/MERGE_GATE_POLICY.md), [gate inventory](.github/gate-policy.toml), [dependency lifecycle](.github/dependency-update-policy.json), [distribution](docs/engineering/DISTRIBUTION_POLICY.md), [code scanning](docs/engineering/CODE_SCANNING.md) as applicable

Arkst is an independent Apache-2.0 Quarkdown-compatible compiler/toolchain.
Accepted architecture and documented, independently evidenced compatibility
contracts own product semantics. Clean-room independence, compiler/host
security boundaries, provenance, resource limits, and explicit architecture
review remain required. Existing implementation is evidence, not target
architecture. No phantom master execution brief exists.

EG-AI-001 owns generic execution; recovery owns durable execution state.
Engineering and domain contracts own specific proof obligations. Reconcile
conflicts before dependent mutation. Confirm checkout/branch/base and task
attachment; do not use sibling/external worktrees without explicit approval.
No central runtime dependency or authorization inferred from a checkpoint.
