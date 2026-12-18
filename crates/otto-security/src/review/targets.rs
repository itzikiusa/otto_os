//! Security Review targets: an origin the person confirmed, the repository it
//! maps to, and the scope every request to it must stay inside
//! (docs/design/security-review-flow.md §a).

use std::net::IpAddr;

use chrono::{DateTime, Duration, Utc};
use otto_core::secrets::{delete_async, SecretStore};
use otto_core::{Error, Result};
use otto_state::DbPool;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::store::{db_error, encode, now};

/// How long a confirmation stands before the person must confirm again.
pub const CONFIRMATION_DAYS: i64 = 30;
/// Methods that never change server state; anything else needs
/// [`TargetSpec::unsafe_methods_ok`].
pub const SAFE_METHODS: &[&str] = &["GET", "HEAD", "OPTIONS"];
const MAX_BUDGET: u32 = 10_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    Local,
    #[default]
    Staging,
    /// Safe methods only, 1 req/s, and the host name typed to confirm.
    Production,
}

/// A behaviour that is by design (`HEAD → 405`), so no check reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    pub method: String,
    pub status: u16,
    #[serde(default)]
    pub note: String,
}

/// What the person edits; stored whole in `spec_json`. Zero rate / concurrency /
/// budget mean "the default for this kind of target" ([`normalize`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TargetSpec {
    pub name: String,
    /// Origin plus an optional base path; no credentials, query or fragment.
    pub base_url: String,
    pub repo_path: String,
    pub environment: Environment,
    /// The host may resolve to private / loopback space (VPN staging, a local
    /// service). Cloud metadata and Otto's own port stay refused.
    pub allow_private: bool,
    pub allowed_methods: Vec<String>,
    pub unsafe_methods_ok: bool,
    /// Globs (case-insensitive, `*` crosses `/`) never requested.
    pub path_excludes: Vec<String>,
    pub expected: Vec<Expected>,
    pub rate_rps: f64,
    pub max_concurrency: u32,
    pub request_budget: u32,
}

impl Default for TargetSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_url: String::new(),
            repo_path: String::new(),
            environment: Environment::default(),
            allow_private: false,
            allowed_methods: SAFE_METHODS.iter().map(|m| m.to_string()).collect(),
            unsafe_methods_ok: false,
            path_excludes: ["*/logout*", "*/delete*", "*/password*", "*/reset*"]
                .map(String::from)
                .to_vec(),
            expected: Vec::new(),
            rate_rps: 0.0,
            max_concurrency: 0,
            request_budget: 0,
        }
    }
}

impl TargetSpec {
    /// The fields a confirmation vouches for: changing one clears it.
    fn scope(&self) -> (&str, bool, &[String], bool, Environment) {
        (
            &self.base_url,
            self.allow_private,
            &self.allowed_methods,
            self.unsafe_methods_ok,
            self.environment,
        )
    }

    /// May `method` be sent to this target?
    pub fn method_allowed(&self, method: &str) -> bool {
        self.allowed_methods.iter().any(|m| m == method)
            && (SAFE_METHODS.contains(&method) || self.unsafe_methods_ok)
    }

    pub fn host(&self) -> String {
        Url::parse(&self.base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// The target's origin + `path` (a path on the origin), refused unless it
    /// stays on the origin, under the base path and (when `excludes`) outside [`Self::path_excludes`]. Dot segments
    /// (also `%2e`) are resolved before the checks.
    pub fn scoped_url(&self, path: &str, excludes: bool) -> Result<Url> {
        let refuse = |why: &str| {
            Error::Forbidden(format!("{path:?} is outside target {}: {why}", self.name))
        };
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(refuse("a path starts with a single '/'"));
        }
        if path.chars().any(|c| c.is_control() || c.is_whitespace()) || path.contains('#') {
            return Err(refuse("control characters, spaces and '#' are not allowed"));
        }
        let path_only = path.split_once('?').map_or(path, |(p, _)| p);
        let path_lower = path_only.to_ascii_lowercase();
        if path_only.contains('\\') || path_lower.contains("%2f") || path_lower.contains("%5c") {
            return Err(refuse("'\\', '%2f' and '%5c' are not allowed in the path"));
        }
        let base = Url::parse(&self.base_url).map_err(|_| refuse("the base URL is invalid"))?;
        let url = Url::parse(&format!("{}{path}", base.origin().ascii_serialization()))
            .map_err(|_| refuse("not a valid path"))?;
        if url.origin() != base.origin() || !url.username().is_empty() || url.password().is_some() {
            return Err(refuse("it leaves the origin"));
        }
        let base_path = base.path().trim_end_matches('/');
        if url.path() != base_path && !url.path().starts_with(&format!("{base_path}/")) {
            return Err(refuse("it leaves the base path"));
        }
        if excludes && self.excluded(url.path()) {
            return Err(refuse("the path is excluded"));
        }
        Ok(url)
    }

    fn excluded(&self, path: &str) -> bool {
        matches_any(&self.path_excludes, path)
    }
}

/// `path` (raw or percent-decoded) matches one of `globs`, any case.
pub(crate) fn matches_any(globs: &[String], path: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    globs.iter().any(|glob| {
        globset::GlobBuilder::new(glob)
            .case_insensitive(true)
            .build()
            .is_ok_and(|g| {
                let m = g.compile_matcher();
                m.is_match(path) || m.is_match(decoded.as_ref())
            })
    })
}

/// Checks a spec and fills its defaults: remote 3 req/s, 2 at a time, 2,000
/// requests per run; local 20 req/s, 4 at a time; production 1 req/s and safe
/// methods only.
pub fn normalize(mut spec: TargetSpec) -> Result<TargetSpec> {
    let invalid = |m: &str| Err(Error::Invalid(m.to_string()));
    spec.name = spec.name.trim().to_string();
    if spec.name.is_empty() || spec.name.len() > 64 || spec.name.chars().any(char::is_control) {
        return invalid("A target name is 1–64 printable characters.");
    }
    let (url, public) = crate::passive::parse_url(&spec.base_url)?;
    spec.base_url = url.as_str().trim_end_matches('/').to_string();
    spec.allowed_methods = spec
        .allowed_methods
        .iter()
        .map(|m| m.trim().to_ascii_uppercase())
        .collect();
    spec.allowed_methods.sort();
    spec.allowed_methods.dedup();
    if spec
        .allowed_methods
        .iter()
        .any(|m| reqwest::Method::from_bytes(m.as_bytes()).is_err())
    {
        return invalid("An allowed method is not an HTTP method.");
    }
    if spec.environment == Environment::Production && spec.unsafe_methods_ok {
        return invalid("A production target takes safe methods only (GET, HEAD, OPTIONS).");
    }
    if !spec.unsafe_methods_ok
        && spec
            .allowed_methods
            .iter()
            .any(|m| !SAFE_METHODS.contains(&m.as_str()))
    {
        return invalid("State-changing methods need the explicit opt-in on this target.");
    }
    for glob in &spec.path_excludes {
        globset::Glob::new(glob).map_err(|e| Error::Invalid(format!("Exclude {glob:?}: {e}")))?;
    }
    let (rate, concurrency) = if public { (3.0, 2) } else { (20.0, 4) };
    if !(spec.rate_rps > 0.0 && spec.rate_rps <= rate) {
        spec.rate_rps = rate;
    }
    if spec.environment == Environment::Production {
        spec.rate_rps = spec.rate_rps.min(1.0);
    }
    if spec.max_concurrency == 0 || spec.max_concurrency > concurrency {
        spec.max_concurrency = concurrency;
    }
    if spec.request_budget == 0 {
        spec.request_budget = 2_000;
    }
    spec.request_budget = spec.request_budget.min(MAX_BUDGET);
    Ok(spec)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirmation {
    pub confirmed_by: String,
    pub confirmed_at: String,
    /// The addresses the host resolved to when the person confirmed it; a
    /// send to any other address is refused.
    pub addresses: Vec<IpAddr>,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SecurityTarget {
    pub id: String,
    pub workspace_id: String,
    pub created_by: String,
    #[serde(flatten)]
    pub spec: TargetSpec,
    pub confirmation: Option<Confirmation>,
    pub created_at: String,
    pub updated_at: String,
}

impl SecurityTarget {
    /// The confirmation, when there is one and it has not expired.
    pub fn live_confirmation(&self) -> Result<&Confirmation> {
        let conf = self.confirmation.as_ref().ok_or_else(|| {
            Error::Forbidden(format!("Target {} is not confirmed.", self.spec.name))
        })?;
        let expired = DateTime::parse_from_rfc3339(&conf.expires_at)
            .map(|at| at < Utc::now())
            .unwrap_or(true);
        if expired {
            return Err(Error::Forbidden(format!(
                "The confirmation of target {} expired; confirm it again.",
                self.spec.name
            )));
        }
        Ok(conf)
    }
}

/// What confirming would bind: the host's addresses now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Resolution {
    pub addresses: Vec<IpAddr>,
    /// Some address is private / loopback (needs `allow_private`).
    pub private: bool,
    pub refusal: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmTarget {
    pub addresses: Vec<IpAddr>,
    pub allow_private: bool,
    pub acknowledged: bool,
    /// A production target is confirmed by typing its host name.
    #[serde(default)]
    pub typed_host: Option<String>,
}

type Row = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
);

fn decode(
    (id, workspace_id, spec, conf, created_by, created_at, updated_at): Row,
) -> Result<SecurityTarget> {
    let bad = |e: serde_json::Error| Error::Internal(format!("security target {id}: {e}"));
    Ok(SecurityTarget {
        spec: serde_json::from_str(&spec).map_err(bad)?,
        confirmation: conf
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(bad)?,
        id,
        workspace_id,
        created_by,
        created_at,
        updated_at,
    })
}

fn unique_name(e: sqlx::Error) -> Error {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            Error::Conflict("A target with this name already exists.".into())
        }
        _ => db_error(e),
    }
}

pub async fn create(
    pool: &DbPool,
    workspace_id: &str,
    created_by: &str,
    spec: TargetSpec,
) -> Result<SecurityTarget> {
    let spec = normalize(spec)?;
    let (id, at) = (otto_core::new_id().to_string(), now());
    sqlx::query(
        "INSERT INTO security_targets (id, workspace_id, name, spec_json, created_by, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(workspace_id)
    .bind(&spec.name)
    .bind(encode(&spec)?)
    .bind(created_by)
    .bind(&at)
    .bind(&at)
    .execute(pool)
    .await
    .map_err(unique_name)?;
    get(pool, &id)
        .await?
        .ok_or_else(|| Error::Internal("target vanished".into()))
}

pub async fn get(pool: &DbPool, id: &str) -> Result<Option<SecurityTarget>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, workspace_id, spec_json, confirmation_json, created_by, created_at, updated_at FROM security_targets WHERE id = ?",
    )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?;
    row.map(decode).transpose()
}

pub async fn list(pool: &DbPool, workspace_id: &str) -> Result<Vec<SecurityTarget>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, workspace_id, spec_json, confirmation_json, created_by, created_at, updated_at FROM security_targets WHERE workspace_id = ? ORDER BY name",
    )
    .bind(workspace_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    rows.into_iter().map(decode).collect()
}

/// Saves an edited spec; an edit to the scope (URL, private addresses,
/// methods, environment) clears the confirmation.
pub async fn update(pool: &DbPool, id: &str, spec: TargetSpec) -> Result<SecurityTarget> {
    let old = get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("target {id}")))?;
    let spec = normalize(spec)?;
    let keep = old.spec.scope() == spec.scope();
    sqlx::query(
        "UPDATE security_targets SET name = ?, spec_json = ?, updated_at = ?, \
         confirmation_json = CASE WHEN ? THEN confirmation_json END WHERE id = ?",
    )
    .bind(&spec.name)
    .bind(encode(&spec)?)
    .bind(now())
    .bind(keep)
    .bind(id)
    .execute(pool)
    .await
    .map_err(unique_name)?;
    get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("target {id}")))
}

/// Deletes the target, its profiles (cascade) and their Keychain items.
pub async fn delete(pool: &DbPool, secrets: &Arc<dyn SecretStore>, id: &str) -> Result<()> {
    let refs: Vec<String> =
        sqlx::query_scalar("SELECT secret_ref FROM security_auth_profiles WHERE target_id = ?")
            .bind(id)
            .fetch_all(pool)
            .await
            .map_err(db_error)?;
    sqlx::query("DELETE FROM security_targets WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    for key in refs {
        delete_async(secrets, &key).await?;
    }
    Ok(())
}

/// Resolves the target's host as a send would (cloud metadata and Otto's own
/// port always refused) and says what confirming would bind.
pub async fn resolve(spec: &TargetSpec) -> Result<Resolution> {
    let (_, addrs) = otto_netguard::resolve_checked_for(&spec.base_url, true)
        .await
        .map_err(Error::Forbidden)?;
    let mut addresses: Vec<IpAddr> = addrs.iter().map(|a| a.ip()).collect();
    addresses.sort();
    addresses.dedup();
    let private = addresses.iter().any(|ip| otto_netguard::is_blocked_ip(*ip));
    let refusal = (private && !spec.allow_private).then(|| {
        format!(
            "{} resolves to private addresses; allow private addresses to test it.",
            spec.host()
        )
    });
    Ok(Resolution {
        addresses,
        private,
        refusal,
    })
}

/// Binds the target to the addresses the person saw. They must equal a fresh
/// resolve (409 otherwise); a production host must be typed.
pub async fn confirm(
    pool: &DbPool,
    id: &str,
    by: &str,
    req: ConfirmTarget,
) -> Result<SecurityTarget> {
    let mut target = get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("target {id}")))?;
    if !req.acknowledged {
        return Err(Error::Invalid(
            "Confirm that you own this target and may test it.".into(),
        ));
    }
    if target.spec.environment == Environment::Production
        && req.typed_host.as_deref().map(str::trim) != Some(target.spec.host().as_str())
    {
        return Err(Error::Forbidden(
            "Type the production host name to confirm it.".into(),
        ));
    }
    target.spec.allow_private = req.allow_private;
    let fresh = resolve(&target.spec).await?;
    if let Some(refusal) = fresh.refusal {
        return Err(Error::Forbidden(refusal));
    }
    let mut seen = req.addresses;
    seen.sort();
    seen.dedup();
    if seen != fresh.addresses {
        return Err(Error::Conflict(
            "The host resolves to other addresses now; review them and confirm again.".into(),
        ));
    }
    let at = Utc::now();
    let conf = Confirmation {
        confirmed_by: by.to_string(),
        confirmed_at: at.to_rfc3339(),
        addresses: fresh.addresses,
        expires_at: (at + Duration::days(CONFIRMATION_DAYS)).to_rfc3339(),
    };
    set_confirmation(pool, id, Some(&target.spec), Some(&conf)).await?;
    get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("target {id}")))
}

/// Writes (or with `None` clears) a confirmation, and the spec when given.
pub(crate) async fn set_confirmation(
    pool: &DbPool,
    id: &str,
    spec: Option<&TargetSpec>,
    conf: Option<&Confirmation>,
) -> Result<()> {
    let spec = spec.map(encode).transpose()?;
    sqlx::query(
        "UPDATE security_targets SET confirmation_json = ?, spec_json = COALESCE(?, spec_json), \
         updated_at = ? WHERE id = ?",
    )
    .bind(conf.map(encode).transpose()?)
    .bind(spec)
    .bind(now())
    .bind(id)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_spec(base_url: &str) -> TargetSpec {
        TargetSpec {
            name: "test".into(),
            base_url: base_url.into(),
            environment: Environment::Staging,
            allow_private: true,
            allowed_methods: vec!["GET".into()],
            unsafe_methods_ok: false,
            path_excludes: vec![],
            rate_rps: 10.0,
            max_concurrency: 2,
            request_budget: 100,
            ..TargetSpec::default()
        }
    }

    #[test]
    fn scoped_url_allows_encoded_slashes_in_query_but_rejects_in_path() {
        let spec = test_spec("https://app.example.com");
        let u1 = spec.scoped_url("/login?next=%2Fhome", true).unwrap();
        assert_eq!(u1.as_str(), "https://app.example.com/login?next=%2Fhome");

        let u2 = spec.scoped_url("/files?p=..%2Fetc%2Fpasswd", true).unwrap();
        assert_eq!(
            u2.as_str(),
            "https://app.example.com/files?p=..%2Fetc%2Fpasswd"
        );

        let u3 = spec.scoped_url("/files?p=..%5Cwindows", true).unwrap();
        assert_eq!(u3.as_str(), "https://app.example.com/files?p=..%5Cwindows");

        // Encoded slash / backslash in path segment itself must still be rejected.
        assert!(matches!(
            spec.scoped_url("/api/%2e%2e%2fadmin", true),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            spec.scoped_url("/api/a%2fb", true),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            spec.scoped_url("/api/a%5cb", true),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            spec.scoped_url("/api/a\\b", true),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            spec.scoped_url("/api/ok#frag", true),
            Err(Error::Forbidden(_))
        ));
    }
}
