# Third-Party Notices

`suyori-project/plugin-mapping-ids` is licensed under `AGPL-3.0-or-later`.

Key upstream dependencies (audited via `deny.toml` and `cargo-deny` in CI):
- `suyori-contracts`, `suyori-plugin-sdk` (`MIT OR Apache-2.0`) — Suyori v1 Protobuf/ConnectRPC contracts and plugin runtime helpers
- `serde`, `serde_json` (`MIT OR Apache-2.0`) — Declarative JSON dataset deserialization
- `sha2` (`MIT OR Apache-2.0`) — Deterministic SHA-256 dataset revision hashing
- `tokio`, `tracing`, `tracing-subscriber` (`MIT`) — Async runtime and structured logging
- `thiserror` (`MIT OR Apache-2.0`) — Error derivation
- `reqwest`, `httpdate` and `tempfile` (MIT OR Apache-2.0) provide conditional requests, retry timing and atomic cache replacement.
- `rustls` (Apache-2.0 OR ISC OR MIT) and `webpki-roots` (CDLA-Permissive-2.0) provide TLS and trust roots.

The [Fribb fixture](tests/fixtures/fribb.json) contains selected factual ID, season and offset fields from [anime-list-full.json at e16607d](https://github.com/Fribb/anime-lists/blob/e16607d1ebd757222d8368ff7b91bbfb4c03945a/anime-list-full.json). The image contains no bundled dataset.
