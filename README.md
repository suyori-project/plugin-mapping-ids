# Suyori External ID Mapping Plugin

This plugin resolves IDs across media catalogs and converts episode numbering using season and offset rules. Lookups stay in the requested Anime, Show or Movie domain. Anime films remain Anime, even when a catalog lists them as movies.

## Configure a dataset

For an offline installation, mount a JSON dataset and set `MAPPING_DATASET_PATHS=/data/mappings.json`. The plugin reads [Fribb anime lists](https://github.com/Fribb/anime-lists) and [native Suyori mappings](tests/fixtures/sample-mappings.json). Local files and configured HTTPS datasets can be combined.

For automatic updates, mount a persistent cache directory writable by UID 65532 and set these variables.

```sh
MAPPING_DATASET_URLS=https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json
MAPPING_CACHE_DIR=/var/cache/suyori/mappings
MAPPING_REFRESH_INTERVAL_SECS=86400
```

No remote source is contacted until you opt in. The plugin loads cached data on startup and refreshes it in the background. It sends ETags when available and compares SHA-256 digests. An empty, malformed or oversized response leaves the last working cache in place. The same directory must be available after restart to serve mappings during an outage.

`GET /healthz` and `PluginService.HealthCheck` report `healthy` when usable mappings are loaded and `degraded` when none are available. Check `total_mappings`, `loaded_remote_datasets` and `revision` in the health details. A new installation may be degraded until the first download finishes.

## Settings

| Variable | Default | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` | Standalone HTTP and ConnectRPC listener |
| `SUYORI_MAPPING_DATASET_FILE` | Unset | Single local JSON file |
| `MAPPING_DATASET_PATHS` | Unset | Local JSON files separated by commas or colons |
| `MAPPING_EPISODE_RULES_PATH` | Unset | Additional local JSON episode rules |
| `MAPPING_DATASET_URLS` | Unset | Up to eight comma-separated public HTTPS URLs, each limited to 16 MiB |
| `MAPPING_CACHE_DIR` | Unset | Dedicated writable directory required for remote sources |
| `MAPPING_REFRESH_INTERVAL_SECS` | `86400` | Delay between refreshes of local files and URLs, from 1 to 31536000 seconds |
| `SUYORI_MAPPING_MAX_BATCH_SIZE` | `500` | Maximum source IDs per `BatchResolveIds` request |

Each `MAPPING_*` variable also accepts a `SUYORI_` prefix, which takes precedence. Remote sources must use a public hostname on port 443. Redirects, credentials, query strings and fragments are rejected. DNS answers are checked for non-public addresses and pinned for each request.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo deny check
```

The optional live test downloads a pinned Fribb release and checks all mapping RPCs, an offline container restart, corrupt-cache rejection and recovery.

```sh
podman build -t localhost/suyori-mapping:test .
python3 tests/container_refresh.py localhost/suyori-mapping:test
```

See the [wire contracts](https://github.com/suyori-project/contracts) and [contribution guide](https://github.com/suyori-project/.github/blob/main/CONTRIBUTING.md).
