//! Native and Fribb format compatibility and offset directionality.

use super::*;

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
