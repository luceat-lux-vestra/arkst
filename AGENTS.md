# Arkst — Agent bootstrap

## Shared policy reference

The common policy authority is EG-AI-001. For owner-authorized agent work governed by that policy, the approved runtime must resolve and load the verified shared policy revision and applicable shared contracts before consequential work, preserving the selected revision for that work unit. Re-resolve the current authority for a new authorized work unit. If required loading or provenance cannot be verified, stop the governed work rather than infer a policy.

This is a stable policy reference, not a copy of the shared policy. Public contributors prepare contributions under [CONTRIBUTING.md](CONTRIBUTING.md) and the local target rules below; review-only tools assess those target contracts. Neither is the owner-authorized execution runtime or gains authority over its checkpoints, managed branch mutations, final merge or release decisions. No private access is required or granted to contribute or review; governed maintainer actions require the approved shared-policy load.

## Repository-local authorities

- [Accepted and superseding ADRs](docs/adr/README.md), [architecture](docs/ARCHITECTURE.md), relevant product/compatibility specifications, [ADR 0010 compatibility and versioning policy](docs/adr/0010-versioning-and-compatibility-policy.md), [engineering standard](docs/ENGINEERING.md), [roadmap](docs/ROADMAP.md), and [clean-room policy](docs/legal/CLEAN_ROOM_POLICY.md)
- [Merge-gate policy](docs/engineering/MERGE_GATE_POLICY.md), [gate inventory](.github/gate-policy.toml), [dependency lifecycle](.github/dependency-update-policy.json), [distribution](docs/engineering/DISTRIBUTION_POLICY.md), [code scanning](docs/engineering/CODE_SCANNING.md) as applicable

Arkst is an independent Apache-2.0 Quarkdown-compatible compiler/toolchain. Accepted architecture and documented, independently evidenced compatibility contracts own product semantics. Clean-room independence, compiler/host security boundaries, provenance, resource limits, independent semantic/oracle/platform/distribution proof and human architecture review remain required. The [engineering standard](docs/ENGINEERING.md) defines the architecture-review stop triggers. Existing implementation is evidence, not target architecture. No phantom master execution brief exists. Confirm checkout/branch/base and task attachment; do not use sibling/external worktrees without explicit approval. Resolve material conflicts with the authorized owner before action.
