//! ConnectRPC `PluginLifecycle` and `MappingPluginService` implementation.

use std::sync::Arc;

use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Struct;
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::MediaDomain;
use suyori_contracts::suyori::plugin::v1::{
    BatchResolveIdsRequest, BatchResolveIdsResponse, GetDatasetRevisionRequest,
    GetDatasetRevisionResponse, GetMappingCapabilitiesRequest, GetMappingCapabilitiesResponse,
    IdMappingResult, MappingCapabilities, MappingPluginService, PluginCategory, PluginManifest,
    ResolveIdsRequest, ResolveIdsResponse,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};

use crate::MappingError;
use crate::config::{MappingPluginConfig, validate_declarative_config};
use crate::dataset::MappingDataset;

/// Canonical Suyori plugin manifest identifier for external-ID cross-mapping.
pub const PLUGIN_ID: &str = "mapping_ids";

#[derive(Debug)]
struct MappingInner {
    manifest: PluginManifest,
    dataset: MappingDataset,
    max_batch_size: u32,
    load_warning: Option<String>,
}

/// External-ID mapping plugin handler implementing [`PluginLifecycle`] and
/// [`MappingPluginService`].
#[derive(Debug, Clone)]
pub struct MappingIdsPlugin {
    inner: Arc<MappingInner>,
}

impl MappingIdsPlugin {
    /// Construct a validated mapping plugin instance, loading the configured dataset if present.
    pub fn try_new(config: MappingPluginConfig) -> Result<Self, MappingError> {
        config.validate()?;
        let dataset = load_dataset(&config)?;
        let manifest = build_manifest()?;

        Ok(Self {
            inner: Arc::new(MappingInner {
                manifest,
                dataset,
                max_batch_size: config.max_batch_size,
                load_warning: None,
            }),
        })
    }

    /// Construct a mapping plugin instance without panicking, recording any dataset loading issue
    /// as degraded health state if present.
    pub(crate) fn new_infallible(config: MappingPluginConfig) -> Self {
        let max_batch_size = config.max_batch_size.max(1);
        let (dataset, load_warning) = match load_dataset(&config) {
            Ok(ds) => (ds, None),
            Err(err) => {
                tracing::warn!(error = %err, "failed to load mapping dataset; falling back to empty dataset");
                (MappingDataset::empty(), Some(err.to_string()))
            }
        };
        let manifest = build_manifest().unwrap_or_else(|_| fallback_manifest());

        Self {
            inner: Arc::new(MappingInner {
                manifest,
                dataset,
                max_batch_size,
                load_warning,
            }),
        }
    }
}

fn load_dataset(config: &MappingPluginConfig) -> Result<MappingDataset, MappingError> {
    if let Some(json) = &config.inline_json {
        MappingDataset::from_json_str(json)
    } else if let Some(path) = &config.dataset_file {
        MappingDataset::from_file(path)
    } else {
        Ok(MappingDataset::empty())
    }
}

impl PluginLifecycle for MappingIdsPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let report = if let Some(warning) = &self.inner.load_warning {
            HealthReport::degraded(format!("dataset fallback active: {warning}"))
        } else {
            HealthReport::healthy("ready")
        };

        report
            .with_detail("revision", self.inner.dataset.revision().to_owned())
            .with_detail(
                "total_mappings",
                self.inner.dataset.total_mappings().to_string(),
            )
    }

    async fn validate_config(&self, config: Option<&Struct>) -> ConfigValidation {
        validate_declarative_config(config)
    }
}

impl MappingPluginService for MappingIdsPlugin {
    async fn get_mapping_capabilities<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetMappingCapabilitiesRequest>,
    ) -> ServiceResult<impl Encodable<GetMappingCapabilitiesResponse> + Send + use<'a>> {
        let capabilities = MappingCapabilities {
            supported_domains: vec![
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
            ],
            providers: self.inner.dataset.providers().to_vec(),
            supports_episode_offsets: true,
            max_batch_size: self.inner.max_batch_size,
            ..Default::default()
        };

        Ok(Response::new(GetMappingCapabilitiesResponse {
            capabilities: MessageField::some(capabilities),
            ..Default::default()
        }))
    }

    async fn resolve_ids<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, ResolveIdsRequest>,
    ) -> ServiceResult<impl Encodable<ResolveIdsResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let source = req
            .source
            .into_option()
            .ok_or_else(|| ConnectError::invalid_argument("source external_id is required"))?;

        let (resolved, episode_rules) = self
            .inner
            .dataset
            .resolve(&source, &req.target_providers, PLUGIN_ID)
            .map_err(|err| ConnectError::invalid_argument(err.to_string()))?;

        Ok(Response::new(ResolveIdsResponse {
            result: MessageField::some(IdMappingResult {
                source: MessageField::some(source),
                resolved,
                episode_rules,
                ..Default::default()
            }),
            ..Default::default()
        }))
    }

    async fn batch_resolve_ids<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, BatchResolveIdsRequest>,
    ) -> ServiceResult<impl Encodable<BatchResolveIdsResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        if req.sources.len() > self.inner.max_batch_size as usize {
            return Err(ConnectError::invalid_argument(format!(
                "batch size {} exceeds max_batch_size {}",
                req.sources.len(),
                self.inner.max_batch_size
            )));
        }

        let mut results = Vec::with_capacity(req.sources.len());
        for source in req.sources {
            let (resolved, episode_rules) = self
                .inner
                .dataset
                .resolve(&source, &req.target_providers, PLUGIN_ID)
                .map_err(|err| ConnectError::invalid_argument(err.to_string()))?;
            results.push(IdMappingResult {
                source: MessageField::some(source),
                resolved,
                episode_rules,
                ..Default::default()
            });
        }

        Ok(Response::new(BatchResolveIdsResponse {
            results,
            ..Default::default()
        }))
    }

    async fn get_dataset_revision<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetDatasetRevisionRequest>,
    ) -> ServiceResult<impl Encodable<GetDatasetRevisionResponse> + Send + use<'a>> {
        Ok(Response::new(GetDatasetRevisionResponse {
            revision: self.inner.dataset.revision().to_owned(),
            total_mappings: self.inner.dataset.total_mappings(),
            ..Default::default()
        }))
    }
}

fn build_manifest() -> Result<PluginManifest, MappingError> {
    Ok(ManifestBuilder::new(
        PLUGIN_ID,
        "External ID Mapping",
        env!("CARGO_PKG_VERSION"),
        "AGPL-3.0-or-later",
    )
    .category(PluginCategory::PLUGIN_CATEGORY_MAPPING)
    .domain(MediaDomain::MEDIA_DOMAIN_ANIME)
    .domain(MediaDomain::MEDIA_DOMAIN_SHOW)
    .domain(MediaDomain::MEDIA_DOMAIN_MOVIE)
    .supports_batching(true)
    .build()?)
}

fn fallback_manifest() -> PluginManifest {
    PluginManifest {
        id: PLUGIN_ID.to_owned(),
        name: "External ID Mapping".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        contract_version: suyori_contracts::CONTRACT_VERSION.to_owned(),
        license_spdx: "AGPL-3.0-or-later".to_owned(),
        categories: vec![EnumValue::from(PluginCategory::PLUGIN_CATEGORY_MAPPING)],
        supported_domains: vec![
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
        ],
        egress_hosts_hint: Vec::new(),
        supports_batching: true,
        ..Default::default()
    }
}
