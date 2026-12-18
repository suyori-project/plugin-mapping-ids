//! Integration and conformance tests for `suyori-plugin-mapping-ids`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::Uri;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::{Struct, Value, value::Kind};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{ExternalId, HealthState, MediaDomain};
use suyori_contracts::suyori::plugin::v1::{
    BatchResolveIdsRequest, GetDatasetRevisionRequest, GetMappingCapabilitiesRequest,
    HealthCheckRequest, MappingPluginServiceClient, MappingPluginServiceExt, PluginServiceClient,
    ResolveIdsRequest, ValidateConfigRequest,
};
use suyori_plugin_mapping_ids::{
    MappingIdsPlugin, MappingPluginConfig, build_axum_router, build_router,
};
use suyori_plugin_sdk::conformance::{assert_plugin_conformance, assert_plugin_conformance_tcp};
use suyori_plugin_sdk::{PluginServer, bind_axum};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn client_config() -> ClientConfig {
    let uri: Uri = "http://localhost".parse().expect("valid synthetic URI");
    ClientConfig::new(uri).with_protocol(Protocol::Connect)
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-mappings.json")
}

fn ext_id(domain: MediaDomain, provider: &str, value: &str) -> ExternalId {
    ExternalId {
        provider: provider.to_owned(),
        domain: EnumValue::from(domain),
        value: value.to_owned(),
        confidence: 1.0,
        source_plugin_id: String::new(),
        ..Default::default()
    }
}

#[tokio::test]
async fn base_plugin_conformance_passes() {
    let router = build_router(MappingPluginConfig::default());
    assert_plugin_conformance(router)
        .await
        .expect("plugin-mapping-ids must satisfy base conformance");
}

#[tokio::test]
async fn default_empty_dataset_reports_deterministic_sha256_revision() {
    let router_a = build_router(MappingPluginConfig::default());
    let router_b = build_router(MappingPluginConfig::default());
    let client_a = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router_a)),
        client_config(),
    );
    let client_b = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router_b)),
        client_config(),
    );

    let rev_a = client_a
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("rev a")
        .into_view()
        .to_owned_message();
    let rev_b = client_b
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("rev b")
        .into_view()
        .to_owned_message();

    assert_eq!(rev_a.total_mappings, 0);
    assert!(rev_a.revision.starts_with("sha256:"));
    assert_eq!(rev_a.revision.len(), 7 + 64);
    assert_eq!(rev_a.revision, rev_b.revision);
}

#[tokio::test]
async fn cross_resolution_batch_episode_rules_and_domain_separation() {
    let config = MappingPluginConfig {
        dataset_file: Some(fixture_path()),
        ..MappingPluginConfig::default()
    };
    let router = build_router(config);
    let client = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router)),
        client_config(),
    );

    // 1. Capabilities
    let caps = client
        .get_mapping_capabilities(GetMappingCapabilitiesRequest::default())
        .await
        .expect("GetMappingCapabilities")
        .into_view()
        .to_owned_message()
        .capabilities
        .into_option()
        .expect("capabilities");
    assert_eq!(
        caps.supported_domains,
        vec![
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
        ]
    );
    assert!(caps.supports_episode_offsets);
    assert!(caps.providers.contains(&"anidb".to_owned()));
    assert!(caps.providers.contains(&"anilist".to_owned()));
    assert!(caps.providers.contains(&"mal".to_owned()));
    assert!(caps.providers.contains(&"tvdb".to_owned()));

    // 2. GetDatasetRevision
    let rev = client
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("GetDatasetRevision")
        .into_view()
        .to_owned_message();
    assert_eq!(rev.total_mappings, 4);
    assert!(rev.revision.starts_with("sha256:"));
    assert_eq!(rev.revision.len(), 7 + 64);

    // 3. Fribb-style cross-resolution: anidb -> anilist, mal, tvdb, kitsu, tmdb, imdb
    let from_anidb = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "11783")),
            target_providers: vec![],
            ..Default::default()
        })
        .await
        .expect("resolve from anidb")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");

    let map: HashMap<String, String> = from_anidb
        .resolved
        .iter()
        .map(|id| {
            assert_eq!(id.domain, EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME));
            assert_eq!(id.source_plugin_id, "mapping_ids");
            (id.provider.clone(), id.value.clone())
        })
        .collect();
    assert_eq!(map.get("anilist").map(String::as_str), Some("21519"));
    assert_eq!(map.get("mal").map(String::as_str), Some("32281"));
    assert_eq!(map.get("kitsu").map(String::as_str), Some("11614"));
    assert_eq!(map.get("tvdb").map(String::as_str), Some("313250"));
    assert_eq!(map.get("tmdb").map(String::as_str), Some("372058"));
    assert_eq!(map.get("imdb").map(String::as_str), Some("tt5311514"));

    // Reverse lookup: tvdb -> anidb, mal (filtered via target_providers)
    let from_tvdb = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "tvdb", "313250")),
            target_providers: vec!["anidb".to_owned(), "mal".to_owned()],
            ..Default::default()
        })
        .await
        .expect("resolve from tvdb")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert_eq!(from_tvdb.resolved.len(), 2);
    assert!(
        from_tvdb
            .resolved
            .iter()
            .any(|id| id.provider == "anidb" && id.value == "11783")
    );
    assert!(
        from_tvdb
            .resolved
            .iter()
            .any(|id| id.provider == "mal" && id.value == "32281")
    );

    // 4. Native Suyori entry with episode_rules offset mapping
    let with_offsets = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(
                MediaDomain::MEDIA_DOMAIN_ANIME,
                "anilist",
                "113415",
            )),
            target_providers: vec!["tvdb".to_owned(), "anidb".to_owned()],
            ..Default::default()
        })
        .await
        .expect("resolve with episode_rules")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");

    assert_eq!(with_offsets.episode_rules.len(), 1);
    let rule = &with_offsets.episode_rules[0];
    let target = rule
        .target_external_id
        .as_option()
        .expect("target_external_id");
    assert_eq!(target.provider, "tvdb");
    assert_eq!(target.value, "377543");
    assert_eq!(
        target.domain,
        EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)
    );
    assert_eq!(rule.target_season, Some(2));
    assert_eq!(rule.source_episode_start, 1);
    assert_eq!(rule.source_episode_end, Some(23));
    assert_eq!(rule.episode_offset, 24);

    // 5. BatchResolveIds across multiple domains + unknown ID
    let batch = client
        .batch_resolve_ids(BatchResolveIdsRequest {
            sources: vec![
                ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "mal", "32281"),
                ext_id(MediaDomain::MEDIA_DOMAIN_SHOW, "tmdb", "1396"),
                ext_id(MediaDomain::MEDIA_DOMAIN_MOVIE, "tmdb", "1396"),
                ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "999999"),
            ],
            target_providers: vec![],
            ..Default::default()
        })
        .await
        .expect("BatchResolveIds")
        .into_view()
        .to_owned_message()
        .results;
    assert_eq!(batch.len(), 4);

    // Strict domain separation: tmdb:1396 in SHOW vs MOVIE resolve to completely different IMDb IDs!
    let show_imdb = batch[1]
        .resolved
        .iter()
        .find(|id| id.provider == "imdb")
        .expect("show imdb");
    assert_eq!(show_imdb.value, "tt0903747");
    assert_eq!(
        show_imdb.domain,
        EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW)
    );

    let movie_imdb = batch[2]
        .resolved
        .iter()
        .find(|id| id.provider == "imdb")
        .expect("movie imdb");
    assert_eq!(movie_imdb.value, "tt0060196");
    assert_eq!(
        movie_imdb.domain,
        EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE)
    );

    // Unknown ID yields empty resolved list without failing the batch.
    assert!(batch[3].resolved.is_empty());

    // Unspecified domain is rejected.
    let err = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(
                MediaDomain::MEDIA_DOMAIN_UNSPECIFIED,
                "anidb",
                "11783",
            )),
            ..Default::default()
        })
        .await
        .expect_err("UNSPECIFIED domain must be rejected");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
}

#[test]
fn wrapped_entries_dataset_and_cross_domain_rule_rejection() {
    use suyori_plugin_mapping_ids::MappingDataset;

    let wrapped = r#"{
        "entries": [
            {
                "domain": "anime",
                "ids": { "anidb": "10", "anilist": "20" },
                "episode_rules": [
                    {
                        "target_provider": "tvdb",
                        "target_id": "30",
                        "target_season": 1,
                        "source_episode_start": 1,
                        "source_episode_end": 12,
                        "episode_offset": 0
                    }
                ]
            }
        ]
    }"#;
    let ds = MappingDataset::from_json_str(wrapped).expect("valid wrapped dataset");
    assert_eq!(ds.total_mappings(), 1);

    let invalid_cross_domain = r#"{
        "entries": [
            {
                "domain": "anime",
                "ids": { "anidb": "10", "anilist": "20" },
                "episode_rules": [
                    {
                        "target_provider": "tvdb",
                        "target_id": "30",
                        "target_domain": "show",
                        "source_episode_start": 1,
                        "episode_offset": 0
                    }
                ]
            }
        ]
    }"#;
    assert!(MappingDataset::from_json_str(invalid_cross_domain).is_err());

    let invalid_self_target = r#"{
        "entries": [
            {
                "domain": "anime",
                "ids": { "anidb": "10", "tvdb": "30" },
                "episode_rules": [
                    {
                        "source_provider": "tvdb",
                        "target_provider": "tvdb",
                        "target_id": "30",
                        "source_episode_start": 1,
                        "episode_offset": 12
                    }
                ]
            }
        ]
    }"#;
    assert!(MappingDataset::from_json_str(invalid_self_target).is_err());
}

#[tokio::test]
async fn fribb_real_world_shapes_arrays_booleans_ints_and_nulls_parse_cleanly() {
    let fribb_golden = r#"[
        {
            "type": "TV",
            "anidb_id": 1,
            "anilist_id": 1,
            "mal_id": 1,
            "kitsu_id": 1,
            "thetvdb_id": 76885,
            "themoviedb_id": "30991",
            "imdb_id": ["tt0213338", "tt0999999"],
            "anime-planet_id": "example-classic",
            "livechart_id": null
        },
        {
            "type": "MOVIE",
            "anidb_id": 500,
            "anilist_id": 500,
            "mal_id": 500,
            "kitsu_id": "",
            "thetvdb_id": false,
            "themoviedb_id": null,
            "imdb_id": false
        },
        {
            "type": "OVA",
            "anidb_id": null,
            "anilist_id": false,
            "imdb_id": [false, null, ""]
        }
    ]"#;

    let config = MappingPluginConfig {
        inline_json: Some(fribb_golden.to_owned()),
        ..MappingPluginConfig::default()
    };
    let router = build_router(config);
    let client = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router)),
        client_config(),
    );

    // Only the 2 entries with at least one valid ID are indexed; the 3rd all-empty entry is skipped cleanly.
    let rev = client
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("revision")
        .into_view()
        .to_owned_message();
    assert_eq!(rev.total_mappings, 2);

    // Forward lookup returns both array IMDb values and integer/string IDs.
    let res = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "1")),
            ..Default::default()
        })
        .await
        .expect("resolve anidb:1")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");

    let imdb_values: Vec<&str> = res
        .resolved
        .iter()
        .filter(|id| id.provider == "imdb")
        .map(|id| id.value.as_str())
        .collect();
    assert_eq!(imdb_values, vec!["tt0213338", "tt0999999"]);
    assert!(
        res.resolved
            .iter()
            .any(|id| id.provider == "tmdb" && id.value == "30991")
    );
    assert!(
        res.resolved
            .iter()
            .any(|id| id.provider == "tvdb" && id.value == "76885")
    );

    // Reverse lookup using the second array IMDb value also resolves back to anidb:1.
    let rev_imdb = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(
                MediaDomain::MEDIA_DOMAIN_ANIME,
                "imdb",
                "tt0999999",
            )),
            target_providers: vec!["anidb".to_owned()],
            ..Default::default()
        })
        .await
        .expect("resolve secondary imdb")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert_eq!(rev_imdb.resolved.len(), 1);
    assert_eq!(rev_imdb.resolved[0].provider, "anidb");
    assert_eq!(rev_imdb.resolved[0].value, "1");

    // Entry with false/null/empty fields resolves valid IDs without bogus "false" values.
    let res_500 = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "500")),
            ..Default::default()
        })
        .await
        .expect("resolve anidb:500")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert!(
        res_500
            .resolved
            .iter()
            .all(|id| id.provider != "tvdb" && id.provider != "imdb")
    );
    assert!(
        res_500
            .resolved
            .iter()
            .any(|id| id.provider == "mal" && id.value == "500")
    );
}

#[tokio::test]
async fn reverse_episode_offset_rules_target_actual_peer_provider_never_self() {
    let dataset_json = r#"[
        {
            "domain": "anime",
            "ids": {
                "anidb": "15449",
                "anilist": "113415",
                "mal": "40748",
                "tvdb": "377543"
            },
            "episode_rules": [
                {
                    "source_provider": "anidb",
                    "target_provider": "tvdb",
                    "target_id": "377543",
                    "target_season": 2,
                    "source_episode_start": 1,
                    "source_episode_end": 23,
                    "episode_offset": 24
                }
            ]
        }
    ]"#;

    let router = build_router(MappingPluginConfig {
        inline_json: Some(dataset_json.to_owned()),
        ..MappingPluginConfig::default()
    });
    let client = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router)),
        client_config(),
    );

    // 1. Forward lookup from source_provider `anidb` emits target `tvdb` (+24, 1..=23).
    let forward = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "15449")),
            ..Default::default()
        })
        .await
        .expect("forward lookup")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert_eq!(forward.episode_rules.len(), 1);
    let fwd_rule = &forward.episode_rules[0];
    let fwd_target = fwd_rule.target_external_id.as_option().expect("fwd target");
    assert_eq!(fwd_target.provider, "tvdb");
    assert_eq!(fwd_target.value, "377543");
    assert_eq!(fwd_rule.target_season, Some(2));
    assert_eq!(fwd_rule.source_episode_start, 1);
    assert_eq!(fwd_rule.source_episode_end, Some(23));
    assert_eq!(fwd_rule.episode_offset, 24);

    // 2. Reverse lookup from `tvdb:377543` emits peer `anidb:15449` (-24, 25..=47), NEVER `tvdb`!
    let reverse = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "tvdb", "377543")),
            ..Default::default()
        })
        .await
        .expect("reverse lookup")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert_eq!(reverse.episode_rules.len(), 1);
    let rev_rule = &reverse.episode_rules[0];
    let rev_target = rev_rule.target_external_id.as_option().expect("rev target");
    assert_eq!(rev_target.provider, "anidb");
    assert_eq!(rev_target.value, "15449");
    assert_eq!(rev_rule.source_episode_start, 25);
    assert_eq!(rev_rule.source_episode_end, Some(47));
    assert_eq!(rev_rule.episode_offset, -24);

    // 3. Unrelated peer (`mal`) does not receive the `anidb`-scoped rule.
    let from_mal = client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "mal", "40748")),
            ..Default::default()
        })
        .await
        .expect("mal lookup")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert!(from_mal.episode_rules.is_empty());

    // 4. Legacy entry without explicit source_provider also never self-targets on reverse lookup!
    let legacy_router = build_router(MappingPluginConfig {
        dataset_file: Some(fixture_path()),
        ..MappingPluginConfig::default()
    });
    let legacy_client = MappingPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(legacy_router)),
        client_config(),
    );
    let legacy_reverse = legacy_client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "tvdb", "377543")),
            ..Default::default()
        })
        .await
        .expect("legacy reverse lookup")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert!(!legacy_reverse.episode_rules.is_empty());
    assert!(legacy_reverse.episode_rules.iter().all(|r| {
        r.target_external_id
            .as_option()
            .is_some_and(|t| t.provider != "tvdb")
    }));
    assert!(legacy_reverse.episode_rules.iter().any(|r| {
        r.target_external_id
            .as_option()
            .is_some_and(|t| t.provider == "anilist" && t.value == "113415")
            && r.episode_offset == -24
            && r.source_episode_start == 25
            && r.source_episode_end == Some(47)
    }));
}

#[tokio::test]
async fn operational_readiness_and_hot_reload_datasets() {
    static TMP_SEQ: AtomicUsize = AtomicUsize::new(1);
    let tmp_dir = std::env::temp_dir().join(format!(
        "suyori-mapping-reload-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir");
    let ds_path = tmp_dir.join("mappings.json");
    let rules_path = tmp_dir.join("episode-rules.json");

    // 1. Empty plugin reports DEGRADED health and a ValidateConfig warning.
    let empty_svc = ConnectRpcService::new(build_router(MappingPluginConfig::default()));
    let empty_plugin_client =
        PluginServiceClient::new(ServiceTransport::new(empty_svc), client_config());
    let empty_health = empty_plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("empty health")
        .into_view()
        .to_owned_message();
    assert_eq!(
        empty_health.state,
        EnumValue::from(HealthState::HEALTH_STATE_DEGRADED)
    );
    let empty_val = empty_plugin_client
        .validate_config(ValidateConfigRequest::default())
        .await
        .expect("empty validate")
        .into_view()
        .to_owned_message();
    assert!(empty_val.valid);
    assert!(!empty_val.warnings.is_empty());

    // ValidateConfig rejects a missing dataset path.
    let mut bad_fields = std::collections::HashMap::new();
    bad_fields.insert(
        "dataset_file".to_owned(),
        Value {
            kind: Some(Kind::StringValue(
                "/nonexistent/suyori/mappings.json".to_owned(),
            )),
            ..Default::default()
        },
    );
    let bad_val = empty_plugin_client
        .validate_config(ValidateConfigRequest {
            config: MessageField::some(Struct {
                fields: bad_fields.into_iter().collect(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect("bad validate")
        .into_view()
        .to_owned_message();
    assert!(!bad_val.valid);
    assert!(!bad_val.errors.is_empty());

    // 2. Write initial dataset (1 entry) + standalone episode rules (1 entry) and verify HEALTHY + reload.
    std::fs::write(&ds_path, r#"[{"anidb_id": 100, "mal_id": 200}]"#).expect("write v1");
    std::fs::write(
        &rules_path,
        r#"[{"source_provider":"anidb","source_id":"300","target_provider":"tvdb","target_id":"400","source_episode_start":1,"source_episode_end":12,"episode_offset":12}]"#,
    )
    .expect("write rules");

    let config = MappingPluginConfig {
        dataset_paths: vec![ds_path.clone()],
        episode_rules_path: Some(rules_path.clone()),
        ..MappingPluginConfig::default()
    };
    let plugin = MappingIdsPlugin::try_new(config).expect("init plugin");
    let router = PluginServer::with_lifecycle(plugin.clone())
        .register(|r| Arc::new(plugin.clone()).register(r))
        .into_router();
    let svc = ConnectRpcService::new(router);
    let plugin_client =
        PluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let mapping_client =
        MappingPluginServiceClient::new(ServiceTransport::new(svc), client_config());

    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("loaded health")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.state,
        EnumValue::from(HealthState::HEALTH_STATE_HEALTHY)
    );

    let rev1 = mapping_client
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("rev1")
        .into_view()
        .to_owned_message();
    assert_eq!(rev1.total_mappings, 2);

    // Update file on disk and call reload_datasets().
    std::fs::write(
        &ds_path,
        r#"[{"anidb_id": 100, "mal_id": 200},{"anidb_id": 101, "mal_id": 201}]"#,
    )
    .expect("write v2");
    let new_rev = plugin.reload_datasets().expect("reload_datasets");
    assert_ne!(new_rev, rev1.revision);

    let rev2 = mapping_client
        .get_dataset_revision(GetDatasetRevisionRequest::default())
        .await
        .expect("rev2")
        .into_view()
        .to_owned_message();
    assert_eq!(rev2.revision, new_rev);
    assert_eq!(rev2.total_mappings, 3);

    let newly_loaded = mapping_client
        .resolve_ids(ResolveIdsRequest {
            source: MessageField::some(ext_id(MediaDomain::MEDIA_DOMAIN_ANIME, "anidb", "101")),
            ..Default::default()
        })
        .await
        .expect("resolve reloaded id")
        .into_view()
        .to_owned_message()
        .result
        .into_option()
        .expect("result");
    assert!(
        newly_loaded
            .resolved
            .iter()
            .any(|id| id.provider == "mal" && id.value == "201")
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn axum_router_serves_healthz_and_conformance() {
    let router = build_axum_router(MappingPluginConfig {
        dataset_file: Some(fixture_path()),
        ..MappingPluginConfig::default()
    });
    let bound = bind_axum("127.0.0.1:0".parse().expect("addr"), router)
        .await
        .expect("bind axum");
    let addr = bound.local_addr();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = bound
            .serve_until(async move {
                let _ = rx.await;
            })
            .await;
    });

    assert_plugin_conformance_tcp(addr)
        .await
        .expect("axum TCP conformance");

    let mut stream = TcpStream::connect(addr).await.expect("connect /healthz");
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write /healthz request");
    let mut raw_resp = String::new();
    stream
        .read_to_string(&mut raw_resp)
        .await
        .expect("read /healthz response");
    assert!(raw_resp.starts_with("HTTP/1.1 200 OK"));
    assert!(raw_resp.contains("\"state\":\"healthy\""));

    let _ = tx.send(());
    let _ = server.await;
}
