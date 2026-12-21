//! Bounded payload helpers for workflow nodes (`http_request`, `db_query`).

use otto_core::{Error, Result};
use serde_json::Value;

pub const INCONCLUSIVE: &str = "Inconclusive · The API response is incomplete. Narrow the request or use a status-only check. Dependent actions are blocked.";

/// Match the workflow API response envelope, including adopted runs. A
/// truncated DB result has no HTTP status or body.
pub fn partial(v: &Value) -> bool {
    v.get("status").is_some_and(Value::is_number)
        && v.get("body").is_some()
        && ["truncated", "too_large"]
            .iter()
            .any(|key| v.get(*key).and_then(Value::as_bool) == Some(true))
}

pub fn contains_partial(v: &Value) -> bool {
    match v {
        Value::Object(map) => partial(v) || map.values().any(contains_partial),
        Value::Array(items) => items.iter().any(contains_partial),
        _ => false,
    }
}

/// A path reading a prefix (including a missing field), the entire response
/// or a computed index into it cannot establish a fact about the full body.
pub fn inconclusive(expr: &str, root: &Value) -> bool {
    contains_partial(root) && partial_body_read(expr, root)
}

/// For several expressions over a root already known to contain a partial response.
pub fn partial_body_read(expr: &str, root: &Value) -> bool {
    let Ok(paths) = otto_core::expr::referenced_paths(expr) else {
        return true;
    };
    paths.iter().any(|path| {
        let mut v = root;
        for key in path {
            if key == "[*]" {
                return contains_partial(v);
            }
            if key == "body" && partial(v) {
                return true;
            }
            let next = if v.is_array() {
                key.parse::<usize>().ok().and_then(|i| v.get(i))
            } else {
                v.get(key)
            };
            let Some(next) = next else {
                return false;
            };
            v = next;
        }
        contains_partial(v)
    })
}

pub fn check_consumer(kind: &str, input: &Value) -> Result<()> {
    // Opaque consumers (including agents and scripts) can read the entire
    // payload. Only pass a prefix to a transparent, read-only operation.
    if !matches!(kind, "condition" | "check" | "log" | "delay") && contains_partial(input) {
        return Err(otto_core::Error::Invalid(INCONCLUSIVE.into()));
    }
    Ok(())
}

pub fn check_criteria(cp: &crate::check_run::CheckParams, ictx: &Value) -> Result<()> {
    // Rule-only checks can still prove status facts. An evaluator or a
    // command has unrestricted access to the handoff and must not infer
    // absence from a partial response.
    if contains_partial(ictx)
        && (cp.final_review
            || cp.criteria.iter().any(|c| {
                c.verify != otto_core::workflows::VerifyKind::Expr
                    || partial_body_read(c.expr.as_deref().unwrap_or(""), ictx)
            }))
    {
        return Err(otto_core::Error::Invalid(INCONCLUSIVE.into()));
    }
    Ok(())
}

/// Default response body cap for `http_request` workflow nodes (4 MiB).
pub const HTTP_RESPONSE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Maximum row limit for `db_query` workflow nodes.
pub const DB_QUERY_MAX_ROWS: u64 = 5_000;

/// Clamp a `db_query` node's `max_rows` parameter to `[1, DB_QUERY_MAX_ROWS]`
/// (defaulting to `100` when omitted).
pub fn clamp_db_max_rows(raw: Option<u64>) -> usize {
    raw.unwrap_or(100).clamp(1, DB_QUERY_MAX_ROWS) as usize
}

/// Stream a `reqwest::Response` body into UTF-8 text while enforcing a hard
/// byte cap (`max_bytes`). Rejects responses that declare or stream more than
/// `max_bytes` bytes with [`Error::Upstream`], preventing unbounded buffering.
pub async fn read_text_capped(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(Error::Upstream(format!(
                "http: response body exceeds {max_bytes}-byte limit ({len} bytes)"
            )));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| Error::Upstream(format!("http: read response body: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::Upstream(format!(
                "http: response body exceeds {max_bytes}-byte limit"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_one_shot_http(raw_response: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let _ = sock.write_all(raw_response).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://{addr}/")
    }

    #[test]
    fn a_partial_200_cannot_prove_absence_even_inside_a_join() {
        let partial =
            serde_json::json!({"status":200,"body":"prefix","truncated":true,"too_large":false});
        let root = serde_json::json!({"output":{"api":partial,"other":{"body":{}}}});
        assert!(inconclusive("!has(output.api.body.missing)", &root));
        assert!(inconclusive("output.api['body'].missing == null", &root));
        assert!(inconclusive("str(output.api) == 'x'", &root));
        assert!(inconclusive("output.api[output.key]", &root));
        assert!(!inconclusive("output.api.status == 200", &root));
        assert!(!inconclusive(
            "output.api.truncated || output.api.too_large",
            &root
        ));
        assert!(!inconclusive("!has(output.other.body.missing)", &root));
        assert!(inconclusive("body.missing == null", &partial));
        assert!(!contains_partial(
            &serde_json::json!({"rows":[],"truncated":true})
        ));
    }

    #[test]
    fn db_max_rows_is_clamped_to_safe_bounds() {
        assert_eq!(clamp_db_max_rows(None), 100);
        assert_eq!(clamp_db_max_rows(Some(0)), 1);
        assert_eq!(clamp_db_max_rows(Some(250)), 250);
        assert_eq!(clamp_db_max_rows(Some(5_000)), 5_000);
        assert_eq!(clamp_db_max_rows(Some(100_000)), 5_000);
        assert_eq!(clamp_db_max_rows(Some(u64::MAX)), 5_000);
    }

    #[tokio::test]
    async fn read_text_capped_allows_bodies_within_limit_and_rejects_oversized() {
        let client = reqwest::Client::new();

        // Exact cap passes.
        let url_ok = spawn_one_shot_http(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        )
        .await;
        let resp = client.get(&url_ok).send().await.unwrap();
        assert_eq!(read_text_capped(resp, 5).await.unwrap(), "hello");

        // Declared Content-Length over cap is rejected.
        let url_cl = spawn_one_shot_http(
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789",
        )
        .await;
        let resp = client.get(&url_cl).send().await.unwrap();
        let err = read_text_capped(resp, 5).await.unwrap_err();
        assert!(matches!(err, Error::Upstream(ref m) if m.contains("exceeds 5-byte limit")));

        // Chunked response (no Content-Length) over cap is rejected while streaming.
        let url_chunked = spawn_one_shot_http(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nabcd\r\n4\r\nefgh\r\n0\r\n\r\n",
        )
        .await;
        let resp = client.get(&url_chunked).send().await.unwrap();
        let err = read_text_capped(resp, 5).await.unwrap_err();
        assert!(matches!(err, Error::Upstream(ref m) if m.contains("exceeds 5-byte limit")));
    }
}
