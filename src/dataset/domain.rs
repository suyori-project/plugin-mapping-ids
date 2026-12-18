//! Strict media-domain keys preventing cross-domain ID leakage (`Anime`, `Show`, `Movie`).

use suyori_contracts::buffa::EnumValue;
use suyori_contracts::suyori::common::v1::MediaDomain;

use crate::MappingError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum DomainKey {
    Anime,
    Show,
    Movie,
}

impl DomainKey {
    pub(crate) fn from_str(raw: &str) -> Result<Self, MappingError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anime" | "media_domain_anime" => Ok(Self::Anime),
            "show" | "tv" | "series" | "media_domain_show" => Ok(Self::Show),
            "movie" | "film" | "media_domain_movie" => Ok(Self::Movie),
            other => Err(MappingError::Dataset(format!(
                "unsupported media domain `{other}` (expected `anime`, `show`, or `movie`)"
            ))),
        }
    }

    pub(crate) fn from_proto(domain: EnumValue<MediaDomain>) -> Option<Self> {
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

    pub(crate) fn to_proto(self) -> MediaDomain {
        match self {
            Self::Anime => MediaDomain::MEDIA_DOMAIN_ANIME,
            Self::Show => MediaDomain::MEDIA_DOMAIN_SHOW,
            Self::Movie => MediaDomain::MEDIA_DOMAIN_MOVIE,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Anime => "anime",
            Self::Show => "show",
            Self::Movie => "movie",
        }
    }
}
