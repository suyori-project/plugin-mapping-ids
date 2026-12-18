# Suyori External ID Mapping Plugin

Official external-ID cross-mapping and episode-offset plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-mapping-ids` implements the Suyori v1 `MappingPluginService` contract across `Anime`, `Show`, and `Movie` domains. It loads declarative JSON mapping datasets—supporting real upstream Fribb `anime-list-full.json` shapes (strings, integers, arrays, booleans, and nulls) and native Suyori entries with bidirectional `episode_rules`—and reports a deterministic SHA-256 dataset revision via `GetDatasetRevision`.

## Operational Readiness & Reload

- `HealthCheck` reports `DEGRADED` when zero mappings are loaded or no dataset paths are configured, and transitions to `HEALTHY` once mappings are loaded.
- `ValidateConfig` warns when no dataset paths are configured and verifies file existence for any provided path fields.
- `MappingIdsPlugin::reload_datasets()` reloads configured datasets from disk atomically without dropping the active dataset on parse failure.

## Configuration

The standalone binary listens on `SUYORI_LISTEN_ADDR` (default `0.0.0.0:8081`), serves `GET /healthz` alongside ConnectRPC/gRPC procedures, and requires no outbound network access:

| Variable | Default | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` | Bind address for HTTP `/healthz` and ConnectRPC/gRPC traffic |
| `SUYORI_MAPPING_DATASET_FILE` | *(unset)* | Local path to a single JSON mapping dataset file |
| `MAPPING_DATASET_PATHS` / `SUYORI_MAPPING_DATASET_PATHS` | *(unset)* | Comma- or colon-separated list of JSON mapping dataset files to merge |
| `MAPPING_EPISODE_RULES_PATH` / `SUYORI_MAPPING_EPISODE_RULES_PATH` | *(unset)* | Optional local JSON file containing episode-offset rules |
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
