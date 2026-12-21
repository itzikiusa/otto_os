//! The `BrowserEngine` trait every navigation backend implements (a real
//! headless engine like lightpanda, the plain-fetch `FallbackEngine`, or a
//! test `MockEngine`), plus the page/error types they exchange.

/// Hard cap on page bytes any engine will hold in memory — a runaway page
/// (infinite scroll, a multi-GB response) must not OOM the daemon.
pub const PAGE_BYTE_CAP: usize = 2 * 1024 * 1024;

/// Wall-clock budget for a single `fetch_page`/`query` call.
pub const PAGE_TIMEOUT_SECS: u64 = 30;

/// A settled page: raw + extracted content, plus which engine produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub html: String,
    pub markdown: String,
    /// `true` when the engine could not run scripts the page needed (the
    /// plain-fetch fallback always sets this — it never executes JS).
    pub degraded: bool,
    /// Name of the engine that produced this page (`BrowserEngine::name()`).
    pub engine: String,
}

/// Same-navigation render telemetry collected alongside a [`Page`] fetch
/// (OT-23.05 pre-render baseline, OT-23.11 subresource failures, OT-23.17
/// actual HTTP status & cookie expiry). Kept separate from [`Page`] so all
/// existing callers/mocks constructing `Page { … }` stay source-compatible.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageRenderMeta {
    /// Pre-JS static Markdown extracted from the same navigation's initial
    /// document response before scripts mutated the DOM (OT-23.05).
    /// `None` means no pre-render baseline was captured.
    pub pre_render_markdown: Option<String>,
    /// Actual subresource / response load failures observed during this
    /// navigation (OT-23.11), strictly bound to this page's final URL.
    pub failed_resources: Vec<crate::diagnostics::FailedResource>,
    /// Actual HTTP status code returned for the document response (OT-23.17).
    pub http_status: Option<u16>,
    /// Earliest session/auth cookie expiry timestamp in epoch seconds, if known.
    pub cookie_expires_at_epoch_secs: Option<i64>,
}

/// One selector match returned by `BrowserEngine::query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedNode {
    pub selector: String,
    pub outer_html: String,
    pub text: String,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine unavailable: {0}")]
    Unavailable(String),
    #[error("navigation failed: {0}")]
    Nav(String),
    #[error("page too large (cap {0} bytes)")]
    TooLarge(usize),
    #[error("timed out after {0}s")]
    Timeout(u64),
}

/// A navigation backend. Implementors fetch/render a URL and answer selector
/// queries against the settled DOM.
#[async_trait::async_trait]
pub trait BrowserEngine: Send + Sync {
    /// Navigate and return the settled page.
    ///
    /// Caller must netguard-check `url` first — see crate docs.
    async fn fetch_page(&self, url: &str) -> Result<Page, EngineError>;
    /// Navigate and return the settled page inside a strictly isolated browser
    /// context bound to `scope = (workspace_id, user_id)` (OT-23.02).
    /// Engines that would otherwise fall back to a shared default browser
    /// context MUST override this and return `EngineError::Unavailable(...)`
    /// when isolation is refused so [`crate::BrowserService`] degrades to the
    /// stateless plain-fetch reader instead of sharing cookies across users.
    async fn fetch_page_scoped(
        &self,
        scope: &crate::cdp::BrowserIdentityScope,
        url: &str,
    ) -> Result<Page, EngineError> {
        let _ = scope;
        self.fetch_page(url).await
    }
    /// Identity-scoped fetch returning both the settled [`Page`] and its
    /// same-navigation [`PageRenderMeta`] (OT-23.05, OT-23.11, OT-23.17).
    async fn fetch_page_scoped_with_meta(
        &self,
        scope: &crate::cdp::BrowserIdentityScope,
        url: &str,
    ) -> Result<(Page, PageRenderMeta), EngineError> {
        let page = self.fetch_page_scoped(scope, url).await?;
        Ok((page, PageRenderMeta::default()))
    }
    async fn query(&self, url: &str, selector: &str) -> Result<Vec<MatchedNode>, EngineError>;
    /// Navigate to `url`, fill the page's first `input[type=password]` (plus a
    /// best-effort username/email field) with `username`/`password`, and
    /// submit the enclosing form (or click a submit button when there is no
    /// form). Returns a heuristic `logged_in`: the password field is gone
    /// from the settled DOM after submit.
    ///
    /// Caller must netguard-check `url` first — see crate docs. The password
    /// is passed by value into this call and must never be logged, returned
    /// in an error message, or otherwise echoed by an implementation.
    ///
    /// Default: unsupported. Only a CDP-driven backend (`LightpandaEngine`)
    /// can actually fill/submit a form — `FallbackEngine` never runs JS, so
    /// it can't drive one. This default keeps every existing `BrowserEngine`
    /// implementor (including test mocks) source-compatible with the trait.
    async fn login(&self, url: &str, username: &str, password: &str) -> Result<bool, EngineError> {
        let _ = (url, username, password);
        Err(EngineError::Unavailable(
            "this engine does not support login()".into(),
        ))
    }
    /// Stable engine identifier: `"lightpanda"` | `"fallback"` | `"mock"`.
    fn name(&self) -> &'static str;
    /// `false` when the engine knows it can't serve requests SAFELY (e.g. a
    /// guarded lightpanda build that can't intercept requests for SSRF
    /// vetting) — `BrowserService` then goes straight to the guarded plain
    /// fetch instead of probing it per page. Default: `true`.
    fn is_usable(&self) -> bool {
        true
    }
    /// `true` when the engine owns an external process (the Lightpanda
    /// sidecar) that is worth stopping while idle (perf N6). Default: `false`.
    fn owns_process(&self) -> bool {
        false
    }
}
