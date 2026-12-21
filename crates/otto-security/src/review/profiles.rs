//! Auth profiles: how the daemon logs in to a target as one of the person's
//! accounts and where it puts the session (docs/design/security-review-flow.md
//! §b). The secret (username + password, or a static token) lives only in the
//! Keychain under [`secret_key`]; rows and every view carry the reference
//! and a masked hint.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use otto_core::secrets::{delete_async, get_async, put_async, SecretStore};
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};

use crate::store::{db_error, encode, now};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Primary,
    /// The second account of cross-account (IDOR / BOLA) checks; one per target.
    Secondary,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Login,
    Static,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Json,
    Header,
    Cookie,
}

/// Where the session token is found in the login response: a JSON path
/// (`$.data.token`), a header name, or a cookie name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extract {
    pub from: Source,
    pub name: String,
}

/// The login request the person wrote: a path on the target and a body
/// template with `{{username}}`, `{{password}}` and `{{var}}` from `vars`
/// (non-secret, e.g. a tenant id; also substituted into the path).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoginSpec {
    pub method: String,
    pub path: String,
    /// `application/json` or `application/x-www-form-urlencoded`.
    pub content_type: String,
    pub body_template: String,
    pub vars: BTreeMap<String, String>,
    pub extract: Extract,
}

impl Default for LoginSpec {
    fn default() -> Self {
        Self {
            method: "POST".into(),
            path: String::new(),
            content_type: "application/json".into(),
            body_template: String::new(),
            vars: BTreeMap::new(),
            extract: Extract::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectAs {
    /// `Authorization: Bearer <token>`.
    #[default]
    Bearer,
    /// `<name>: <token>`.
    Header,
    /// `Cookie: <name>=<token>`.
    Cookie,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Inject {
    #[serde(rename = "as")]
    pub as_: InjectAs,
    pub name: String,
}

impl Inject {
    /// The request header that carries the credential.
    pub fn header_name(&self) -> String {
        match self.as_ {
            InjectAs::Bearer => "authorization".into(),
            InjectAs::Header => self.name.to_ascii_lowercase(),
            InjectAs::Cookie => "cookie".into(),
        }
    }

    pub fn header_value(&self, token: &str) -> String {
        match self.as_ {
            InjectAs::Bearer => format!("Bearer {token}"),
            InjectAs::Header => token.to_string(),
            InjectAs::Cookie => format!("{}={token}", self.name),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileSpec {
    pub name: String,
    pub role: Role,
    pub kind: Kind,
    /// Required for [`Kind::Login`].
    pub login: Option<LoginSpec>,
    pub inject: Inject,
    /// Paths that end the session; crawlers add them to the target's excludes.
    pub logout_paths: Vec<String>,
}

/// The Keychain value of a profile: never in a row, a view, a log or a prompt.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Secret {
    Login { username: String, password: String },
    Static { value: String },
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// The last login outcome (no value).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastLogin {
    pub at: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub detail: String,
}

/// What every read returns: the spec, `has_secret` and a masked hint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SecurityProfile {
    pub id: String,
    pub target_id: String,
    #[serde(flatten)]
    pub spec: ProfileSpec,
    pub has_secret: bool,
    pub username_hint: String,
    pub last_login: Option<LastLogin>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip)]
    pub(crate) secret_ref: String,
}

/// The Keychain key of a profile's secret.
pub fn secret_key(profile_id: &str) -> String {
    format!("security-auth-{profile_id}")
}

/// `member@site.com` → `me…@…`; a static token shows nothing.
fn hint(secret: &Secret) -> String {
    match secret {
        Secret::Login { username, .. } => {
            let head: String = username.chars().take(2).collect();
            format!("{head}…{}", if username.contains('@') { "@…" } else { "" })
        }
        Secret::Static { .. } => String::new(),
    }
}

fn validate(spec: &mut ProfileSpec, secret: Option<&Secret>) -> Result<()> {
    let invalid = |m: &str| Err(Error::Invalid(m.to_string()));
    spec.name = spec.name.trim().to_string();
    if spec.name.is_empty()
        || spec.name.len() > 64
        || !spec
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return invalid("A profile name is 1–64 letters, digits, '-', '_' or '.'.");
    }
    if spec.inject.as_ != InjectAs::Bearer
        && reqwest::header::HeaderName::from_bytes(spec.inject.name.as_bytes()).is_err()
    {
        return invalid("Name the header or cookie the session goes in.");
    }
    match (spec.kind, &spec.login, secret) {
        (Kind::Login, None, _) => return invalid("A login profile needs its login request."),
        (Kind::Login, _, Some(Secret::Static { .. })) => {
            return invalid("A login profile takes a username and password.")
        }
        (Kind::Static, _, Some(Secret::Login { .. })) => {
            return invalid("A static profile takes a token or header value.")
        }
        (Kind::Static, Some(_), _) => spec.login = None,
        _ => {}
    }
    if let Some(login) = &mut spec.login {
        login.method = login.method.trim().to_ascii_uppercase();
        if reqwest::Method::from_bytes(login.method.as_bytes()).is_err()
            || !login.path.starts_with('/')
        {
            return invalid("The login request needs a method and a path starting with '/'.");
        }
        if login.extract.name.trim().is_empty() {
            return invalid("Say where the login response carries the token.");
        }
    }
    Ok(())
}

type Row = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
);

fn decode(
    (id, target_id, spec, secret_ref, username_hint, last, created_at, updated_at): Row,
) -> Result<SecurityProfile> {
    let bad = |e: serde_json::Error| Error::Internal(format!("security profile {id}: {e}"));
    Ok(SecurityProfile {
        spec: serde_json::from_str(&spec).map_err(bad)?,
        last_login: last
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(bad)?,
        has_secret: !secret_ref.is_empty(),
        id,
        target_id,
        secret_ref,
        username_hint,
        created_at,
        updated_at,
    })
}

async fn check_secondary(
    pool: &DbPool,
    target_id: &str,
    spec: &ProfileSpec,
    except: &str,
) -> Result<()> {
    if spec.role != Role::Secondary {
        return Ok(());
    }
    let taken = list(pool, target_id)
        .await?
        .iter()
        .any(|p| p.id != except && p.spec.role == Role::Secondary);
    if taken {
        return Err(Error::Conflict(
            "This target already has a secondary account.".into(),
        ));
    }
    Ok(())
}

fn unique_name(e: sqlx::Error) -> Error {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            Error::Conflict("A profile with this name already exists on the target.".into())
        }
        _ => db_error(e),
    }
}

pub async fn create(
    pool: &DbPool,
    secrets: &Arc<dyn SecretStore>,
    target_id: &str,
    mut spec: ProfileSpec,
    secret: Secret,
) -> Result<SecurityProfile> {
    validate(&mut spec, Some(&secret))?;
    check_secondary(pool, target_id, &spec, "").await?;
    let (id, at) = (otto_core::new_id().to_string(), now());
    let key = secret_key(&id);
    put_async(secrets, &key, &encode(&secret)?).await?;
    let inserted = sqlx::query(
        "INSERT INTO security_auth_profiles \
         (id, target_id, name, spec_json, secret_ref, username_hint, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(target_id)
    .bind(&spec.name)
    .bind(encode(&spec)?)
    .bind(&key)
    .bind(hint(&secret))
    .bind(&at)
    .bind(&at)
    .execute(pool)
    .await;
    if let Err(e) = inserted {
        delete_async(secrets, &key).await?;
        return Err(unique_name(e));
    }
    get(pool, &id)
        .await?
        .ok_or_else(|| Error::Internal("profile vanished".into()))
}

/// Saves an edited profile; `secret: None` keeps the stored one. Any edit
/// clears the last login (and with it a "login failed" stop).
pub async fn update(
    pool: &DbPool,
    secrets: &Arc<dyn SecretStore>,
    id: &str,
    mut spec: ProfileSpec,
    secret: Option<Secret>,
) -> Result<SecurityProfile> {
    let old = get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("profile {id}")))?;
    validate(&mut spec, secret.as_ref())?;
    if secret.is_none() && spec.kind != old.spec.kind {
        return Err(Error::Invalid(
            "Changing the kind needs the new secret.".into(),
        ));
    }
    check_secondary(pool, &old.target_id, &spec, id).await?;
    let spec_json = encode(&spec)?;
    // The row is written pointing at the secret it goes with: a new secret
    // goes under a fresh Keychain key that replaces the old one only once the
    // UPDATE succeeded (R1) — a failed save (say, a duplicate name) leaves
    // both the stored secret and the spec as they were.
    let write_row = |secret_ref: String, hint: String| {
        let (spec_json, name) = (&spec_json, &spec.name);
        async move {
            sqlx::query(
                "UPDATE security_auth_profiles SET name = ?, spec_json = ?, secret_ref = ?, \
                 username_hint = ?, last_login_json = NULL, updated_at = ? WHERE id = ?",
            )
            .bind(name)
            .bind(spec_json)
            .bind(secret_ref)
            .bind(hint)
            .bind(now())
            .bind(id)
            .execute(pool)
            .await
            .map_err(unique_name)
            .map(|_| ())
        }
    };
    match &secret {
        Some(secret) => {
            let h = hint(secret);
            otto_core::secrets::swap_secret(
                secrets,
                &secret_key(id),
                Some(&old.secret_ref)
                    .filter(|r| !r.is_empty())
                    .map(String::as_str),
                &encode(secret)?,
                |r| write_row(r, h),
            )
            .await?
        }
        None => write_row(old.secret_ref.clone(), old.username_hint).await?,
    }
    get(pool, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("profile {id}")))
}

pub async fn get(pool: &DbPool, id: &str) -> Result<Option<SecurityProfile>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, target_id, spec_json, secret_ref, username_hint, last_login_json, created_at, updated_at FROM security_auth_profiles WHERE id = ?",
    )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?;
    row.map(decode).transpose()
}

pub async fn by_name(
    pool: &DbPool,
    target_id: &str,
    name: &str,
) -> Result<Option<SecurityProfile>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, target_id, spec_json, secret_ref, username_hint, last_login_json, created_at, updated_at FROM security_auth_profiles WHERE target_id = ? AND name = ?",
    )
    .bind(target_id)
    .bind(name)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    row.map(decode).transpose()
}

pub async fn list(pool: &DbPool, target_id: &str) -> Result<Vec<SecurityProfile>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, target_id, spec_json, secret_ref, username_hint, last_login_json, created_at, updated_at FROM security_auth_profiles WHERE target_id = ? ORDER BY name",
    )
    .bind(target_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    rows.into_iter().map(decode).collect()
}

pub async fn delete(pool: &DbPool, secrets: &Arc<dyn SecretStore>, id: &str) -> Result<()> {
    let Some(old) = get(pool, id).await? else {
        return Ok(());
    };
    sqlx::query("DELETE FROM security_auth_profiles WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    delete_async(secrets, &old.secret_ref).await
}

pub(crate) async fn load_secret(
    secrets: &Arc<dyn SecretStore>,
    profile: &SecurityProfile,
) -> Result<Secret> {
    let raw = get_async(secrets, &profile.secret_ref)
        .await?
        .ok_or_else(|| {
            Error::Conflict(format!(
                "The secret of profile {} is missing; enter it again.",
                profile.spec.name
            ))
        })?;
    serde_json::from_str(&raw)
        .map_err(|_| Error::Internal(format!("profile {}: unreadable secret", profile.spec.name)))
}

pub(crate) async fn record_login(pool: &DbPool, id: &str, last: &LastLogin) -> Result<()> {
    sqlx::query("UPDATE security_auth_profiles SET last_login_json = ? WHERE id = ?")
        .bind(encode(last)?)
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}
