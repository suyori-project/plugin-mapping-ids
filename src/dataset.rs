//! Declarative JSON mapping dataset parser, domain-safe index, and SHA-256 revisioning.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::EpisodeOffsetRule;

use crate::MappingError;

/// Default canonical ID provider identifiers advertised in `GetMappingCapabilities`.
pub const DEFAULT_PROVIDERS: &[&str] =
    &["anidb", "anilist", "imdb", "kitsu", "mal", "tmdb", "tvdb"];

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum FlexibleId {
    Unsigned(u64),
    Signed(i64),
    Text(String),
}

impl FlexibleId {
    fn into_non_empty_string(self) -> Option<String> {
        let s = match self {
            Self::Unsigned(v) => v.to_string(),
            Self::Signed(v) if v >= 0 => v.to_string(),
            Self::Signed(_) => return None,
            Self::Text(t) => t.trim().to_owned(),
        };
        if s.is_empty() { None } else { Some(s) }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum DatasetDocument {
    Array(Vec<RawMappingEntry>),
    Wrapped {
        #[serde(default, alias = "mappings")]
        entries: Vec<RawMappingEntry>,
    },
}

#[derive(Debug, Clone, Deserialize)]
struct RawTargetExternalId {
    provider: String,
    #[serde(default)]
    domain: Option<String>,
    value: FlexibleId,
    #[serde(default)]
    confidence: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawEpisodeRule {
    #[serde(default)]
    target_external_id: Option<RawTargetExternalId>,
    #[serde(default)]
    target_provider: Option<String>,
    #[serde(default)]
    target_id: Option<FlexibleId>,
    #[serde(default)]
    target_domain: Option<String>,
    #[serde(default)]
    target_season: Option<u32>,
    #[serde(default = "default_episode_start")]
    source_episode_start: u32,
    #[serde(default)]
    source_episode_end: Option<u32>,
    #[serde(default)]
    episode_offset: i32,
}

fn default_episode_start() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
struct RawMappingEntry {
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    ids: BTreeMap<String, Option<FlexibleId>>,

    // Fribb-style anime-lists fields:
    #[serde(default)]
    anidb_id: Option<FlexibleId>,
    #[serde(default)]
    anilist_id: Option<FlexibleId>,
    #[serde(default)]
    mal_id: Option<FlexibleId>,
    #[serde(default)]
    kitsu_id: Option<FlexibleId>,
    #[serde(default)]
    thetvdb_id: Option<FlexibleId>,
    #[serde(default)]
    tvdb_id: Option<FlexibleId>,
    #[serde(default)]
    themoviedb_id: Option<FlexibleId>,
    #[serde(default)]
    tmdb_id: Option<FlexibleId>,
    #[serde(default)]
    imdb_id: Option<FlexibleId>,

    // Native Suyori episode offset rules:
    #[serde(default)]
    episode_rules: Vec<RawEpisodeRule>,
}

/// Canonical normalized episode offset rule stored in the in-memory mapping index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NormalizedEpisodeRule {
    /// Target external ID provider (e.g. `tvdb`).
    pub target_provider: String,
    /// Target external ID domain string (`anime`, `show`, `movie`).
    pub target_domain: String,
    /// Target external ID value.
    pub target_value: String,
    /// Target season number (if applicable).
    pub target_season: Option<u32>,
    /// Inclusive first source episode covered by this rule.
    pub source_episode_start: u32,
    /// Optional inclusive last source episode covered by this rule.
    pub source_episode_end: Option<u32>,
    /// Signed offset added to the source episode number.
    pub episode_offset: i32,
}

/// Canonical normalized mapping record belonging to one strict [`MediaDomain`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NormalizedMappingEntry {
    /// Canonical media domain name (`anime`, `show`, `movie`).
    pub domain: String,
    /// Canonical provider -> external ID value mapping.
    pub ids: BTreeMap<String, String>,
    /// Mapping confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Optional episode-offset rules attached to this mapping entry.
    pub episode_rules: Vec<NormalizedEpisodeRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum DomainKey {
    Anime,
    Show,
    Movie,
}

impl DomainKey {
    fn from_str(raw: &str) -> Result<Self, MappingError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anime" | "media_domain_anime" => Ok(Self::Anime),
            "show" | "tv" | "series" | "media_domain_show" => Ok(Self::Show),
            "movie" | "film" | "media_domain_movie" => Ok(Self::Movie),
            other => Err(MappingError::Dataset(format!(
                "unsupported media domain `{other}` (expected `anime`, `show`, or `movie`)"
            ))),
        }
    }

    fn from_proto(domain: EnumValue<MediaDomain>) -> Option<Self> {
        if domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME) {
            Some(Self::Anime)
        } else if domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW) {
            Some(Self::Show)
        } else if domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE) {
            Some(Self::Movie)
        } else {
            None
        }
    }

    fn to_proto(self) -> MediaDomain {
        match self {
            Self::Anime => MediaDomain::MEDIA_DOMAIN_ANIME,
            Self::Show => MediaDomain::MEDIA_DOMAIN_SHOW,
            Self::Movie => MediaDomain::MEDIA_DOMAIN_MOVIE,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Anime => "anime",
            Self::Show => "show",
            Self::Movie => "movie",
        }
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
        let raw = std::fs::read_to_string(path).map_err(|err| {
            MappingError::Dataset(format!(
                "failed to read mapping dataset `{}`: {err}",
                path.display()
            ))
        })?;
        Self::from_json_str(&raw)
    }

    /// Parse and index a JSON dataset string supporting both Fribb-style and native Suyori formats.
    pub fn from_json_str(raw: &str) -> Result<Self, MappingError> {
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

        Ok(Self::from_normalized(normalized))
    }

    fn from_normalized(mut entries: Vec<NormalizedMappingEntry>) -> Self {
        entries.sort_by(|a, b| {
            a.domain
                .cmp(&b.domain)
                .then_with(|| a.ids.cmp(&b.ids))
                .then_with(|| a.episode_rules.cmp(&b.episode_rules))
        });

        let mut index: HashMap<LookupKey, Vec<usize>> = HashMap::new();
        let mut provider_set: BTreeSet<String> =
            DEFAULT_PROVIDERS.iter().map(|p| (*p).to_owned()).collect();

        for (entry_idx, entry) in entries.iter().enumerate() {
            if let Ok(domain_key) = DomainKey::from_str(&entry.domain) {
                for (provider, value) in &entry.ids {
                    provider_set.insert(provider.clone());
                    index
                        .entry(LookupKey {
                            domain: domain_key,
                            provider: provider.clone(),
                            value: value.clone(),
                        })
                        .or_default()
                        .push(entry_idx);
                }
            }
            for rule in &entry.episode_rules {
                provider_set.insert(rule.target_provider.clone());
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

        let target_filter: Option<BTreeSet<String>> = if target_providers.is_empty() {
            None
        } else {
            Some(
                target_providers
                    .iter()
                    .map(|p| normalize_provider(p))
                    .filter(|p| !p.is_empty())
                    .collect(),
            )
        };

        let lookup = LookupKey {
            domain: domain_key,
            provider: norm_source_provider.clone(),
            value: source_value.to_owned(),
        };

        let Some(entry_indices) = self.index.get(&lookup) else {
            return Ok((Vec::new(), Vec::new()));
        };

        let mut resolved_map: BTreeMap<(String, String), f32> = BTreeMap::new();
        let mut rules_set: BTreeSet<NormalizedEpisodeRule> = BTreeSet::new();

        for &idx in entry_indices {
            let entry = &self.entries[idx];
            for (provider, value) in &entry.ids {
                if provider == &norm_source_provider && value == source_value {
                    continue;
                }
                if let Some(filter) = &target_filter
                    && !filter.contains(provider)
                {
                    continue;
                }
                resolved_map
                    .entry((provider.clone(), value.clone()))
                    .and_modify(|conf| *conf = conf.max(entry.confidence))
                    .or_insert(entry.confidence);
            }

            for rule in &entry.episode_rules {
                if let Some(filter) = &target_filter
                    && !filter.contains(&rule.target_provider)
                {
                    continue;
                }
                rules_set.insert(rule.clone());
            }
        }

        let resolved: Vec<ExternalId> = resolved_map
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

        let episode_rules: Vec<EpisodeOffsetRule> = rules_set
            .into_iter()
            .map(|rule| {
                let target_domain = DomainKey::from_str(&rule.target_domain)
                    .unwrap_or(domain_key)
                    .to_proto();
                EpisodeOffsetRule {
                    target_external_id: MessageField::some(ExternalId {
                        provider: rule.target_provider,
                        domain: EnumValue::from(target_domain),
                        value: rule.target_value,
                        confidence: 1.0,
                        source_plugin_id: source_plugin_id.to_owned(),
                        ..Default::default()
                    }),
                    target_season: rule.target_season,
                    source_episode_start: rule.source_episode_start,
                    source_episode_end: rule.source_episode_end,
                    episode_offset: rule.episode_offset,
                    ..Default::default()
                }
            })
            .collect();

        Ok((resolved, episode_rules))
    }
}

/// Normalize provider identifiers and common aliases (`thetvdb` -> `tvdb`, `themoviedb` -> `tmdb`).
pub fn normalize_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "thetvdb" | "thetvdb_id" | "tvdb_id" | "tvdb" => "tvdb".to_owned(),
        "themoviedb" | "themoviedb_id" | "tmdb_id" | "tmdb" => "tmdb".to_owned(),
        "anidb_id" | "anidb" => "anidb".to_owned(),
        "anilist_id" | "anilist" => "anilist".to_owned(),
        "mal_id" | "myanimelist" | "mal" => "mal".to_owned(),
        "kitsu_id" | "kitsu" => "kitsu".to_owned(),
        "imdb_id" | "imdb" => "imdb".to_owned(),
        other => other.to_owned(),
    }
}

fn normalize_entry(
    raw: RawMappingEntry,
    idx: usize,
) -> Result<Option<NormalizedMappingEntry>, MappingError> {
    let domain = match raw.domain.as_deref() {
        Some(d) => DomainKey::from_str(d)?,
        None => DomainKey::Anime,
    };

    let confidence = raw.confidence.unwrap_or(1.0).clamp(0.0, 1.0);
    let mut ids: BTreeMap<String, String> = BTreeMap::new();

    for (provider, opt_val) in raw.ids {
        let norm = normalize_provider(&provider);
        if norm.is_empty() {
            continue;
        }
        if let Some(val) = opt_val.and_then(FlexibleId::into_non_empty_string) {
            ids.insert(norm, val);
        }
    }

    let fribb_fields = [
        ("anidb", raw.anidb_id),
        ("anilist", raw.anilist_id),
        ("mal", raw.mal_id),
        ("kitsu", raw.kitsu_id),
        ("tvdb", raw.thetvdb_id.or(raw.tvdb_id)),
        ("tmdb", raw.themoviedb_id.or(raw.tmdb_id)),
        ("imdb", raw.imdb_id),
    ];
    for (provider, opt_val) in fribb_fields {
        if let Some(val) = opt_val.and_then(FlexibleId::into_non_empty_string) {
            ids.entry(provider.to_owned()).or_insert(val);
        }
    }

    if ids.is_empty() {
        return Ok(None);
    }

    let mut episode_rules = Vec::with_capacity(raw.episode_rules.len());
    for (rule_idx, raw_rule) in raw.episode_rules.into_iter().enumerate() {
        let (target_provider, target_domain, target_value) = if let Some(ext) =
            raw_rule.target_external_id
        {
            let provider = normalize_provider(&ext.provider);
            let value = ext.value.into_non_empty_string().ok_or_else(|| {
                MappingError::Dataset(format!(
                    "entry {idx} rule {rule_idx}: target_external_id.value must be non-empty"
                ))
            })?;
            let target_domain = match ext.domain.as_deref() {
                Some(d) => DomainKey::from_str(d)?,
                None => domain,
            };
            if target_domain != domain {
                return Err(MappingError::Dataset(format!(
                    "entry {idx} rule {rule_idx}: episode rule domain `{}` cannot cross entry domain `{}`",
                    target_domain.as_str(),
                    domain.as_str()
                )));
            }
            let _ = ext.confidence;
            (provider, target_domain, value)
        } else {
            let provider = raw_rule
                .target_provider
                .as_deref()
                .map(normalize_provider)
                .filter(|p| !p.is_empty())
                .ok_or_else(|| {
                    MappingError::Dataset(format!(
                        "entry {idx} rule {rule_idx}: missing target_external_id or target_provider"
                    ))
                })?;
            let value = raw_rule
                .target_id
                .and_then(FlexibleId::into_non_empty_string)
                .or_else(|| ids.get(&provider).cloned())
                .ok_or_else(|| {
                    MappingError::Dataset(format!(
                        "entry {idx} rule {rule_idx}: missing target_id for provider `{provider}`"
                    ))
                })?;
            let target_domain = match raw_rule.target_domain.as_deref() {
                Some(d) => DomainKey::from_str(d)?,
                None => domain,
            };
            if target_domain != domain {
                return Err(MappingError::Dataset(format!(
                    "entry {idx} rule {rule_idx}: episode rule domain `{}` cannot cross entry domain `{}`",
                    target_domain.as_str(),
                    domain.as_str()
                )));
            }
            (provider, target_domain, value)
        };

        if let Some(end) = raw_rule.source_episode_end
            && end < raw_rule.source_episode_start
        {
            return Err(MappingError::Dataset(format!(
                "entry {idx} rule {rule_idx}: source_episode_end ({end}) < source_episode_start ({})",
                raw_rule.source_episode_start
            )));
        }

        episode_rules.push(NormalizedEpisodeRule {
            target_provider,
            target_domain: target_domain.as_str().to_owned(),
            target_value,
            target_season: raw_rule.target_season,
            source_episode_start: raw_rule.source_episode_start,
            source_episode_end: raw_rule.source_episode_end,
            episode_offset: raw_rule.episode_offset,
        });
    }

    episode_rules.sort();
    episode_rules.dedup();

    Ok(Some(NormalizedMappingEntry {
        domain: domain.as_str().to_owned(),
        ids,
        confidence,
        episode_rules,
    }))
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
