//! Configuration types and environment loading for `suyori-plugin-mapping-ids`.

use std::path::PathBuf;

use suyori_contracts::buffa_types::google::protobuf::{Struct, value::Kind};
use suyori_plugin_sdk::ConfigValidation;

use crate::MappingError;

/// Default maximum batch size accepted by `BatchResolveIds`.
pub const DEFAULT_MAX_BATCH_SIZE: u32 = 500;

/// Runtime configuration for the external-ID mapping plugin.
#[derive(Debug, Clone)]
pub struct MappingPluginConfig {
    /// Optional path to a local JSON dataset file (`SUYORI_MAPPING_DATASET_FILE`).
    pub dataset_file: Option<PathBuf>,
    /// Optional inline JSON dataset content (used when embedding or in tests).
    pub inline_json: Option<String>,
    /// Maximum number of source IDs accepted in a single `BatchResolveIds` request.
    pub max_batch_size: u32,
}

impl Default for MappingPluginConfig {
    fn default() -> Self {
        Self {
            dataset_file: None,
            inline_json: None,
            max_batch_size: DEFAULT_MAX_BATCH_SIZE,
        }
    }
}

impl MappingPluginConfig {
    /// Load configuration from environment variables.
    pub fn from_env() -> Result<Self, MappingError> {
        let mut cfg = Self::default();

        if let Ok(path) = std::env::var("SUYORI_MAPPING_DATASET_FILE")
            && !path.trim().is_empty()
        {
            cfg.dataset_file = Some(PathBuf::from(path.trim()));
        }

        if let Ok(raw) = std::env::var("SUYORI_MAPPING_MAX_BATCH_SIZE")
            && !raw.trim().is_empty()
        {
            cfg.max_batch_size = raw.trim().parse::<u32>().map_err(|err| {
                MappingError::Config(format!(
                    "invalid SUYORI_MAPPING_MAX_BATCH_SIZE `{raw}`: {err}"
                ))
            })?;
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate structural invariants on the configuration.
    pub fn validate(&self) -> Result<(), MappingError> {
        if self.max_batch_size == 0 {
            return Err(MappingError::Config(
                "max_batch_size must be greater than zero".into(),
            ));
        }
        Ok(())
    }
}

/// Validate declarative configuration passed via `PluginService::ValidateConfig`.
pub fn validate_declarative_config(config: Option<&Struct>) -> ConfigValidation {
    let mut result = ConfigValidation::ok();
    let Some(cfg) = config else {
        return result;
    };

    if let Some(val) = cfg.fields.get("dataset_file") {
        match &val.kind {
            Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {}
            _ => {
                result = result.with_error("dataset_file must be a non-empty string");
            }
        }
    }

    if let Some(val) = cfg.fields.get("max_batch_size") {
        match &val.kind {
            Some(Kind::NumberValue(n)) if *n >= 1.0 && n.is_finite() => {}
            _ => {
                result = result.with_error("max_batch_size must be a positive number");
            }
        }
    }

    result
}
