//! ConnectRPC `PluginLifecycle` and `MappingPluginService` implementation.

use std::sync::{Arc, PoisonError, RwLock};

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
use crate::config::{MappingPluginConfig, validate_declarative_config_with_state};
use crate::dataset::MappingDataset;

/// Canonical Suyori plugin manifest identifier for external-ID cross-mapping.
pub const PLUGIN_ID: &str = "mapping_ids";

#[derive(Debug, Clone)]
struct DatasetState {
    dataset: Arc<MappingDataset>,
    load_warning: Option<String>,
}

#[derive(Debug)]
struct MappingInner {
    manifest: PluginManifest,
    config: MappingPluginConfig,
    state: RwLock<DatasetState>,
    max_batch_size: u32,
}

/// External-ID mapping plugin handler implementing [`PluginLifecycle`] and
/// [`MappingPluginService`].
#[derive(Debug, Clone)]
pub struct MappingIdsPlugin {
    inner: Arc<MappingInner>,
}

impl MappingIdsPlugin {
    /// Construct a validated mapping plugin instance, loading all configured datasets if present.
    pub fn try_new(config: MappingPluginConfig) -> Result<Self, MappingError> {
        config.validate()?;
        let dataset = load_dataset(&config)?;
        let manifest = build_manifest()?;
        let max_batch_size = config.max_batch_size;

        Ok(Self {
            inner: Arc::new(MappingInner {
                manifest,
                config,
                state: RwLock::new(DatasetState {
                    dataset: Arc::new(dataset),
                    load_warning: None,
                }),
                max_batch_size,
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
                config,
                state: RwLock::new(DatasetState {
                    dataset: Arc::new(dataset),
                    load_warning,
                }),
                max_batch_size,
            }),
        }
    }

    /// Reload all configured mapping datasets and episode rules from disk, atomically swapping the
    /// active index on success and returning the new deterministic SHA-256 dataset revision.
    ///
    /// On failure, the previously loaded dataset remains active and the error is returned.
    pub fn reload_datasets(&self) -> Result<String, MappingError> {
        self.reload_from_config(&self.inner.config)
    }

    /// Reload datasets from an explicit [`MappingPluginConfig`], atomically swapping the active
    /// dataset on success and returning the new SHA-256 revision.
    pub fn reload_from_config(&self, config: &MappingPluginConfig) -> Result<String, MappingError> {
        config.validate()?;
        let dataset = load_dataset(config)?;
        let revision = dataset.revision().to_owned();
        let mut guard = self
            .inner
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        guard.dataset = Arc::new(dataset);
        guard.load_warning = None;
        Ok(revision)
    }

    fn current_state(&self) -> DatasetState {
        self.inner
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn load_dataset(config: &MappingPluginConfig) -> Result<MappingDataset, MappingError> {
    let paths = config.configured_dataset_paths();
    if paths.is_empty() && config.inline_json.is_none() && config.episode_rules_path.is_none() {
        return Ok(MappingDataset::empty());
    }
    MappingDataset::from_sources(
        &paths,
        config.inline_json.as_deref(),
        config.episode_rules_path.as_deref(),
    )
}

impl PluginLifecycle for MappingIdsPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let state = self.current_state();
        let total_mappings = state.dataset.total_mappings();
        let configured_paths = self.inner.config.configured_dataset_paths().len();
        let has_sources = self.inner.config.has_configured_sources();

        let report = if let Some(warning) = &state.load_warning {
            HealthReport::degraded(format!("dataset fallback active: {warning}"))
        } else if total_mappings == 0 && !has_sources {
            HealthReport::degraded("no mapping datasets configured (0 mappings loaded)")
        } else if total_mappings == 0 {
            HealthReport::degraded("configured mapping datasets contain 0 mappings")
        } else {
            HealthReport::healthy("ready")
        };

        report
            .with_detail("revision", state.dataset.revision().to_owned())
            .with_detail("total_mappings", total_mappings.to_string())
            .with_detail("configured_dataset_paths", configured_paths.to_string())
    }

    async fn validate_config(&self, config: Option<&Struct>) -> ConfigValidation {
        let state = self.current_state();
        validate_declarative_config_with_state(
            config,
            state.dataset.total_mappings() > 0,
            self.inner.config.has_configured_sources(),
        )
    }
}

impl MappingPluginService for MappingIdsPlugin {
    async fn get_mapping_capabilities<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetMappingCapabilitiesRequest>,
    ) -> ServiceResult<impl Encodable<GetMappingCapabilitiesResponse> + Send + use<'a>> {
        let state = self.current_state();
        let capabilities = MappingCapabilities {
            supported_domains: vec![
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE),
            ],
            providers: state.dataset.providers().to_vec(),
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

        let state = self.current_state();
        let (resolved, episode_rules) = state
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

        let state = self.current_state();
        let mut results = Vec::with_capacity(req.sources.len());
        for source in req.sources {
            let (resolved, episode_rules) = state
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
        let state = self.current_state();
        Ok(Response::new(GetDatasetRevisionResponse {
            revision: state.dataset.revision().to_owned(),
            total_mappings: state.dataset.total_mappings(),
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
