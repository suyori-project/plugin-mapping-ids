# Suyori External ID Mapping Plugin

Official external-ID cross-mapping and episode-offset plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-mapping-ids` implements the Suyori v1 `MappingPluginService` contract across `Anime`, `Show`, and `Movie` domains. It loads declarative JSON mapping datasets—supporting both Fribb-style `anime-lists` JSON arrays and native Suyori entries with `episode_rules`—and reports a deterministic SHA-256 dataset revision via `GetDatasetRevision`.

## Configuration

The standalone binary listens on `SUYORI_LISTEN_ADDR` (default `0.0.0.0:8081`) and requires no outbound network access:

| Variable | Default | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` | Bind address for ConnectRPC/gRPC traffic |
| `SUYORI_MAPPING_DATASET_FILE` | *(unset — empty dataset)* | Local path to a JSON mapping dataset file |
| `SUYORI_MAPPING_MAX_BATCH_SIZE` | `500` | Maximum number of source IDs accepted in `BatchResolveIds` |

## Documentation & Contracts

- Operator setup and plugin guides: [`suyori-project/docs`](https://github.com/suyori-project/docs)
- API and plugin wire contracts: [`suyori-project/contracts`](https://github.com/suyori-project/contracts)
- Contribution guidelines: [`CONTRIBUTING.md`](https://github.com/suyori-project/.github/blob/main/CONTRIBUTING.md)

## Building and Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
