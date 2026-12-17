//! Integration and conformance tests for `suyori-plugin-mapping-ids`.

use std::collections::HashMap;
use std::path::PathBuf;

use http::Uri;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::{
    BatchResolveIdsRequest, GetDatasetRevisionRequest, GetMappingCapabilitiesRequest,
    MappingPluginServiceClient, ResolveIdsRequest,
};
use suyori_plugin_mapping_ids::{MappingPluginConfig, build_router};
use suyori_plugin_sdk::conformance::assert_plugin_conformance;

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
}
