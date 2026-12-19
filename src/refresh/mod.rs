//! Validated remote sources, restart-safe cache reads and periodic refresh.

mod cache;
mod fetch;
mod policy;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock, Weak};
use std::time::Duration;

use reqwest::Url;
use tokio::time::Instant;

use crate::{MappingDataset, MappingError, MappingPluginConfig};

const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct Source {
    pub url: Url,
    path: PathBuf,
    retry: Option<Instant>,
}

pub(crate) fn sources(config: &MappingPluginConfig) -> Result<Vec<Source>, MappingError> {
    if !(1..=31_536_000).contains(&config.refresh_interval_secs) {
        return Err(MappingError::Config(
            "refresh_interval_secs must be within 1..=31536000".into(),
        ));
    }
    if config.dataset_urls.len() > 8 {
        return Err(MappingError::Config(
            "at most eight dataset URLs are supported".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut sources = Vec::new();
    for raw in &config.dataset_urls {
        let url = policy::parse(raw)?;
        if !seen.insert(url.clone()) {
            return Err(MappingError::Config("duplicate dataset URL".into()));
        }
        let dir = config
            .cache_dir
            .as_deref()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or_else(|| MappingError::Config("cache_dir is required for dataset_urls".into()))?;
        if dir.exists() && !dir.is_dir() {
            return Err(MappingError::Config("cache_dir must be a directory".into()));
        }
        let path = cache::file(dir, &url);
        sources.push(Source {
            url,
            path,
            retry: None,
        });
    }
    Ok(sources)
}

#[derive(Debug, Clone)]
pub(crate) struct Snapshot {
    pub dataset: Arc<MappingDataset>,
    pub loaded: BTreeSet<PathBuf>,
}

impl Snapshot {
    pub fn load(config: &MappingPluginConfig) -> Result<Self, MappingError> {
        let mut loaded = BTreeSet::new();
        let mut bodies = Vec::new();
        for src in sources(config)? {
            if let Some(cached) = cache::read(&src.path) {
                bodies.push(cached.body);
                loaded.insert(src.path);
            }
        }
        let dataset = MappingDataset::with_cached_sources(
            &config.configured_dataset_paths(),
            config.inline_json.as_deref(),
            config.episode_rules_path.as_deref(),
            &bodies,
        )?;
        Ok(Self {
            dataset: Arc::new(dataset),
            loaded,
        })
    }

    pub fn install(self, state: &RwLock<Self>) -> Result<String, MappingError> {
        let revision = self.dataset.revision().to_owned();
        let old = {
            let mut lock = state.write().unwrap_or_else(PoisonError::into_inner);
            if (self.dataset.total_mappings() == 0 && lock.dataset.total_mappings() > 0)
                || !self.loaded.is_superset(&lock.loaded)
            {
                return Err(MappingError::Dataset(
                    "incomplete update, keeping previous dataset".into(),
                ));
            }
            std::mem::replace(&mut *lock, self)
        };
        // Large indexes are dropped only after releasing the write lock.
        drop(old);
        Ok(revision)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Task(Option<tokio::task::AbortHandle>);

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

pub(crate) fn start(
    config: &MappingPluginConfig,
    state: Weak<RwLock<Snapshot>>,
) -> Result<Task, MappingError> {
    let has_files =
        !config.configured_dataset_paths().is_empty() || config.episode_rules_path.is_some();
    if !has_files && config.dataset_urls.is_empty() {
        return Ok(Task::default());
    }
    let mut remote = sources(config)?;
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        if remote.is_empty() {
            return Ok(Task::default());
        }
        return Err(MappingError::Config(
            "remote refresh requires a Tokio runtime".into(),
        ));
    };
    let interval = Duration::from_secs(config.refresh_interval_secs);
    let cfg = config.clone();
    let task = handle.spawn(async move {
        if remote.is_empty() {
            tokio::time::sleep(interval).await;
        }
        let mut changed = false;
        loop {
            for source in &mut remote {
                if source
                    .retry
                    .is_some_and(|deadline| deadline > Instant::now())
                {
                    continue;
                }
                match fetch::refresh(source.path.clone(), source.url.clone()).await {
                    Ok(fetch::Outcome::Backoff(delay)) => {
                        source.retry = Some(Instant::now() + delay);
                        tracing::warn!(
                            "mapping refresh deferred by upstream; retaining last good cache"
                        );
                    }
                    Ok(fetch::Outcome::Replaced) => changed = true,
                    Ok(fetch::Outcome::Unchanged) => (),
                    Err(reason) => {
                        tracing::warn!(reason, "mapping refresh failed; retaining last good cache")
                    }
                }
            }
            // Do not rebuild a large index for a 304 or an identical SHA-256.
            if !has_files && !changed {
                tokio::time::sleep(interval).await;
                continue;
            }
            let fresh = cfg.clone();
            let update = tokio::task::spawn_blocking(move || Snapshot::load(&fresh)).await;
            let Some(active) = state.upgrade() else {
                return;
            };
            match update {
                Ok(Ok(snapshot)) => {
                    if snapshot.install(&active).is_err() {
                        tracing::warn!("incomplete mapping update; retaining active dataset");
                    } else {
                        changed = false;
                    }
                }
                _ => tracing::warn!("mapping reload failed; retaining active dataset"),
            }
            drop(active);
            tokio::time::sleep(interval).await;
        }
    });
    Ok(Task(Some(task.abort_handle())))
}
