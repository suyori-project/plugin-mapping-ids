//! Episode-offset rule normalization and bidirectional (forward + reverse) resolution.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::suyori::common::v1::ExternalId;
use suyori_contracts::suyori::plugin::v1::EpisodeOffsetRule;

use crate::MappingError;
use crate::dataset::fribb::{FlexibleId, normalize_provider};
use crate::dataset::{DomainKey, NormalizedMappingEntry};

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawTargetExternalId {
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) domain: Option<String>,
    pub(crate) value: FlexibleId,
    #[serde(default)]
    pub(crate) confidence: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawEpisodeRule {
    #[serde(default)]
    pub(crate) source_external_id: Option<RawTargetExternalId>,
    #[serde(default)]
    pub(crate) source_provider: Option<String>,
    #[serde(default)]
    pub(crate) source_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) domain: Option<String>,
    #[serde(default)]
    pub(crate) target_external_id: Option<RawTargetExternalId>,
    #[serde(default)]
    pub(crate) target_provider: Option<String>,
    #[serde(default)]
    pub(crate) target_id: Option<FlexibleId>,
    #[serde(default)]
    pub(crate) target_domain: Option<String>,
    #[serde(default)]
    pub(crate) target_season: Option<u32>,
    #[serde(default = "default_episode_start")]
    pub(crate) source_episode_start: u32,
    #[serde(default)]
    pub(crate) source_episode_end: Option<u32>,
    #[serde(default)]
    pub(crate) episode_offset: i32,
}

fn default_episode_start() -> u32 {
    1
}

/// Canonical normalized episode offset rule stored in the in-memory mapping index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NormalizedEpisodeRule {
    /// Optional source provider (`None` matches any non-target peer on the entry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_provider: Option<String>,
    /// Optional explicit source external ID value paired with `source_provider`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_value: Option<String>,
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

pub(crate) fn normalize_episode_rule(
    raw: RawEpisodeRule,
    entry_domain: DomainKey,
    entry_ids: &BTreeMap<String, String>,
    entry_idx: usize,
    rule_idx: usize,
) -> Result<NormalizedEpisodeRule, MappingError> {
    let ctx = format!("entry {entry_idx} rule {rule_idx}");
    let (source_provider, source_value) = if let Some(ext) = &raw.source_external_id {
        let (prov, _, val) = validate_raw_ext_id(ext, entry_domain, &ctx, "source_external_id")?;
        (Some(prov), Some(val))
    } else {
        let sp = raw
            .source_provider
            .as_deref()
            .map(normalize_provider)
            .filter(|p| !p.is_empty());
        let sv = match (&sp, &raw.source_id) {
            (_, Some(flex)) => flex.clone().into_first(),
            (Some(p), None) => entry_ids.get(p).cloned(),
            (None, None) => None,
        };
        (sp, sv)
    };

    let (target_provider, target_domain, target_value) = if let Some(ext) = &raw.target_external_id
    {
        validate_raw_ext_id(ext, entry_domain, &ctx, "target_external_id")?
    } else {
        let provider = raw
            .target_provider
            .as_deref()
            .map(normalize_provider)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                MappingError::Dataset(format!(
                    "{ctx}: missing target_external_id or target_provider"
                ))
            })?;
        let value = raw
            .target_id
            .clone()
            .and_then(FlexibleId::into_first)
            .or_else(|| entry_ids.get(&provider).cloned())
            .ok_or_else(|| {
                MappingError::Dataset(format!(
                    "{ctx}: missing target_id for provider `{provider}`"
                ))
            })?;
        let target_domain = check_same_domain(raw.target_domain.as_deref(), entry_domain, &ctx)?;
        (provider, target_domain, value)
    };

    if source_provider.as_deref() == Some(target_provider.as_str()) {
        return Err(MappingError::Dataset(format!(
            "{ctx}: episode rule cannot self-target provider `{target_provider}`"
        )));
    }
    if let Some(end) = raw.source_episode_end
        && end < raw.source_episode_start
    {
        return Err(MappingError::Dataset(format!(
            "{ctx}: source_episode_end ({end}) < source_episode_start ({})",
            raw.source_episode_start
        )));
    }

    Ok(NormalizedEpisodeRule {
        source_provider,
        source_value,
        target_provider,
        target_domain: target_domain.as_str().to_owned(),
        target_value,
        target_season: raw.target_season,
        source_episode_start: raw.source_episode_start,
        source_episode_end: raw.source_episode_end,
        episode_offset: raw.episode_offset,
    })
}

fn validate_raw_ext_id(
    ext: &RawTargetExternalId,
    entry_domain: DomainKey,
    ctx: &str,
    field: &str,
) -> Result<(String, DomainKey, String), MappingError> {
    let provider = normalize_provider(&ext.provider);
    if provider.is_empty() {
        return Err(MappingError::Dataset(format!(
            "{ctx}: {field}.provider must be non-empty"
        )));
    }
    let value =
        ext.value.clone().into_first().ok_or_else(|| {
            MappingError::Dataset(format!("{ctx}: {field}.value must be non-empty"))
        })?;
    let dom = check_same_domain(ext.domain.as_deref(), entry_domain, ctx)?;
    let _ = ext.confidence;
    Ok((provider, dom, value))
}

fn check_same_domain(
    raw: Option<&str>,
    entry_domain: DomainKey,
    ctx: &str,
) -> Result<DomainKey, MappingError> {
    let dom = match raw {
        Some(d) => DomainKey::from_str(d)?,
        None => entry_domain,
    };
    if dom != entry_domain {
        return Err(MappingError::Dataset(format!(
            "{ctx}: episode rule domain `{}` cannot cross entry domain `{}`",
            dom.as_str(),
            entry_domain.as_str()
        )));
    }
    Ok(dom)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ResolvedRuleKey {
    pub(crate) target_provider: String,
    pub(crate) target_domain: String,
    pub(crate) target_value: String,
    pub(crate) target_season: Option<u32>,
    pub(crate) source_episode_start: u32,
    pub(crate) source_episode_end: Option<u32>,
    pub(crate) episode_offset: i32,
}

impl ResolvedRuleKey {
    fn from_rule(rule: &NormalizedEpisodeRule) -> Self {
        Self {
            target_provider: rule.target_provider.clone(),
            target_domain: rule.target_domain.clone(),
            target_value: rule.target_value.clone(),
            target_season: rule.target_season,
            source_episode_start: rule.source_episode_start,
            source_episode_end: rule.source_episode_end,
            episode_offset: rule.episode_offset,
        }
    }

    pub(crate) fn into_proto(
        self,
        fallback_domain: DomainKey,
        source_plugin_id: &str,
    ) -> EpisodeOffsetRule {
        let target_domain = DomainKey::from_str(&self.target_domain)
            .unwrap_or(fallback_domain)
            .to_proto();
        EpisodeOffsetRule {
            target_external_id: MessageField::some(ExternalId {
                provider: self.target_provider,
                domain: EnumValue::from(target_domain),
                value: self.target_value,
                confidence: 1.0,
                source_plugin_id: source_plugin_id.to_owned(),
                ..Default::default()
            }),
            target_season: self.target_season,
            source_episode_start: self.source_episode_start,
            source_episode_end: self.source_episode_end,
            episode_offset: self.episode_offset,
            ..Default::default()
        }
    }
}

/// Collect forward and reverse episode-offset rules applicable to `(norm_source_provider, source_value)`
/// without ever emitting self-targeting rules.
pub(crate) fn collect_resolved_rules(
    entry: &NormalizedMappingEntry,
    norm_source_provider: &str,
    source_value: &str,
    target_filter: Option<&BTreeSet<String>>,
    out: &mut BTreeSet<ResolvedRuleKey>,
) {
    let allowed = |p: &str| target_filter.is_none_or(|set| set.contains(p));
    for rule in &entry.episode_rules {
        if norm_source_provider != rule.target_provider {
            let source_matches = match (&rule.source_provider, &rule.source_value) {
                (Some(sp), Some(sv)) => sp == norm_source_provider && sv == source_value,
                (Some(sp), None) => sp == norm_source_provider,
                (None, _) => true,
            };
            if source_matches && allowed(&rule.target_provider) {
                out.insert(ResolvedRuleKey::from_rule(rule));
            }
            continue;
        }

        if source_value != rule.target_value {
            continue;
        }
        let Some((rev_start, rev_end, rev_offset)) = invert_episode_range(rule) else {
            continue;
        };
        let peers: Vec<(&str, &str)> = match &rule.source_provider {
            Some(peer) => match &rule.source_value {
                Some(v) => vec![(peer.as_str(), v.as_str())],
                None => entry
                    .values_for_provider(peer)
                    .into_iter()
                    .map(|v| (peer.as_str(), v))
                    .collect(),
            },
            None => entry.all_provider_values(),
        };
        for (peer_provider, peer_value) in peers {
            if peer_provider != norm_source_provider && allowed(peer_provider) {
                out.insert(ResolvedRuleKey {
                    target_provider: peer_provider.to_owned(),
                    target_domain: rule.target_domain.clone(),
                    target_value: peer_value.to_owned(),
                    target_season: None,
                    source_episode_start: rev_start,
                    source_episode_end: rev_end,
                    episode_offset: rev_offset,
                });
            }
        }
    }
}

fn invert_episode_range(rule: &NormalizedEpisodeRule) -> Option<(u32, Option<u32>, i32)> {
    let rev_offset = rule.episode_offset.checked_neg()?;
    let rev_start = u32::try_from(
        (i64::from(rule.source_episode_start) + i64::from(rule.episode_offset)).max(1),
    )
    .ok()?;
    let rev_end = match rule.source_episode_end {
        Some(end) => {
            let end_i64 = i64::from(end) + i64::from(rule.episode_offset);
            (end_i64 >= i64::from(rev_start))
                .then(|| u32::try_from(end_i64).ok())
                .flatten()
                .map(Some)?
        }
        None => None,
    };
    Some((rev_start, rev_end, rev_offset))
}
