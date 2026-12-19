//! Suyori v1 ConnectRPC external-ID mapping plugin (`mapping_ids`).
//!
//! Loads declarative JSON external-ID cross-mapping datasets—supporting both Fribb-style
//! `anime-lists` entries (including array/boolean/null fields) and native Suyori entries with
//! bidirectional `episode_rules`—while preserving strict `Anime`, `Show`, and `Movie` domain
//! separation and deterministic SHA-256 dataset revisions.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod config;
pub mod dataset;
mod refresh;
pub mod service;

use std::sync::Arc;

use suyori_contracts::connectrpc::Router;
use suyori_contracts::suyori::plugin::v1::MappingPluginServiceExt;
use suyori_plugin_sdk::{PluginServer, SdkError};
use thiserror::Error;

pub use config::{DEFAULT_MAX_BATCH_SIZE, MappingPluginConfig};
pub use dataset::{MappingDataset, NormalizedEpisodeRule, NormalizedMappingEntry};
pub use service::{MappingIdsPlugin, PLUGIN_ID};

/// Errors returned while configuring or running `suyori-plugin-mapping-ids`.
#[derive(Debug, Error)]
pub enum MappingError {
    /// Invalid runtime configuration.
    #[error("configuration error: {0}")]
    Config(String),
    /// Error from `suyori-plugin-sdk`.
    #[error(transparent)]
    Sdk(#[from] SdkError),
    /// Error reading or validating a JSON mapping dataset.
    #[error("dataset error: {0}")]
    Dataset(String),
    /// Invalid source external ID supplied in an RPC request.
    #[error("invalid source external ID: {0}")]
    InvalidSource(String),
}

/// Build a [`PluginServer`] with validated configuration and loaded dataset.
pub fn try_build_server(config: MappingPluginConfig) -> Result<PluginServer, MappingError> {
    let plugin = MappingIdsPlugin::try_new(config)?;
    Ok(PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router)))
}

/// Build a validated ConnectRPC [`Router`] exposing `PluginService` and `MappingPluginService`.
pub fn try_build_router(config: MappingPluginConfig) -> Result<Router, MappingError> {
    Ok(try_build_server(config)?.into_router())
}

/// Build a ConnectRPC [`Router`] mounting `PluginService` and `MappingPluginService` for
/// in-process hosts such as `plugin-runner`.
pub fn build_router(config: MappingPluginConfig) -> Router {
    let plugin = MappingIdsPlugin::new_infallible(config);
    PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router))
        .into_router()
}

/// Build a validated [`suyori_plugin_sdk::axum::Router`] serving `GET /healthz` alongside
/// `PluginService` and `MappingPluginService`.
pub fn try_build_axum_router(
    config: MappingPluginConfig,
) -> Result<suyori_plugin_sdk::axum::Router, MappingError> {
    Ok(try_build_server(config)?.into_axum_router())
}

/// Build an infallible [`suyori_plugin_sdk::axum::Router`] serving `GET /healthz` alongside
/// `PluginService` and `MappingPluginService` for multiplexed hosts.
pub fn build_axum_router(config: MappingPluginConfig) -> suyori_plugin_sdk::axum::Router {
    let plugin = MappingIdsPlugin::new_infallible(config);
    PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router))
        .into_axum_router()
}
