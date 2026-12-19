//! Declarative configuration, local refresh and last-good behavior.

use std::time::Duration;

use suyori_contracts::buffa_types::google::protobuf::{Struct, Value, value::Kind};
use suyori_contracts::suyori::common::v1::HealthState;
use suyori_plugin_mapping_ids::config::validate_declarative_config;
use suyori_plugin_mapping_ids::{MappingIdsPlugin, MappingPluginConfig};
use suyori_plugin_sdk::PluginLifecycle;

#[test]
fn remote_requires_a_directory_and_valid_interval() {
    let root = tempfile::tempdir().expect("cache root");
    let mut config = MappingPluginConfig {
        dataset_urls: vec!["https://data.example.com/maps.json".into()],
        ..Default::default()
    };
    assert!(config.validate().is_err());
    let file = root.path().join("file");
    std::fs::write(&file, []).expect("regular file");
    config.cache_dir = Some(file);
    assert!(config.validate().is_err());
    config.cache_dir = Some(root.path().to_owned());
    config.validate().expect("valid remote");
    config.refresh_interval_secs = 0;
    assert!(config.validate().is_err());
    config.refresh_interval_secs = u64::MAX;
    assert!(config.validate().is_err());
    config.refresh_interval_secs = 300;
    config.dataset_urls.push(config.dataset_urls[0].clone());
    assert!(config.validate().is_err());
    config.dataset_urls = (0..9)
        .map(|i| format!("https://data.example.com/{i}"))
        .collect();
    assert!(config.validate().is_err());
}

#[test]
fn validate_config_rejects_insecure_urls_and_invalid_intervals() {
    let string = |s: &str| Value {
        kind: Some(Kind::StringValue(s.to_owned())),
        ..Default::default()
    };
    let mut cfg = Struct::default();
    cfg.fields.insert(
        "dataset_urls".into(),
        string("https://data.example.org/maps.json"),
    );
    assert!(!validate_declarative_config(Some(&cfg)).errors.is_empty());
    cfg.fields
        .insert("cache_dir".into(), string("/var/cache/mapping"));
    assert!(validate_declarative_config(Some(&cfg)).errors.is_empty());
    cfg.fields.insert(
        "dataset_urls".into(),
        string("http://data.example.org/maps.json"),
    );
    assert!(!validate_declarative_config(Some(&cfg)).errors.is_empty());
    cfg.fields.remove("dataset_urls");
    cfg.fields.insert(
        "refresh_interval_secs".into(),
        Value {
            kind: Some(Kind::NumberValue(1.2)),
            ..Default::default()
        },
    );
    assert!(!validate_declarative_config(Some(&cfg)).errors.is_empty());
}

#[tokio::test]
async fn local_reload_preserves_good_index_until_new_dataset_is_ready() {
    let dir = tempfile::tempdir().expect("local");
    let source = dir.path().join("mappings.json");
    std::fs::write(&source, include_str!("fixtures/fribb.json")).expect("seed dataset");
    let plugin = MappingIdsPlugin::try_new(MappingPluginConfig {
        dataset_paths: vec![source.clone()],
        refresh_interval_secs: 1,
        ..Default::default()
    })
    .expect("plugin");
    let before = plugin.health_check().await;
    assert_eq!(before.state, HealthState::HEALTH_STATE_HEALTHY);
    assert_eq!(before.details["total_mappings"], "4");
    for invalid in ["{", "[]", r#"[{"anilist_id": 123}]"#] {
        std::fs::write(&source, invalid).expect("invalid fixture");
        assert!(plugin.reload_datasets().is_err());
        assert_eq!(plugin.health_check().await.details, before.details);
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(plugin.health_check().await.details, before.details);
    std::fs::write(&source, r#"[{"anilist_id": 123,"mal_id":234}]"#).expect("replace");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = plugin.health_check().await;
            assert_eq!(current.state, HealthState::HEALTH_STATE_HEALTHY);
            if current.details["revision"] != before.details["revision"] {
                assert_eq!(current.details["total_mappings"], "1");
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("automatic reload");
}
