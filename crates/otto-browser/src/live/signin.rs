//! What a background sign-in (`otto-signin`) needs from a live session beyond
//! a person's own browsing: a private session id, the cookies of its own
//! throwaway browser context, a script call in an isolated world of the TOP
//! frame, and a say over every top-level navigation.
//!
//! The session is an ordinary ephemeral one, so the request guard, the guard
//! proxy and the viewer apply unchanged; "Open the page" is the normal live
//! view of the same page.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::runtime::{cdp_live, LiveError};
use super::session::LiveSession;

/// Tab ids of sign-in sessions. Browser tabs have ULID ids, so no saved tab
/// can carry it.
pub const SIGNIN_TAB_PREFIX: &str = "signin-";

/// Sign-ins that may run at once, beside (not out of) the person's
/// `max_sessions`.
pub const MAX_SIGNIN_SESSIONS: usize = 4;

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);

/// The live tab id of sign-in `id`.
pub fn signin_tab_id(id: &str) -> String {
    format!("{SIGNIN_TAB_PREFIX}{id}")
}

/// Whether `tab_id` names a sign-in's page: never listed, never readable by an
/// agent, only for its owner.
pub fn is_signin_tab(tab_id: &str) -> bool {
    tab_id.starts_with(SIGNIN_TAB_PREFIX)
}

/// What happens to one top-level navigation request (each redirect hop is its
/// own request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavDecision {
    Continue,
    /// Send this URL instead (same host: the cookies are the same).
    Rewrite(String),
    Block,
}

/// Decides every top-level document request of a session, before it is sent.
pub trait NavPolicy: Send + Sync {
    fn decide(&self, method: &str, url: &str) -> NavDecision;
}

/// One browser cookie. The value is a secret: `Debug` never prints it, and the
/// serialized form belongs in the Keychain only.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    /// `.example.com` for a domain cookie, `app.example.com` for a host-only one.
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    /// Unix seconds; `None` = until the browser closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
}

impl std::fmt::Debug for BrowserCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserCookie")
            .field("name", &self.name)
            .field("domain", &self.domain)
            .field("value", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl BrowserCookie {
    /// From `Storage.getCookies`. Partitioned cookies belong to an embedded
    /// frame, never to a top-level sign-in: left out.
    fn from_cdp(v: &Value) -> Option<Self> {
        if v.get("partitionKey").is_some_and(|k| !k.is_null()) {
            return None;
        }
        Some(Self {
            name: v["name"].as_str()?.to_string(),
            value: v["value"].as_str()?.to_string(),
            domain: v["domain"].as_str()?.to_string(),
            path: v["path"].as_str().unwrap_or("/").to_string(),
            secure: v["secure"].as_bool().unwrap_or(false),
            http_only: v["httpOnly"].as_bool().unwrap_or(false),
            same_site: v["sameSite"].as_str().map(str::to_string),
            expires: v["expires"].as_f64().filter(|e| *e > 0.0),
        })
    }

    /// `Storage.setCookies` parameter. A host-only cookie is set by URL and
    /// without a domain: with one Chromium would widen it to every subdomain
    /// (and refuse `__Host-` names).
    fn to_cdp(&self) -> Value {
        let mut p = json!({
            "name": self.name,
            "value": self.value,
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
        });
        if self.domain.starts_with('.') {
            p["domain"] = json!(self.domain);
        } else {
            let scheme = if self.secure { "https" } else { "http" };
            p["url"] = json!(format!("{scheme}://{}{}", self.domain, self.path));
        }
        if let Some(s) = &self.same_site {
            p["sameSite"] = json!(s);
        }
        if let Some(e) = self.expires {
            p["expires"] = json!(e);
        }
        p
    }
}

impl LiveSession {
    /// Put every top-level navigation of this session through `policy` from now
    /// on. Once per session: a second policy is refused.
    pub fn set_nav_policy(&self, policy: Arc<dyn NavPolicy>) -> bool {
        self.nav_policy.set(policy).is_ok()
    }

    /// Keep the session from being closed as idle while its sign-in still runs.
    pub fn keep_alive(&self) {
        self.touch();
    }

    fn own_context(&self) -> Result<String, LiveError> {
        self.context_id().ok_or_else(|| {
            LiveError::Invalid("cookies are only read from a throwaway session".into())
        })
    }

    /// Load cookies into this session's own browser context.
    pub async fn set_cookies(&self, cookies: &[BrowserCookie]) -> Result<(), LiveError> {
        let context = self.own_context()?;
        let list: Vec<Value> = cookies.iter().map(BrowserCookie::to_cdp).collect();
        self.proc
            .conn
            .call(
                "Storage.setCookies",
                json!({"cookies": list, "browserContextId": context}),
                None,
            )
            .await
            .map_err(cdp_live)?;
        Ok(())
    }

    /// Every cookie of this session's own browser context.
    pub async fn cookies(&self) -> Result<Vec<BrowserCookie>, LiveError> {
        let context = self.own_context()?;
        let reply = self
            .proc
            .conn
            .call(
                "Storage.getCookies",
                json!({"browserContextId": context}),
                None,
            )
            .await
            .map_err(cdp_live)?;
        Ok(reply["cookies"]
            .as_array()
            .map(|a| a.iter().filter_map(BrowserCookie::from_cdp).collect())
            .unwrap_or_default())
    }

    /// Call `function` in an isolated world of the TOP frame: the page can
    /// neither see the arguments nor replace the DOM methods the function uses.
    /// The world dies with its document, so a call that raced a navigation
    /// fails instead of running in the next page.
    pub async fn call_isolated(&self, function: &str, args: &[Value]) -> Result<Value, LiveError> {
        let conn = &self.proc.conn;
        let world = conn
            .call_with_timeout(
                "Page.createIsolatedWorld",
                json!({"frameId": self.target_id, "worldName": "otto-signin"}),
                Some(&self.sid),
                SCRIPT_TIMEOUT,
            )
            .await
            .map_err(cdp_live)?;
        let context = world["executionContextId"]
            .as_i64()
            .ok_or_else(|| LiveError::Engine("no isolated world".into()))?;
        let arguments: Vec<Value> = args.iter().map(|a| json!({ "value": a })).collect();
        let reply = conn
            .call_with_timeout(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": function,
                    "executionContextId": context,
                    "arguments": arguments,
                    "returnByValue": true,
                    "silent": true,
                }),
                Some(&self.sid),
                SCRIPT_TIMEOUT,
            )
            .await
            .map_err(cdp_live)?;
        if reply.get("exceptionDetails").is_some() {
            // The details may quote the page: say only that it failed.
            return Err(LiveError::Engine("the page script failed".into()));
        }
        Ok(reply["result"]["value"].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(domain: &str) -> BrowserCookie {
        BrowserCookie {
            name: "CF_Authorization".into(),
            value: "s3cret".into(),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: Some("None".into()),
            expires: None,
        }
    }

    #[test]
    fn a_host_only_cookie_is_never_widened_to_its_subdomains() {
        let p = cookie("login.example.com").to_cdp();
        assert_eq!(p["url"], "https://login.example.com/");
        assert!(p.get("domain").is_none());
        let p = cookie(".example.com").to_cdp();
        assert_eq!(p["domain"], ".example.com");
        assert!(p.get("url").is_none());
    }

    #[test]
    fn debug_output_never_holds_the_value() {
        let text = format!("{:?}", cookie("app.example.com"));
        assert!(!text.contains("s3cret"), "{text}");
    }

    #[test]
    fn cdp_cookies_round_trip_and_partitioned_ones_are_left_out() {
        let raw = json!({"name":"a","value":"v","domain":"app.example.com","path":"/x",
            "expires":-1,"httpOnly":true,"secure":true,"sameSite":"Lax"});
        let c = BrowserCookie::from_cdp(&raw).unwrap();
        assert_eq!((c.expires, c.http_only, c.secure), (None, true, true));
        assert_eq!(c.path, "/x");
        let mut framed = raw;
        framed["partitionKey"] = json!({"topLevelSite":"https://x.example"});
        assert!(BrowserCookie::from_cdp(&framed).is_none());
    }

    #[test]
    fn only_the_prefix_names_a_signin_tab() {
        assert!(is_signin_tab(&signin_tab_id("01ABC")));
        assert!(!is_signin_tab("01JSIGNIN"));
    }
}
