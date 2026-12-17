# Repository Instructions (`plugin-mapping-ids`)

## Scope
Official Suyori `MappingPluginService` implementation (`AGPL-3.0-or-later`) for cross-resolving external media IDs and episode-offset rules across `Anime`, `Show`, and `Movie`.

## Architectural Rules
- Thin mediator only: load declarative JSON cross-mapping datasets and serve deterministic lookups via `MappingPluginService`. Core owns canonical UUIDv7 assignment and conflict resolution.
- Strictly preserve `ExternalId.domain` separation (`Anime`, `Show`, `Movie` never cross-contaminate).
- Compute deterministic SHA-256 dataset revisions reported in `GetDatasetRevision`.
- Keep `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, and zero `.unwrap()` / `.expect()` in library and binary code.
- Expose both `pub fn build_router(config: MappingPluginConfig) -> Router` for in-process hosting (`plugin-runner`) and the standalone `suyori-plugin-mapping-ids` binary.
- Remain strictly protocol-generic and public-safe: never reference private repositories, unofficial scrapers, or commercial debrid providers.

## Validation
Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, `cargo-deny check`, and `gitleaks` before committing with `git commit -S`.
