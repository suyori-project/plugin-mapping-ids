//! Live Fribb schema records selected from commit e16607d1ebd757222d8368ff7b91bbfb4c03945a.

use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::EpisodeOffsetRule;
use suyori_plugin_mapping_ids::{MappingDataset, PLUGIN_ID};

fn lookup(provider: &str, value: &str) -> (Vec<ExternalId>, Vec<EpisodeOffsetRule>) {
    let source = ExternalId {
        provider: provider.to_owned(),
        value: value.to_owned(),
        domain: MediaDomain::MEDIA_DOMAIN_ANIME.into(),
        ..Default::default()
    };
    MappingDataset::from_json_str(include_str!("fixtures/fribb.json"))
        .expect("Fribb rows")
        .resolve(&source, &[], PLUGIN_ID)
        .expect("resolve")
}

#[test]
fn five_way_mapping_uses_nested_tmdb_and_never_changes_domain() {
    let aliases = [
        ("anilist", "154587"),
        ("anidb", "17617"),
        ("mal", "52991"),
        ("tmdb", "209867"),
        ("tvdb", "424536"),
    ];
    for (source, id) in aliases {
        let (ids, _) = lookup(source, id);
        assert!(
            ids.iter()
                .all(|item| item.domain == MediaDomain::MEDIA_DOMAIN_ANIME)
        );
        for (target, target_id) in aliases {
            let found = ids
                .iter()
                .any(|item| item.provider == target && item.value == target_id);
            assert_eq!(found, source != target, "{source} to {target}");
        }
    }
}

#[test]
fn anime_films_keep_all_nested_movie_ids_and_reverse_mappings() {
    let (ids, _) = lookup("anidb", "7439");
    for movie in ["73529", "73530", "122662"] {
        assert!(
            ids.iter()
                .any(|id| id.provider == "tmdb" && id.value == movie)
        );
        let (rev, _) = lookup("tmdb", movie);
        assert!(
            rev.iter()
                .any(|id| id.provider == "anidb" && id.value == "7439")
        );
    }
    let (ids, _) = lookup("tmdb", "128");
    assert!(
        ids.iter()
            .any(|id| id.provider == "mal" && id.value == "164")
    );
}

#[test]
fn season_zero_and_episode_offsets_are_bidirectional() {
    let (_, rules) = lookup("mal", "3269");
    for (target, id) in [("tvdb", "79099"), ("tmdb", "8864")] {
        assert!(rules.iter().any(|rule| {
            let dst = &rule.target_external_id;
            dst.provider == target
                && dst.value == id
                && rule.target_season == Some(0)
                && rule.episode_offset == 11
                && rule.source_episode_start == 1
        }));
        let (_, reverse) = lookup(target, id);
        assert!(reverse.iter().any(|rule| {
            let dst = &rule.target_external_id;
            dst.provider == "mal"
                && dst.value == "3269"
                && rule.episode_offset == -11
                && rule.source_episode_start == 12
        }));
        assert!(
            !reverse
                .iter()
                .any(|r| matches!(r.target_external_id.provider.as_str(), "tmdb" | "tvdb"))
        );
    }
}
