//! Conditional requests with a hard byte ceiling even when Content-Length is absent.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use reqwest::{
    Client, StatusCode, Url,
    header::{ETAG, IF_NONE_MATCH, RETRY_AFTER},
};

use super::{MAX_BYTES, cache, policy};

enum Update {
    Downloaded { body: Vec<u8>, etag: Option<String> },
    Unchanged,
    Backoff(Duration),
}

pub(super) enum Outcome {
    Replaced,
    Unchanged,
    Backoff(Duration),
}

pub(super) async fn refresh(path: PathBuf, url: Url) -> Result<Outcome, &'static str> {
    let src = path.clone();
    let previous = tokio::task::spawn_blocking(move || cache::read(&src).map(|item| item.metadata))
        .await
        .map_err(|_| "cache reader failed")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let client = policy::client(&url).await?;
        let etag = previous
            .as_ref()
            .and_then(|metadata| metadata.etag.as_deref());
        download(client, url, etag).await
    })
    .await
    .map_err(|_| "dataset request timed out")??;

    match result {
        Update::Unchanged => Ok(Outcome::Unchanged),
        Update::Backoff(delay) => Ok(Outcome::Backoff(delay)),
        Update::Downloaded { body, etag } => {
            let replaced =
                tokio::task::spawn_blocking(move || cache::write(&path, &body, etag, previous))
                    .await
                    .map_err(|_| "cache writer failed")??;
            Ok(if replaced {
                Outcome::Replaced
            } else {
                Outcome::Unchanged
            })
        }
    }
}

async fn download(client: Client, url: Url, etag: Option<&str>) -> Result<Update, &'static str> {
    let mut req = client.get(url);
    if let Some(tag) = etag {
        req = req.header(IF_NONE_MATCH, tag);
    }
    let mut resp = req.send().await.map_err(|_| "dataset request failed")?;

    match resp.status() {
        StatusCode::NOT_MODIFIED if etag.is_some() => return Ok(Update::Unchanged),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            let delay = resp
                .headers()
                .get(RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .and_then(|s| {
                    s.parse::<u64>().ok().map(Duration::from_secs).or_else(|| {
                        httpdate::parse_http_date(s)
                            .ok()?
                            .duration_since(SystemTime::now())
                            .ok()
                    })
                })
                .unwrap_or(Duration::from_secs(60));
            return Ok(Update::Backoff(delay.min(Duration::from_secs(86400 * 365))));
        }
        StatusCode::OK => (),
        _ => return Err("unexpected dataset HTTP status"),
    }

    let tag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|value| value.len() <= 512)
        .map(str::to_owned);
    if resp.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err("dataset exceeds size limit");
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| "failed to read dataset")? {
        if chunk.len() > MAX_BYTES - body.len() {
            return Err("dataset exceeds size limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Update::Downloaded { body, etag: tag })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn response(raw: &'static str, etag: Option<&str>) -> Result<Update, &'static str> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = Url::parse(&format!(
            "http://{}/data",
            listener.local_addr().expect("addr")
        ))
        .expect("url");
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0; 2048];
            let n = stream.read(&mut buf).await.expect("request");
            let headers = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            stream.write_all(raw.as_bytes()).await.expect("respond");
            headers.contains("if-none-match: \"v1\"")
        });
        let client = policy::builder()
            .expect("TLS config")
            .build()
            .expect("client");
        let result = download(client, url, etag).await;
        assert_eq!(task.await.expect("HTTP server"), etag.is_some());
        result
    }

    #[tokio::test]
    async fn revalidates_with_etag_and_obeys_retry_after() {
        let reply = response(
            "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 2\r\n\r\n[]",
            None,
        )
        .await
        .expect("response");
        let Update::Downloaded { body, etag } = reply else {
            panic!("expected data")
        };
        assert_eq!(body, b"[]");
        assert_eq!(etag.as_deref(), Some("\"v1\""));
        let revalidated = response("HTTP/1.1 304 Not Modified\r\n\r\n", etag.as_deref()).await;
        assert!(matches!(revalidated, Ok(Update::Unchanged)));
        let limited = response(
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 90\r\nContent-Length: 0\r\n\r\n",
            None,
        )
        .await;
        assert!(matches!(limited,Ok(Update::Backoff(t)) if t==Duration::from_secs(90)));
    }

    #[tokio::test]
    async fn rejects_redirects_oversized_and_truncated_payloads() {
        for reply in [
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\n\r\n",
            "HTTP/1.1 304 Not Modified\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 30000000\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n[]",
        ] {
            assert!(response(reply, None).await.is_err());
        }
    }
}
