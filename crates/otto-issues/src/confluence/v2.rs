//! Confluence Cloud REST API v2 plumbing (`/wiki/api/v2`).
//!
//! Atlassian removed the v1 content endpoints (`/wiki/rest/api/content/{id}`,
//! its children and properties, `/space`): they answer `410 Gone`. Pages,
//! comments, spaces and page properties go through v2; only the CQL search
//! stays on v1, which has no v2 counterpart.
//!
//! v2 differs in three ways the client has to bridge: a page names its space
//! by numeric id instead of key, a blog post is not a page, and a comment
//! names its author by account id only.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use otto_core::{Error, Result};
use serde_json::Value;

use super::{spaces_cache_key, ConfluenceClient};
use crate::jira::path_seg;

/// Space id → key, per site + credential. A key never changes, so entries
/// don't expire; the map is only bounded.
static SPACE_KEYS: OnceLock<Mutex<HashMap<(u64, String), String>>> = OnceLock::new();
const SPACE_KEYS_MAX: usize = 1024;

/// `POST /users-bulk` takes at most this many account ids.
const USERS_BULK_MAX: usize = 250;

/// A 404 answer, as [`crate::atlassian::AtlassianTransport::check`] words it.
pub(super) fn is_not_found(e: &Error) -> bool {
    matches!(e, Error::Upstream(m) if m.contains("failed (404"))
}

/// The space segment of a v2 `_links.webui` (`/spaces/KEY/pages/…`).
fn space_from_webui(body: &Value) -> Option<String> {
    let rest = body["_links"]["webui"].as_str()?.strip_prefix("/spaces/")?;
    let key = rest.split('/').next()?;
    (!key.is_empty()).then(|| key.to_string())
}

impl ConfluenceClient {
    /// Build a REST v2 URL.
    pub(super) fn api_v2(&self, path: &str) -> String {
        format!("{}/wiki/api/v2{}", self.t.base, path)
    }

    /// An authenticated request; refused before the header is attached when
    /// the site is cleartext.
    fn request(&self, method: reqwest::Method, url: &str) -> Result<reqwest::RequestBuilder> {
        self.ensure_tls()?;
        Ok(self
            .t
            .http()?
            .request(method, url)
            .header("Authorization", &self.t.auth_header)
            .header("Accept", "application/json"))
    }

    pub(super) async fn get_v2(
        &self,
        path: &str,
        query: &[(&str, &str)],
        what: &str,
    ) -> Result<Value> {
        let req = self
            .request(reqwest::Method::GET, &self.api_v2(path))?
            .query(query);
        let resp = self.t.send(req, what).await?;
        crate::atlassian::read_json_capped(resp, what).await
    }

    pub(super) async fn post_v2(&self, path: &str, payload: &Value, what: &str) -> Result<Value> {
        let req = self
            .request(reqwest::Method::POST, &self.api_v2(path))?
            .json(payload);
        let resp = self.t.send(req, what).await?;
        crate::atlassian::read_json_capped(resp, what).await
    }

    /// `PUT` returning the raw answer: the caller tells a 409 apart.
    pub(super) async fn put_v2_raw(
        &self,
        path: &str,
        payload: &Value,
        what: &str,
    ) -> Result<reqwest::Response> {
        let req = self
            .request(reqwest::Method::PUT, &self.api_v2(path))?
            .json(payload);
        self.t.send_raw(req, what).await
    }

    /// `GET /pages/{id}`, or `/blogposts/{id}` when no page has that id (v1's
    /// `/content/{id}` served both). When neither exists the page's own 404 is
    /// reported.
    pub(super) async fn get_page_json(
        &self,
        id: &str,
        query: &[(&str, &str)],
        what: &str,
    ) -> Result<Value> {
        let get = |kind: &str| {
            self.request(
                reqwest::Method::GET,
                &self.api_v2(&format!("/{kind}/{}", path_seg(id))),
            )
            .map(|r| r.query(query))
        };
        let mut resp = self.t.send_raw(get("pages")?, what).await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            let blog = self.t.send_raw(get("blogposts")?, what).await?;
            if blog.status().is_success() {
                resp = blog;
            }
        }
        let resp = self.t.check(resp, what).await?;
        crate::atlassian::read_json_capped(resp, what).await
    }

    /// The key of the space a v2 page / blog post lives in. A failed lookup
    /// falls back to the space segment of the page's link (the key, unless the
    /// space has a custom alias) — it never fails the read or write it
    /// belongs to.
    pub(super) async fn space_key_of(&self, body: &Value) -> String {
        let from_link = || space_from_webui(body).unwrap_or_default();
        let Some(space_id) = body["spaceId"].as_str().filter(|s| !s.is_empty()) else {
            return from_link();
        };
        let slot = (
            spaces_cache_key(&self.t.base, &self.t.auth_header),
            space_id.to_string(),
        );
        let cache = SPACE_KEYS.get_or_init(Default::default);
        if let Some(key) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&slot) {
            return key.clone();
        }
        let looked_up = self
            .get_v2(
                &format!("/spaces/{}", path_seg(space_id)),
                &[],
                "confluence get_space",
            )
            .await;
        match looked_up.as_ref().map(|s| s["key"].as_str()) {
            Ok(Some(key)) if !key.is_empty() => {
                let mut map = cache.lock().unwrap_or_else(|p| p.into_inner());
                if map.len() >= SPACE_KEYS_MAX {
                    map.clear();
                }
                map.insert(slot, key.to_string());
                key.to_string()
            }
            Ok(_) => from_link(),
            Err(e) => {
                tracing::warn!("confluence: space {space_id} lookup failed: {e}");
                from_link()
            }
        }
    }

    /// The numeric id of the space with `key` (v2 creates pages by space id).
    pub(super) async fn space_id_of(&self, key: &str) -> Result<String> {
        let body = self
            .get_v2("/spaces", &[("keys", key)], "confluence get_space")
            .await?;
        body["results"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| {
                s["key"]
                    .as_str()
                    .is_some_and(|k| k.eq_ignore_ascii_case(key))
            })
            .and_then(|s| s["id"].as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                Error::Invalid(format!(
                    "confluence space {key:?} was not found, or the account has no access to it"
                ))
            })
    }

    /// Display names by account id. Best-effort: an id that can't be resolved
    /// is missing from the map.
    pub(super) async fn display_names(&self, mut ids: Vec<String>) -> HashMap<String, String> {
        ids.retain(|i| !i.is_empty());
        ids.sort();
        ids.dedup();
        let mut names = HashMap::new();
        for chunk in ids.chunks(USERS_BULK_MAX) {
            let payload = serde_json::json!({ "accountIds": chunk });
            match self
                .post_v2("/users-bulk", &payload, "confluence users")
                .await
            {
                Ok(body) => {
                    for u in body["results"].as_array().into_iter().flatten() {
                        let name = ["displayName", "publicName"]
                            .iter()
                            .find_map(|k| u[*k].as_str().filter(|n| !n.is_empty()));
                        if let (Some(id), Some(name)) = (u["accountId"].as_str(), name) {
                            names.insert(id.to_string(), name.to_string());
                        }
                    }
                }
                Err(e) => tracing::warn!("confluence: author lookup failed: {e}"),
            }
        }
        names
    }
}

#[cfg(test)]
mod tests;
