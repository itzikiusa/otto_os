//! Remote memory backend: forward memory operations to a shared host Otto over
//! its HTTP API. This is how a team shares ONE memory across many machines —
//! every member's Otto points at the same host (which owns the SQLite, so there
//! is a single writer and no unsafe shared-file access). Each member
//! authenticates to the host as themselves, so `shared`/`private` visibility is
//! enforced per-user on the host.

use std::time::Duration;

use otto_core::{Error, Result};
use otto_state::memory::ListFilter;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;

use crate::governance::{
    ForgetResp, ImportReq, ImportResp, MergeReq, MergeResp, SetStateReq, SplitReq, SplitResp,
    UndoForgetReq,
};
use crate::http::GraphData;
use crate::types::*;

/// Connecting to the shared host gives up after this long…
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// …and a whole request (connect, send, response body) after this long. With
/// no cap, an unreachable host hung every memory call — including the recall
/// step at session start — for as long as the OS kept the socket trying.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

pub struct RemoteClient {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl RemoteClient {
    pub fn new(base_url: String, token: String) -> Self {
        Self::with_timeouts(base_url, token, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    fn with_timeouts(
        base_url: String,
        token: String,
        connect: Duration,
        request: Duration,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(connect)
            .timeout(request)
            .build()
            .unwrap_or_else(|e| {
                tracing::warn!("remote memory: http client without timeouts: {e}");
                reqwest::Client::new()
            });
        Self {
            base: base_url.trim_end_matches('/').to_string(),
            token,
            http,
        }
    }

    fn url(&self, ws: &str, suffix: &str) -> String {
        let ws = encode_path_segment(ws);
        format!("{}/api/v1/workspaces/{ws}/{suffix}", self.base)
    }

    async fn get_json<R: DeserializeOwned>(&self, url: String) -> Result<R> {
        let resp = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(send_error)?;
        decode(resp).await
    }

    async fn body_json<B: Serialize, R: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        url: String,
        body: &B,
    ) -> Result<R> {
        let resp = self
            .http
            .request(method, url)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(send_error)?;
        decode(resp).await
    }

    async fn post_empty_json<R: DeserializeOwned>(&self, url: String) -> Result<R> {
        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(send_error)?;
        decode(resp).await
    }

    pub async fn save(&self, ws: &str, items: Vec<NewMemory>) -> Result<Vec<Memory>> {
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            let m: Memory = self
                .body_json(reqwest::Method::POST, self.url(ws, "memories"), &it)
                .await?;
            out.push(m);
        }
        Ok(out)
    }

    pub async fn get(&self, ws: &str, id: &str) -> Result<Memory> {
        let id = encode_path_segment(id);
        self.get_json(self.url(ws, &format!("memories/{id}"))).await
    }

    pub async fn list(&self, ws: &str, f: &ListFilter) -> Result<Vec<Memory>> {
        let mut q: Vec<(String, String)> = Vec::new();
        if let Some(c) = &f.collection {
            q.push(("collection".into(), c.clone()));
        }
        if let Some(k) = &f.kind {
            q.push(("kind".into(), k.clone()));
        }
        if let Some(s) = &f.story_id {
            q.push(("story_id".into(), s.clone()));
        }
        if let Some(t) = &f.tag {
            q.push(("tag".into(), t.clone()));
        }
        if f.include_inactive {
            q.push(("include_inactive".into(), "true".into()));
        }
        if f.limit > 0 {
            q.push(("limit".into(), f.limit.to_string()));
        }
        let resp = self
            .http
            .get(self.url(ws, "memories"))
            .bearer_auth(&self.token)
            .query(&q)
            .send()
            .await
            .map_err(send_error)?;
        decode(resp).await
    }

    pub async fn update(&self, ws: &str, id: &str, p: &MemoryPatch) -> Result<Memory> {
        let id = encode_path_segment(id);
        self.body_json(
            reqwest::Method::PATCH,
            self.url(ws, &format!("memories/{id}")),
            p,
        )
        .await
    }

    pub async fn forget(&self, ws: &str, id: &str) -> Result<()> {
        let id = encode_path_segment(id);
        let resp = self
            .http
            .delete(self.url(ws, &format!("memories/{id}")))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(send_error)?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(Error::Upstream(format!(
                "remote memory delete {}",
                resp.status()
            )))
        }
    }

    pub async fn search(&self, ws: &str, q: &MemoryQuery) -> Result<Vec<MemoryHit>> {
        self.body_json(reqwest::Method::POST, self.url(ws, "memory/search"), q)
            .await
    }

    pub async fn recall_brief(
        &self,
        ws: &str,
        story: &str,
        opts: &RecallOpts,
    ) -> Result<RecallBrief> {
        let body = json!({
            "story_id": story,
            "focus": opts.focus,
            "token_budget": opts.token_budget,
        });
        self.body_json(reqwest::Method::POST, self.url(ws, "memory/recall"), &body)
            .await
    }

    pub async fn links(&self, ws: &str, id: &str) -> Result<Vec<MemoryLink>> {
        let id = encode_path_segment(id);
        self.get_json(self.url(ws, &format!("memories/{id}/links")))
            .await
    }

    pub async fn graph(&self, ws: &str, collection: Option<&str>) -> Result<GraphData> {
        let mut req = self
            .http
            .get(self.url(ws, "memory/graph"))
            .bearer_auth(&self.token);
        if let Some(c) = collection {
            req = req.query(&[("collection", c)]);
        }
        let resp = req.send().await.map_err(send_error)?;
        decode(resp).await
    }

    pub async fn set_state(&self, ws: &str, id: &str, state: &str) -> Result<Memory> {
        let id = encode_path_segment(id);
        let body = SetStateReq {
            state: state.to_string(),
        };
        self.body_json(
            reqwest::Method::POST,
            self.url(ws, &format!("memory/{id}/state")),
            &body,
        )
        .await
    }

    pub async fn soft_forget(&self, ws: &str, id: &str) -> Result<ForgetResp> {
        let id = encode_path_segment(id);
        self.post_empty_json(self.url(ws, &format!("memory/{id}/forget")))
            .await
    }

    pub async fn undo_forget_id(&self, ws: &str, id: &str, undo_token: &str) -> Result<Memory> {
        let id = encode_path_segment(id);
        let body = UndoForgetReq {
            undo_token: undo_token.to_string(),
        };
        self.body_json(
            reqwest::Method::POST,
            self.url(ws, &format!("memory/{id}/forget/undo")),
            &body,
        )
        .await
    }

    pub async fn merge(&self, ws: &str, req: &MergeReq) -> Result<MergeResp> {
        self.body_json(reqwest::Method::POST, self.url(ws, "memory/merge"), req)
            .await
    }

    pub async fn split(&self, ws: &str, id: &str, req: &SplitReq) -> Result<SplitResp> {
        let id = encode_path_segment(id);
        self.body_json(
            reqwest::Method::POST,
            self.url(ws, &format!("memory/{id}/split")),
            req,
        )
        .await
    }

    pub async fn import_governed(&self, ws: &str, req: &ImportReq) -> Result<ImportResp> {
        self.body_json(reqwest::Method::POST, self.url(ws, "memory/import"), req)
            .await
    }
}

/// Percent-encode a URL path segment (RFC 3986 unreserved bytes kept).
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A request that never got a response, named for what went wrong so a
/// caller (and the log) can tell a dead host from a bad answer.
fn send_error(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Upstream(format!(
            "remote memory host did not answer in time (connect {}s, request {}s): {e}",
            CONNECT_TIMEOUT.as_secs(),
            REQUEST_TIMEOUT.as_secs()
        ))
    } else if e.is_connect() {
        Error::Upstream(format!("remote memory host unreachable: {e}"))
    } else {
        Error::Upstream(format!("remote memory: {e}"))
    }
}

async fn decode<R: DeserializeOwned>(resp: reqwest::Response) -> Result<R> {
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(Error::Upstream(format!("remote memory {status}: {body}")));
    }
    resp.json::<R>()
        .await
        .map_err(|e| Error::Upstream(format!("remote memory decode: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that accepts the connection and never answers fails fast with
    /// a typed timeout instead of hanging the memory call.
    #[tokio::test]
    async fn silent_host_times_out_with_a_clear_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let client = RemoteClient::with_timeouts(
            format!("http://{addr}/"),
            "t".into(),
            Duration::from_millis(500),
            Duration::from_millis(300),
        );
        let started = std::time::Instant::now();
        let err = client.get("ws", "m1").await.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5), "{err}");
        assert!(matches!(err, Error::Upstream(_)), "{err:?}");
        assert!(err.to_string().contains("did not answer in time"), "{err}");
    }

    #[test]
    fn production_client_carries_both_timeouts() {
        assert!(CONNECT_TIMEOUT <= Duration::from_secs(5));
        assert!(REQUEST_TIMEOUT >= CONNECT_TIMEOUT && REQUEST_TIMEOUT <= Duration::from_secs(30));
        // Builds (with its timeouts) and keeps the base URL normalized.
        let c = RemoteClient::new("http://host:7700/".into(), "t".into());
        assert_eq!(
            c.url("w", "memories"),
            "http://host:7700/api/v1/workspaces/w/memories"
        );
        assert_eq!(
            c.url(
                "w/../admin?x=1#f",
                &format!("memories/{}", encode_path_segment("a/b?c=2"))
            ),
            "http://host:7700/api/v1/workspaces/w%2F..%2Fadmin%3Fx%3D1%23f/memories/a%2Fb%3Fc%3D2"
        );
    }
}
