//! Configuration types and environment loading for `suyori-plugin-mapping-ids`.

use std::path::{Path, PathBuf};

use suyori_contracts::buffa_types::google::protobuf::{Struct, value::Kind};
use suyori_plugin_sdk::ConfigValidation;

use crate::{MappingError, refresh};

/// Default maximum batch size accepted by `BatchResolveIds`.
pub const DEFAULT_MAX_BATCH_SIZE: u32 = 500;

/// Runtime configuration for the external-ID mapping plugin.
#[derive(Debug, Clone)]
pub struct MappingPluginConfig {
    /// Optional path to a local JSON dataset file (`SUYORI_MAPPING_DATASET_FILE`).
    pub dataset_file: Option<PathBuf>,
    /// Optional list of local JSON dataset files (`SUYORI_MAPPING_DATASET_PATHS` /
    /// `MAPPING_DATASET_PATHS`), merged in order alongside `dataset_file`.
    pub dataset_paths: Vec<PathBuf>,
    /// Optional public HTTPS URLs for Fribb or Suyori mapping datasets.
    pub dataset_urls: Vec<String>,
    /// Dedicated writable cache directory, required when URLs are configured.
    pub cache_dir: Option<PathBuf>,
    /// Time in seconds between dataset refresh passes.
    pub refresh_interval_secs: u64,
    /// Optional path to a JSON episode-offset rules file (`SUYORI_MAPPING_EPISODE_RULES_PATH` /
    /// `MAPPING_EPISODE_RULES_PATH`).
    pub episode_rules_path: Option<PathBuf>,
    /// Optional inline JSON dataset content (used when embedding or in tests).
    pub inline_json: Option<String>,
    /// Maximum number of source IDs accepted in a single `BatchResolveIds` request.
    pub max_batch_size: u32,
}

impl Default for MappingPluginConfig {
    fn default() -> Self {
        Self {
            dataset_file: None,
            dataset_paths: Vec::new(),
            dataset_urls: Vec::new(),
            cache_dir: None,
            refresh_interval_secs: 86_400,
            episode_rules_path: None,
            inline_json: None,
            max_batch_size: DEFAULT_MAX_BATCH_SIZE,
        }
    }
}

impl MappingPluginConfig {
    /// Load configuration from environment variables.
    pub fn from_env() -> Result<Self, MappingError> {
        let mut cfg = Self::default();

        if let Some(path) = env_non_empty(&["SUYORI_MAPPING_DATASET_FILE"]) {
            cfg.dataset_file = Some(PathBuf::from(path));
        }

        if let Some(raw_paths) =
            env_non_empty(&["SUYORI_MAPPING_DATASET_PATHS", "MAPPING_DATASET_PATHS"])
        {
            cfg.dataset_paths = parse_path_list(&raw_paths);
        }

        if let Some(raw) = env_non_empty(&["SUYORI_MAPPING_DATASET_URLS", "MAPPING_DATASET_URLS"]) {
            cfg.dataset_urls = parse_urls(&raw);
        }
        cfg.cache_dir =
            env_non_empty(&["SUYORI_MAPPING_CACHE_DIR", "MAPPING_CACHE_DIR"]).map(PathBuf::from);
        if let Some(raw) = env_non_empty(&[
            "SUYORI_MAPPING_REFRESH_INTERVAL_SECS",
            "MAPPING_REFRESH_INTERVAL_SECS",
        ]) {
            cfg.refresh_interval_secs = raw.parse().map_err(|_| {
                MappingError::Config(
                    "MAPPING_REFRESH_INTERVAL_SECS must be a positive integer".into(),
                )
            })?;
        }

        if let Some(rules_path) = env_non_empty(&[
            "SUYORI_MAPPING_EPISODE_RULES_PATH",
            "MAPPING_EPISODE_RULES_PATH",
        ]) {
            cfg.episode_rules_path = Some(PathBuf::from(rules_path));
        }

        if let Some(raw) = env_non_empty(&["SUYORI_MAPPING_MAX_BATCH_SIZE"]) {
            cfg.max_batch_size = raw.parse::<u32>().map_err(|err| {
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
        refresh::sources(self)?;
        Ok(())
    }

    /// Return all deduplicated configured dataset file paths (`dataset_file` + `dataset_paths`).
    pub fn configured_dataset_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(single) = &self.dataset_file {
            out.push(single.clone());
        }
        for path in &self.dataset_paths {
            if !out.contains(path) {
                out.push(path.clone());
            }
        }
        out
    }

    /// Whether at least one dataset file, inline JSON payload, or episode-rules file is configured.
    pub fn has_configured_sources(&self) -> bool {
        self.dataset_file.is_some()
            || !self.dataset_paths.is_empty()
            || !self.dataset_urls.is_empty()
            || self.episode_rules_path.is_some()
            || self.inline_json.is_some()
    }
}

/// Validate declarative configuration passed via `PluginService::ValidateConfig`.
pub fn validate_declarative_config(config: Option<&Struct>) -> ConfigValidation {
    validate_declarative_config_with_state(config, true, true)
}

/// Validate declarative configuration while also checking operational readiness against the
/// currently loaded dataset state.
pub fn validate_declarative_config_with_state(
    config: Option<&Struct>,
    has_loaded_mappings: bool,
    has_configured_sources: bool,
) -> ConfigValidation {
    let mut result = ConfigValidation::ok();
    let mut provided_source_path = false;

    if let Some(cfg) = config {
        let mut remote = MappingPluginConfig::default();
        if let Some(val) = cfg.fields.get("dataset_urls") {
            remote.dataset_urls = match &val.kind {
                Some(Kind::StringValue(text)) => parse_urls(text),
                Some(Kind::ListValue(list)) => list
                    .values
                    .iter()
                    .map(|item| match &item.kind {
                        Some(Kind::StringValue(url)) => url.trim().to_owned(),
                        _ => String::new(),
                    })
                    .collect(),
                _ => vec![String::new()],
            };
            provided_source_path = !remote.dataset_urls.is_empty();
        }
        if let Some(val) = cfg.fields.get("cache_dir") {
            match &val.kind {
                Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                    remote.cache_dir = Some(PathBuf::from(raw.trim()))
                }
                _ => result = result.with_error("cache_dir must be a non-empty path"),
            }
        }
        if let Some(val) = cfg.fields.get("refresh_interval_secs") {
            match val.kind {
                Some(Kind::NumberValue(n)) if n.fract() == 0.0 && n >= 1.0 => {
                    remote.refresh_interval_secs = n as u64
                }
                _ => result = result.with_error("refresh_interval_secs must be a positive integer"),
            }
        }
        if let Err(err) = remote.validate() {
            result = result.with_error(err.to_string());
        }

        if let Some(val) = cfg.fields.get("dataset_file") {
            match &val.kind {
                Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                    provided_source_path = true;
                    check_readable_file(Path::new(raw.trim()), "dataset_file", &mut result);
                }
                _ => {
                    result = result.with_error("dataset_file must be a non-empty string");
                }
            }
        }

        if let Some(val) = cfg.fields.get("dataset_paths") {
            match &val.kind {
                Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                    let paths = parse_path_list(raw);
                    if paths.is_empty() {
                        result = result.with_error("dataset_paths must contain at least one path");
                    } else {
                        provided_source_path = true;
                        for path in paths {
                            check_readable_file(&path, "dataset_paths", &mut result);
                        }
                    }
                }
                Some(Kind::ListValue(list)) => {
                    if list.values.is_empty() {
                        result = result.with_warning("dataset_paths is empty");
                    }
                    for item in &list.values {
                        match &item.kind {
                            Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                                provided_source_path = true;
                                check_readable_file(
                                    Path::new(raw.trim()),
                                    "dataset_paths",
                                    &mut result,
                                );
                            }
                            _ => {
                                result = result
                                    .with_error("dataset_paths entries must be non-empty strings");
                            }
                        }
                    }
                }
                _ => {
                    result = result
                        .with_error("dataset_paths must be a string or list of file path strings");
                }
            }
        }

        if let Some(val) = cfg.fields.get("episode_rules_path") {
            match &val.kind {
                Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                    provided_source_path = true;
                    check_readable_file(Path::new(raw.trim()), "episode_rules_path", &mut result);
                }
                _ => {
                    result = result.with_error("episode_rules_path must be a non-empty string");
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
    }

    if !provided_source_path && !has_loaded_mappings && !has_configured_sources {
        result = result.with_warning(
            "no mapping datasets configured; plugin has 0 mappings until datasets are provided",
        );
    }

    result
}

fn check_readable_file(path: &Path, field: &str, result: &mut ConfigValidation) {
    if !path.exists() {
        let updated = std::mem::replace(result, ConfigValidation::ok())
            .with_error(format!("{field} path `{}` does not exist", path.display()));
        *result = updated;
    } else if !path.is_file() {
        let updated = std::mem::replace(result, ConfigValidation::ok()).with_error(format!(
            "{field} path `{}` is not a regular file",
            path.display()
        ));
        *result = updated;
    }
}

fn env_non_empty(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Parse a comma-separated (or Unix `:`-separated) list of dataset file paths.
pub fn parse_path_list(raw: &str) -> Vec<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let sep = if trimmed.contains(',') {
        ','
    } else if trimmed.contains(':') && !Path::new(trimmed).exists() {
        ':'
    } else {
        ','
    };
    trimmed
        .split(sep)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn parse_urls(raw: &str) -> Vec<String> {
    raw.split(',').map(|part| part.trim().to_owned()).collect()
}
