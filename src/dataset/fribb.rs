//! Fribb `anime-lists` JSON deserializer and flexible external-ID extraction.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::MappingError;
use crate::dataset::offsets::{RawEpisodeRule, normalize_episode_rule};
use crate::dataset::{DomainKey, NormalizedMappingEntry};

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum StandaloneEpisodeRulesDoc {
    Array(Vec<RawEpisodeRule>),
    Wrapped {
        #[serde(default, alias = "rules")]
        episode_rules: Vec<RawEpisodeRule>,
    },
}

/// Convert a standalone episode-rules JSON file (array of rules or `{"episode_rules": [...]}`)
/// into normalized mapping entries with indexed source and target IDs.
pub(crate) fn parse_standalone_episode_rules(
    raw: &str,
) -> Result<Vec<NormalizedMappingEntry>, MappingError> {
    let doc: StandaloneEpisodeRulesDoc = serde_json::from_str(raw).map_err(|err| {
        MappingError::Dataset(format!("invalid standalone episode rules JSON: {err}"))
    })?;
    let raw_rules = match doc {
        StandaloneEpisodeRulesDoc::Array(rules) => rules,
        StandaloneEpisodeRulesDoc::Wrapped { episode_rules } => episode_rules,
    };

    let mut entries = Vec::with_capacity(raw_rules.len());
    for (idx, raw_rule) in raw_rules.into_iter().enumerate() {
        let domain = match raw_rule.domain.as_deref() {
            Some(d) => DomainKey::from_str(d)?,
            None => DomainKey::Anime,
        };
        let rule = normalize_episode_rule(raw_rule, domain, &BTreeMap::new(), idx, 0)?;
        let (Some(src_prov), Some(src_val)) =
            (rule.source_provider.clone(), rule.source_value.clone())
        else {
            return Err(MappingError::Dataset(format!(
                "standalone episode rule {idx}: source_provider and source_id are required"
            )));
        };

        let mut ids = BTreeMap::new();
        ids.insert(src_prov, src_val);
        ids.insert(rule.target_provider.clone(), rule.target_value.clone());
        entries.push(NormalizedMappingEntry {
            domain: domain.as_str().to_owned(),
            ids,
            alternate_ids: BTreeMap::new(),
            confidence: 1.0,
            episode_rules: vec![rule],
        });
    }
    Ok(entries)
}

/// Flexible JSON external-ID field accepting strings, non-negative integers, or arrays of
/// strings/integers while gracefully ignoring `null`, booleans (`false`/`true`), empty strings,
/// and other non-ID sentinel values found in real Fribb `anime-list-full.json` releases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlexibleId(Vec<String>);

impl FlexibleId {
    /// Consume and return all valid non-empty deduplicated ID values in order.
    pub(crate) fn into_values(self) -> Vec<String> {
        self.0
    }

    /// Consume and return the first valid non-empty ID value, if any.
    pub(crate) fn into_first(self) -> Option<String> {
        self.0.into_iter().next()
    }

    fn from_json_value(value: Value) -> Self {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect_values(value, &mut out, &mut seen);
        Self(out)
    }
}

fn collect_values(value: Value, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    match value {
        Value::Null | Value::Bool(_) | Value::Object(_) => {}
        Value::Number(num) => {
            let formatted = num
                .as_u64()
                .map(|u| u.to_string())
                .or_else(|| num.as_i64().filter(|i| *i >= 0).map(|i| i.to_string()));
            if let Some(s) = formatted
                && seen.insert(s.clone())
            {
                out.push(s);
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_values(item, out, seen);
            }
        }
    }
}

impl<'de> Deserialize<'de> for FlexibleId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(Self::from_json_value(value))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum DatasetDocument {
    Array(Vec<RawMappingEntry>),
    Wrapped {
        #[serde(default, alias = "mappings")]
        entries: Vec<RawMappingEntry>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawMappingEntry {
    #[serde(default)]
    pub(crate) domain: Option<String>,
    #[serde(default)]
    pub(crate) confidence: Option<f32>,
    #[serde(default)]
    pub(crate) ids: BTreeMap<String, Option<FlexibleId>>,

    // Fribb-style anime-lists fields:
    #[serde(default)]
    pub(crate) anidb_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) anilist_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) mal_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) kitsu_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) thetvdb_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) tvdb_id: Option<FlexibleId>,
    #[serde(default, deserialize_with = "tmdb_ids")]
    pub(crate) themoviedb_id: Option<FlexibleId>,
    #[serde(default)]
    season: BTreeMap<String, u32>,
    #[serde(default)]
    episode_offset: BTreeMap<String, i32>,
    #[serde(default)]
    pub(crate) tmdb_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) imdb_id: Option<FlexibleId>,

    // Native Suyori episode offset rules:
    #[serde(default)]
    pub(crate) episode_rules: Vec<RawEpisodeRule>,
}

// Fribb uses {"tv": 123} or {"movie": [123, 456]}. The key describes
// TMDB's catalog, never the Suyori domain of the source entry.
fn tmdb_ids<'de, D: Deserializer<'de>>(de: D) -> Result<Option<FlexibleId>, D::Error> {
    let value = match Value::deserialize(de)? {
        Value::Object(mut object) => Value::Array(
            ["tv", "movie"]
                .into_iter()
                .filter_map(|key| object.remove(key))
                .collect(),
        ),
        other => other,
    };
    Ok(Some(FlexibleId::from_json_value(value)))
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

pub(crate) fn normalize_entry(
    raw: RawMappingEntry,
    idx: usize,
) -> Result<Option<NormalizedMappingEntry>, MappingError> {
    let domain = match raw.domain.as_deref() {
        Some(d) => DomainKey::from_str(d)?,
        None => DomainKey::Anime,
    };

    let confidence = raw.confidence.unwrap_or(1.0).clamp(0.0, 1.0);
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut alternate_ids: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (provider, opt_val) in raw.ids {
        let norm = normalize_provider(&provider);
        if norm.is_empty() {
            continue;
        }
        if let Some(flex) = opt_val {
            record_provider_values(&mut ids, &mut alternate_ids, &norm, flex.into_values());
        }
    }

    let fribb_fields = [
        ("anidb", vec![raw.anidb_id]),
        ("anilist", vec![raw.anilist_id]),
        ("mal", vec![raw.mal_id]),
        ("kitsu", vec![raw.kitsu_id]),
        ("tvdb", vec![raw.thetvdb_id, raw.tvdb_id]),
        ("tmdb", vec![raw.themoviedb_id, raw.tmdb_id]),
        ("imdb", vec![raw.imdb_id]),
    ];
    for (provider, candidates) in fribb_fields {
        for opt_flex in candidates.into_iter().flatten() {
            record_provider_values(
                &mut ids,
                &mut alternate_ids,
                provider,
                opt_flex.into_values(),
            );
        }
    }

    if ids.is_empty() {
        return Ok(None);
    }

    let mut episode_rules = Vec::with_capacity(raw.episode_rules.len());
    for (rule_idx, raw_rule) in raw.episode_rules.into_iter().enumerate() {
        episode_rules.push(normalize_episode_rule(
            raw_rule, domain, &ids, idx, rule_idx,
        )?);
    }

    if domain == DomainKey::Anime {
        for provider in ["tvdb", "tmdb"] {
            let season = raw.season.get(provider).copied();
            let offset = raw.episode_offset.get(provider).copied();
            if season.is_none() && offset.is_none() {
                continue;
            }
            let Some(target) = ids.get(provider) else {
                continue;
            };
            // Offsets convert entry-based episode numbers to season-based numbers.
            // Do not apply them from one season-based catalog to another.
            for source in ["anidb", "anilist", "mal", "kitsu"] {
                if let Some(id) = ids.get(source) {
                    episode_rules.push(super::NormalizedEpisodeRule {
                        source_provider: Some(source.into()),
                        source_value: Some(id.clone()),
                        target_provider: provider.into(),
                        target_value: target.clone(),
                        target_domain: domain.as_str().into(),
                        target_season: season,
                        source_episode_start: 1,
                        source_episode_end: None,
                        episode_offset: offset.unwrap_or(0),
                    });
                }
            }
        }
    }
    // A row containing only one catalog ID cannot resolve to another
    // provider. Do not count those rows as usable mappings in health.
    if ids.len() < 2 && episode_rules.is_empty() {
        return Ok(None);
    }
    episode_rules.sort();
    episode_rules.dedup();

    Ok(Some(NormalizedMappingEntry {
        domain: domain.as_str().to_owned(),
        ids,
        alternate_ids,
        confidence,
        episode_rules,
    }))
}

fn record_provider_values(
    ids: &mut BTreeMap<String, String>,
    alternate_ids: &mut BTreeMap<String, Vec<String>>,
    provider: &str,
    values: Vec<String>,
) {
    for val in values {
        if let Some(primary) = ids.get(provider) {
            if primary != &val {
                let alts = alternate_ids.entry(provider.to_owned()).or_default();
                if !alts.contains(&val) {
                    alts.push(val);
                }
            }
        } else {
            ids.insert(provider.to_owned(), val);
        }
    }
}
