//! Health, config and manual reload over the ConnectRPC and HTTP interfaces.

use super::*;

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
