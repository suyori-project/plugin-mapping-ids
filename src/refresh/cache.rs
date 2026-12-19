//! Cache one complete response per source. The ETag, digest and bytes share a
//! single rename so a crash cannot associate old content with new metadata.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::MAX_BYTES;
use crate::dataset::parse_dataset_str;

const MAX_HEADER: usize = 2048;

#[derive(Deserialize, Serialize)]
pub(super) struct Metadata {
    pub etag: Option<String>,
    pub sha256: String,
}

pub(super) struct Cached {
    pub metadata: Metadata,
    pub body: String,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub(super) fn file(dir: &Path, url: &Url) -> PathBuf {
    dir.join(format!("{}.cache", digest(url.as_str().as_bytes())))
}

pub(super) fn read(path: &Path) -> Option<Cached> {
    let mut raw = String::new();
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    file.take((MAX_BYTES + MAX_HEADER + 2) as u64)
        .read_to_string(&mut raw)
        .ok()?;
    let (header, body) = raw.split_once('\n')?;
    if header.len() > MAX_HEADER || body.len() > MAX_BYTES {
        return None;
    }
    let metadata: Metadata = serde_json::from_str(header).ok()?;
    if digest(body.as_bytes()) != metadata.sha256 {
        return None;
    }
    Some(Cached {
        metadata,
        body: body.to_owned(),
    })
}

pub(super) fn write(
    path: &Path,
    body: &[u8],
    etag: Option<String>,
    previous: Option<Metadata>,
) -> Result<bool, &'static str> {
    if body.len() > MAX_BYTES {
        return Err("dataset exceeds size limit");
    }
    let sha256 = digest(body);
    let changed = !previous.as_ref().is_some_and(|meta| meta.sha256 == sha256);
    if !changed && previous.is_some_and(|meta| meta.etag == etag) {
        return Ok(false);
    }
    if changed {
        let text = std::str::from_utf8(body).map_err(|_| "dataset must be UTF-8")?;
        let entries = parse_dataset_str(text).map_err(|_| "invalid mapping dataset")?;
        if !entries.iter().any(|row| row.ids.len() > 1) {
            return Err("dataset has no usable cross-mappings");
        }
    }
    let header =
        serde_json::to_vec(&Metadata { etag, sha256 }).map_err(|_| "invalid cache metadata")?;
    if header.len() > MAX_HEADER {
        return Err("cache metadata exceeds size limit");
    }
    let parent = path.parent().ok_or("cache directory is missing")?;
    fs::create_dir_all(parent).map_err(|_| "failed to create cache directory")?;
    let mut tmp =
        NamedTempFile::new_in(parent).map_err(|_| "failed to create temporary cache file")?;
    tmp.write_all(&header)
        .and_then(|()| tmp.write_all(b"\n"))
        .and_then(|()| tmp.write_all(body))
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|_| "failed to write cache file")?;
    tmp.persist(path)
        .map_err(|_| "failed to publish cache file")?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_or_empty_updates_preserving_last_good() {
        let root = tempfile::tempdir().expect("cache dir");
        let path = root.path().join("data");
        let body = include_bytes!("../../tests/fixtures/fribb.json");
        assert!(write(&path, body, Some("\"v1\"".into()), None).expect("first download"));
        assert!(
            !write(
                &path,
                body,
                Some("\"v2\"".into()),
                read(&path).map(|entry| entry.metadata)
            )
            .expect("unchanged data")
        );
        for data in [
            "[]",
            "{}",
            "not json",
            "[{}]",
            r#"[{"anidb_id": 1}]"#,
            r#"[{"domain":"invalid","mal_id":12}]"#,
        ] {
            assert!(write(&path, data.as_bytes(), None, None).is_err());
            let cache = read(&path).expect("last-good cache");
            assert_eq!(cache.metadata.etag.as_deref(), Some("\"v2\""));
            assert_eq!(cache.body.as_bytes(), body);
        }
        assert_eq!(fs::read_dir(root.path()).expect("cache").count(), 1);
        let mut bytes = fs::read(&path).expect("read");
        bytes.pop();
        fs::write(&path, bytes).expect("corrupt");
        assert!(read(&path).is_none());
    }
}
