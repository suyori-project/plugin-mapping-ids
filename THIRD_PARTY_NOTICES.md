# Third-Party Notices

`suyori-project/plugin-mapping-ids` is licensed under `AGPL-3.0-or-later`.

Key upstream dependencies (audited via `deny.toml` and `cargo-deny` in CI):
- `suyori-contracts`, `suyori-plugin-sdk` (`MIT OR Apache-2.0`) — Suyori v1 Protobuf/ConnectRPC contracts and plugin runtime helpers
- `serde`, `serde_json` (`MIT OR Apache-2.0`) — Declarative JSON dataset deserialization
- `sha2` (`MIT OR Apache-2.0`) — Deterministic SHA-256 dataset revision hashing
- `tokio`, `tracing`, `tracing-subscriber` (`MIT`) — Async runtime and structured logging
- `thiserror` (`MIT OR Apache-2.0`) — Error derivation
