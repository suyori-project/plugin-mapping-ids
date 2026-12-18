//! Declarative JSON mapping dataset parser, domain-safe index, and SHA-256 revisioning.

mod domain;
pub mod fribb;
pub mod offsets;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use suyori_contracts::buffa::EnumValue;
use suyori_contracts::suyori::common::v1::ExternalId;
use suyori_contracts::suyori::plugin::v1::EpisodeOffsetRule;

use crate::MappingError;
pub(crate) use crate::dataset::domain::DomainKey;
use crate::dataset::fribb::{DatasetDocument, normalize_entry, parse_standalone_episode_rules};
use crate::dataset::offsets::{ResolvedRuleKey, collect_resolved_rules};

pub use fribb::normalize_provider;
pub use offsets::NormalizedEpisodeRule;

/// Default canonical ID provider identifiers advertised in `GetMappingCapabilities`.
pub const DEFAULT_PROVIDERS: &[&str] =
    &["anidb", "anilist", "imdb", "kitsu", "mal", "tmdb", "tvdb"];

/// Canonical normalized mapping record belonging to one strict [`MediaDomain`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NormalizedMappingEntry {
    /// Canonical media domain name (`anime`, `show`, `movie`).
    pub domain: String,
    /// Primary canonical provider -> external ID value mapping.
    pub ids: BTreeMap<String, String>,
    /// Additional external ID values for providers with multi-valued fields (e.g., array `imdb_id`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub alternate_ids: BTreeMap<String, Vec<String>>,
    /// Mapping confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Optional episode-offset rules attached to this mapping entry.
    pub episode_rules: Vec<NormalizedEpisodeRule>,
}

impl NormalizedMappingEntry {
    /// Return every `(provider, value)` pair on this entry, including multi-valued alternates.
    pub fn all_provider_values(&self) -> Vec<(&str, &str)> {
        let mut pairs = Vec::with_capacity(self.ids.len());
        for (provider, value) in &self.ids {
            pairs.push((provider.as_str(), value.as_str()));
            if let Some(alts) = self.alternate_ids.get(provider) {
                pairs.extend(alts.iter().map(|alt| (provider.as_str(), alt.as_str())));
            }
        }
        pairs
    }

    /// Return all values stored for `provider` (primary followed by alternates).
    pub fn values_for_provider(&self, provider: &str) -> Vec<&str> {
        let mut values = self
            .ids
            .get(provider)
            .map(|p| vec![p.as_str()])
            .unwrap_or_default();
        if let Some(alts) = self.alternate_ids.get(provider) {
            values.extend(alts.iter().map(String::as_str));
        }
        values
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LookupKey {
    domain: DomainKey,
    provider: String,
    value: String,
}

/// Indexed declarative mapping dataset with deterministic SHA-256 revision tracking.
#[derive(Debug, Clone)]
pub struct MappingDataset {
    entries: Vec<NormalizedMappingEntry>,
    index: HashMap<LookupKey, Vec<usize>>,
    providers: Vec<String>,
    revision: String,
}

impl MappingDataset {
    /// Construct an empty default mapping dataset with a deterministic SHA-256 revision.
    pub fn empty() -> Self {
        Self::from_normalized(Vec::new())
    }

    /// Load and index a JSON dataset file from disk.
    pub fn from_file(path: &Path) -> Result<Self, MappingError> {
        Ok(Self::from_normalized(parse_dataset_file(path)?))
    }

    /// Load and merge multiple dataset files, optional inline JSON, and an optional standalone
    /// episode-rules file into a single deterministically revisioned index.
    pub fn from_sources(
        dataset_paths: &[PathBuf],
        inline_json: Option<&str>,
        episode_rules_path: Option<&Path>,
    ) -> Result<Self, MappingError> {
        Self::with_cached_sources(dataset_paths, inline_json, episode_rules_path, &[])
    }

    pub(crate) fn with_cached_sources(
        dataset_paths: &[PathBuf],
        inline_json: Option<&str>,
        episode_rules_path: Option<&Path>,
        cached: &[String],
    ) -> Result<Self, MappingError> {
        let mut entries = Vec::new();
        for raw in cached {
            entries.extend(parse_dataset_str(raw)?);
        }
        for path in dataset_paths {
            entries.extend(parse_dataset_file(path)?);
        }
        if let Some(json) = inline_json {
            entries.extend(parse_dataset_str(json)?);
        }
        if let Some(rules_path) = episode_rules_path {
            let raw = std::fs::read_to_string(rules_path).map_err(|err| {
                MappingError::Dataset(format!(
                    "failed to read episode rules file `{}`: {err}",
                    rules_path.display()
                ))
            })?;
            match parse_standalone_episode_rules(&raw) {
                Ok(standalone) => entries.extend(standalone),
                Err(standalone_err) => match parse_dataset_str(&raw) {
                    Ok(dataset_entries) => entries.extend(dataset_entries),
                    Err(_) => return Err(standalone_err),
                },
            }
        }
        Ok(Self::from_normalized(entries))
    }

    /// Parse and index a JSON dataset string supporting both Fribb-style and native Suyori formats.
    pub fn from_json_str(raw: &str) -> Result<Self, MappingError> {
        Ok(Self::from_normalized(parse_dataset_str(raw)?))
    }

    fn from_normalized(mut entries: Vec<NormalizedMappingEntry>) -> Self {
        entries.sort_by(|a, b| {
            a.domain
                .cmp(&b.domain)
                .then_with(|| a.ids.cmp(&b.ids))
                .then_with(|| a.alternate_ids.cmp(&b.alternate_ids))
                .then_with(|| a.episode_rules.cmp(&b.episode_rules))
        });

        let mut index: HashMap<LookupKey, Vec<usize>> = HashMap::new();
        let mut provider_set: BTreeSet<String> =
            DEFAULT_PROVIDERS.iter().map(|p| (*p).to_owned()).collect();

        for (entry_idx, entry) in entries.iter().enumerate() {
            if let Ok(domain_key) = DomainKey::from_str(&entry.domain) {
                for (provider, value) in entry.all_provider_values() {
                    provider_set.insert(provider.to_owned());
                    index
                        .entry(LookupKey {
                            domain: domain_key,
                            provider: provider.to_owned(),
                            value: value.to_owned(),
                        })
                        .or_default()
                        .push(entry_idx);
                }
            }
            for rule in &entry.episode_rules {
                provider_set.insert(rule.target_provider.clone());
                if let Some(src) = &rule.source_provider {
                    provider_set.insert(src.clone());
                }
            }
        }

        let revision = compute_dataset_revision(&entries);
        Self {
            entries,
            index,
            providers: provider_set.into_iter().collect(),
            revision,
        }
    }

    /// Deterministic SHA-256 dataset revision (`sha256:<hex>`).
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Total number of normalized mapping entries loaded.
    pub fn total_mappings(&self) -> u64 {
        u64::try_from(self.entries.len()).unwrap_or(u64::MAX)
    }

    /// Sorted list of canonical provider names supported by this dataset.
    pub fn providers(&self) -> &[String] {
        &self.providers
    }

    /// Resolve cross-mapped external IDs and episode-offset rules for `source` within its strict
    /// [`MediaDomain`].
    pub fn resolve(
        &self,
        source: &ExternalId,
        target_providers: &[String],
        source_plugin_id: &str,
    ) -> Result<(Vec<ExternalId>, Vec<EpisodeOffsetRule>), MappingError> {
        let domain_key = DomainKey::from_proto(source.domain).ok_or_else(|| {
            MappingError::InvalidSource(
                "source external_id must specify ANIME, SHOW, or MOVIE domain".into(),
            )
        })?;
        let norm_source_provider = normalize_provider(&source.provider);
        if norm_source_provider.is_empty() {
            return Err(MappingError::InvalidSource(
                "source external_id.provider must not be empty".into(),
            ));
        }
        let source_value = source.value.trim();
        if source_value.is_empty() {
            return Err(MappingError::InvalidSource(
                "source external_id.value must not be empty".into(),
            ));
        }

        let target_filter: Option<BTreeSet<String>> = (!target_providers.is_empty()).then(|| {
            target_providers
                .iter()
                .map(|p| normalize_provider(p))
                .filter(|p| !p.is_empty())
                .collect()
        });

        let lookup = LookupKey {
            domain: domain_key,
            provider: norm_source_provider.clone(),
            value: source_value.to_owned(),
        };
        let Some(entry_indices) = self.index.get(&lookup) else {
            return Ok((Vec::new(), Vec::new()));
        };

        let mut resolved_map: BTreeMap<(String, String), f32> = BTreeMap::new();
        let mut rules_set: BTreeSet<ResolvedRuleKey> = BTreeSet::new();

        for &idx in entry_indices {
            let entry = &self.entries[idx];
            for (provider, value) in entry.all_provider_values() {
                if (provider == norm_source_provider && value == source_value)
                    || target_filter
                        .as_ref()
                        .is_some_and(|f| !f.contains(provider))
                {
                    continue;
                }
                resolved_map
                    .entry((provider.to_owned(), value.to_owned()))
                    .and_modify(|conf| *conf = conf.max(entry.confidence))
                    .or_insert(entry.confidence);
            }
            collect_resolved_rules(
                entry,
                &norm_source_provider,
                source_value,
                target_filter.as_ref(),
                &mut rules_set,
            );
        }

        let resolved = resolved_map
            .into_iter()
            .map(|((provider, value), confidence)| ExternalId {
                provider,
                domain: EnumValue::from(domain_key.to_proto()),
                value,
                confidence,
                source_plugin_id: source_plugin_id.to_owned(),
                ..Default::default()
            })
            .collect();
        let episode_rules = rules_set
            .into_iter()
            .map(|rule| rule.into_proto(domain_key, source_plugin_id))
            .collect();
        Ok((resolved, episode_rules))
    }
}

fn parse_dataset_file(path: &Path) -> Result<Vec<NormalizedMappingEntry>, MappingError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        MappingError::Dataset(format!(
            "failed to read mapping dataset `{}`: {err}",
            path.display()
        ))
    })?;
    parse_dataset_str(&raw)
}

pub(crate) fn parse_dataset_str(raw: &str) -> Result<Vec<NormalizedMappingEntry>, MappingError> {
    let doc: DatasetDocument = serde_json::from_str(raw)
        .map_err(|err| MappingError::Dataset(format!("invalid JSON mapping dataset: {err}")))?;
    let raw_entries = match doc {
        DatasetDocument::Array(entries) => entries,
        DatasetDocument::Wrapped { entries } => entries,
    };
    let mut normalized = Vec::with_capacity(raw_entries.len());
    for (idx, raw_entry) in raw_entries.into_iter().enumerate() {
        if let Some(entry) = normalize_entry(raw_entry, idx)? {
            normalized.push(entry);
        }
    }
    Ok(normalized)
}

fn compute_dataset_revision(entries: &[NormalizedMappingEntry]) -> String {
    let mut hasher = Sha256::new();
    match serde_json::to_vec(entries) {
        Ok(canonical_bytes) => hasher.update(&canonical_bytes),
        Err(_) => hasher.update(b"[]"),
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(7 + digest.len() * 2);
    hex.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}
