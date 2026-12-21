//! Account service: CRUD over `AwsAccountsRepo` + Keychain secrets, the env
//! builder every service module goes through, `test` (`sts
//! get-caller-identity`), the cached per-service permission probe, and
//! `login` (an `aws sso login` PTY session via `Spawner::spawn_command`).
//!
//! Secrets: access-keys accounts keep `{"secret_access_key", "session_token"}`
//! as JSON in the Keychain under `aws-<id>`; the DB row only holds the
//! (non-secret) access-key id in `params_json`. Credentials reach the CLI as
//! **environment variables** on each subprocess — Otto never writes `~/.aws`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::domain::{Environment, Session};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_pty::CommandSpec;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::cli::{self, CliOutput, StderrClass, DEFAULT_TIMEOUT, PROBE_TIMEOUT};
use crate::install;
use crate::AwsCtx;
use otto_connections::Spawner;
use otto_state::{AwsAccountPatch, AwsAccountRow, AwsAccountsRepo, NewAwsAccount};

/// The AWS CLI value that reads a parameter from the child's stdin (the CLI
/// loads any `file://` parameter); see [`AwsService::run_json_stdin`].
pub const STDIN_PARAM: &str = "file:///dev/stdin";

/// Permission-probe cache TTL (§1).
pub const PERMISSIONS_TTL: Duration = Duration::from_secs(10 * 60);
/// Assume-role temp creds are requested with the default 1 h lifetime; we
/// refresh a few minutes early.
const ASSUME_ROLE_TTL: Duration = Duration::from_secs(55 * 60);

// ---------------------------------------------------------------------------
// DTOs (contract §2.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    Profile,
    AccessKeys,
}

impl AuthMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "profile" => Some(Self::Profile),
            "access_keys" => Some(Self::AccessKeys),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::AccessKeys => "access_keys",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsIdentity {
    pub account: String,
    pub arn: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PermState {
    Allowed,
    Denied,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsServicePerms {
    pub s3: PermState,
    pub sqs: PermState,
    pub ec2: PermState,
    pub athena: PermState,
    pub eks: PermState,
    /// Added after the first release — cached `permissions_json` snapshots
    /// without it deserialize as `unknown`.
    #[serde(default)]
    pub rds: PermState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsPermissions {
    pub checked_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<AwsIdentity>,
    pub services: AwsServicePerms,
    pub login_required: bool,
}

/// `AwsAccount` — never includes secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwsAccount {
    /// Opaque precondition even for callers without configuration visibility.
    #[serde(default)]
    pub target_revision: String,
    #[serde(default)]
    pub principal_revision: Option<String>,
    pub id: Id,
    pub name: String,
    pub auth_mode: AuthMode,
    pub profile: Option<String>,
    pub region: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_arn: Option<String>,
    /// Custom service endpoint (`params_json.endpoint_url`) — LocalStack, VPC
    /// interface endpoints, S3-compatible stores. Injected as
    /// `AWS_ENDPOINT_URL` into every subprocess when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    pub environment: Environment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<AwsIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<AwsPermissions>,
    /// When the sign-in ends (SSO token / exported temporary credentials) —
    /// the UI warns ahead of time. Filled by the list/get handlers.
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub session: Option<crate::creds::SessionInfo>,
    pub created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

pub(crate) fn target_revision(row: &AwsAccountRow) -> String {
    use ring::digest::{digest, SHA256};
    let input = serde_json::json!([
        row.id,
        row.updated_at,
        row.environment,
        row.region,
        row.identity
    ]);
    let hash = digest(&SHA256, input.to_string().as_bytes());
    u128::from_be_bytes(hash.as_ref()[..16].try_into().expect("SHA256 prefix")).to_string()
}

fn principal(i: &AwsIdentity) -> (&str, &str) {
    if i.arn.contains(":assumed-role/") {
        (
            i.arn.rsplit_once('/').map_or(i.arn.as_str(), |v| v.0),
            i.user_id.split(':').next().unwrap_or_default(),
        )
    } else {
        (&i.arn, &i.user_id)
    }
}

pub(crate) fn principal_revision(row: &AwsAccountRow) -> Option<String> {
    let id: AwsIdentity = serde_json::from_value(row.identity.clone()?).ok()?;
    let input = serde_json::json!([row.id, id.account, principal(&id)]);
    let hash = ring::digest::digest(&ring::digest::SHA256, input.to_string().as_bytes());
    Some(u128::from_be_bytes(hash.as_ref()[..16].try_into().expect("SHA256 prefix")).to_string())
}

// STS varies the session suffix on renewal. The role path AND stable user id
// prefix must match so deleting and recreating the same role also trips this.
fn same_principal(saved: &AwsIdentity, now: &AwsIdentity) -> bool {
    !saved.account.is_empty()
        && !saved.arn.is_empty()
        && saved.account == now.account
        && principal(saved) == principal(now)
}

impl AwsAccount {
    pub fn redact_configuration(&mut self) {
        self.profile = None;
        self.access_key_id = None;
        self.role_arn = None;
        self.endpoint_url = None;
        self.identity = None;
        self.permissions = None;
        self.created_by = None;
    }

    pub fn from_row(r: &AwsAccountRow) -> Self {
        let str_param = |k: &str| {
            r.params
                .get(k)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        Self {
            target_revision: target_revision(r),
            principal_revision: principal_revision(r),
            id: r.id.clone(),
            name: r.name.clone(),
            auth_mode: AuthMode::parse(&r.auth_mode).unwrap_or(AuthMode::Profile),
            profile: r.profile.clone(),
            region: r.region.clone(),
            access_key_id: str_param("access_key_id"),
            role_arn: str_param("role_arn"),
            endpoint_url: str_param("endpoint_url"),
            environment: r.environment,
            color: str_param("color"),
            identity: r
                .identity
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            permissions: r
                .permissions
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            session: None,
            created_by: r.created_by.clone(),
            created_at: r.created_at,
            updated_at: r.updated_at,
            last_used_at: r.last_used_at,
        }
    }
}

/// Body of `POST /aws/accounts` and (all-optional) `PATCH /aws/accounts/{id}`.
/// Secret fields omitted on PATCH ⇒ keep the stored secret.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpsertAwsAccountReq {
    pub name: Option<String>,
    pub auth_mode: Option<AuthMode>,
    pub profile: Option<String>,
    pub region: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub session_token: Option<String>,
    pub role_arn: Option<String>,
    /// Optional custom endpoint (`http(s)://…`; plain `http` only for loopback
    /// hosts). On PATCH an empty string clears it, omitted keeps it.
    pub endpoint_url: Option<String>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AwsTestResp {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<AwsIdentity>,
    pub login_required: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginReq {
    pub workspace_id: Id,
}

/// Keychain payload for access-keys accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct KeySecret {
    secret_access_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_token: Option<String>,
}

/// Merge an updated access-key secret with the existing Keychain entry.
///
/// An explicit empty `session_token` always clears the stored token. Rotating
/// either `access_key_id` or `secret_access_key` without supplying a new
/// `session_token` also clears the old token because AWS session tokens are
/// bound to the temporary key pair they were minted with (UX #84).
/// Only treat a key edit as rotation when the access key ID or secret key
/// actually differs from the stored credential.
fn keys_were_rotated(
    akid_changed: bool,
    existing: Option<&KeySecret>,
    new_sk: Option<&str>,
) -> bool {
    akid_changed || new_sk.is_some_and(|sk| existing.is_none_or(|e| e.secret_access_key != sk))
}

fn merge_key_secret(
    existing: Option<&KeySecret>,
    new_secret_access_key: Option<&str>,
    new_session_token: Option<&str>,
    keys_rotated: bool,
) -> KeySecret {
    KeySecret {
        secret_access_key: new_secret_access_key
            .map(str::to_string)
            .or_else(|| existing.map(|e| e.secret_access_key.clone()))
            .unwrap_or_default(),
        session_token: match new_session_token {
            Some(t) if t.trim().is_empty() => None,
            Some(t) => Some(t.trim().to_string()),
            None if keys_rotated => None,
            None => existing.and_then(|e| e.session_token.clone()),
        },
    }
}

fn secret_ref_for(id: &Id) -> String {
    format!("aws-{id}")
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Static credentials as the CLI wants them in the environment (the shared
/// `otto_core::aws_env` type, so otto-k8s builds the same env).
pub use otto_core::aws_env::AwsStaticCreds as StaticCreds;

/// Validate a caller-supplied custom endpoint: `http://` / `https://` only
/// (no `ws`/`grpc`/`file`), plain `http` only for loopback hosts (the same
/// rule as `otto_netguard::require_tls_or_loopback` — credentials would
/// otherwise travel unencrypted), no whitespace / control characters.
/// Returns the normalised URL (trimmed, trailing `/` dropped).
pub fn validate_endpoint_url(raw: &str) -> Result<String> {
    let s = raw.trim().trim_end_matches('/').to_string();
    if s.len() > 512 {
        return Err(Error::Invalid("endpoint_url is too long (max 512)".into()));
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::Invalid(
            "endpoint_url must not contain whitespace".into(),
        ));
    }
    let lower = s.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(Error::Invalid(
            "endpoint_url must be an http:// or https:// URL (e.g. http://localhost:4566)".into(),
        ));
    }
    otto_netguard::require_tls_or_loopback(&s)
        .map_err(|e| Error::Invalid(format!("endpoint_url: {e}")))?;
    Ok(s)
}

/// The env every `aws` subprocess gets (§1 "Auth injection") — the shared
/// [`otto_core::aws_env::build_aws_env`] (otto-k8s's EKS credential plugin
/// gets the same env). Profile mode sets `AWS_PROFILE`; keys mode sets the
/// three `AWS_*` credential vars; a custom `endpoint_url` becomes
/// `AWS_ENDPOINT_URL`. A stray daemon `AWS_PROFILE` must be REMOVED by the
/// spawn, never blanked ([`otto_core::aws_env::AWS_ENV_REMOVE`]):
/// `cli::run_raw` and the S3 download spawn strip it before applying this env.
pub fn build_env(
    mode: AuthMode,
    profile: Option<&str>,
    region: &str,
    creds: Option<&StaticCreds>,
    endpoint_url: Option<&str>,
) -> Vec<(String, String)> {
    use otto_core::aws_env::{build_aws_env, AwsEnvAuth};
    let auth = match mode {
        AuthMode::Profile => AwsEnvAuth::Profile(profile),
        AuthMode::AccessKeys => AwsEnvAuth::AccessKeys(creds),
    };
    build_aws_env(auth, region, endpoint_url)
}

/// Add static creds to a profile-mode env. `AWS_PROFILE` stays: env
/// credentials win over the profile's credential source while the profile
/// keeps supplying its other settings.
pub fn push_creds(env: &mut Vec<(String, String)>, c: &StaticCreds) {
    env.retain(|(k, _)| {
        !matches!(
            k.as_str(),
            "AWS_ACCESS_KEY_ID" | "AWS_SECRET_ACCESS_KEY" | "AWS_SESSION_TOKEN"
        )
    });
    env.push(("AWS_ACCESS_KEY_ID".into(), c.access_key_id.clone()));
    env.push(("AWS_SECRET_ACCESS_KEY".into(), c.secret_access_key.clone()));
    if let Some(t) = &c.session_token {
        env.push(("AWS_SESSION_TOKEN".into(), t.clone()));
    }
}

/// `sts get-caller-identity` JSON → `AwsIdentity`.
pub fn parse_identity(v: &serde_json::Value) -> Option<AwsIdentity> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Some(AwsIdentity {
        account: s("Account")?,
        arn: s("Arn")?,
        user_id: s("UserId").unwrap_or_default(),
    })
}

/// Classify one probe outcome (§1 "Permission probe"). The second tuple
/// element flags a login-required stderr so the caller can raise
/// `login_required` on the whole result.
pub fn classify_probe(out: &Result<CliOutput>) -> (PermState, bool) {
    match out {
        Ok(o) if o.ok() => (PermState::Allowed, false),
        Ok(o) => match cli::classify_stderr(&o.stderr) {
            StderrClass::AccessDenied => (PermState::Denied, false),
            StderrClass::LoginRequired => (PermState::Unknown, true),
            StderrClass::Other => (PermState::Unknown, false),
        },
        Err(_) => (PermState::Unknown, false),
    }
}

/// Region resolution: `?region=` override (validated to a sane shape) or the
/// account's own.
pub fn resolve_region<'a>(account: &'a AwsAccountRow, over: Option<&'a str>) -> Result<&'a str> {
    match over.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => {
            if r.len() > 32 || !r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err(Error::Invalid(format!("invalid region '{r}'")));
            }
            Ok(r)
        }
        None => Ok(account.region.as_str()),
    }
}

// ---------------------------------------------------------------------------
// Assume-role cache (process-wide; keyed by account id)
// ---------------------------------------------------------------------------

struct AssumedCreds {
    creds: StaticCreds,
    fetched: Instant,
    expiry: Option<DateTime<Utc>>,
}

fn assume_cache() -> &'static Mutex<HashMap<Id, AssumedCreds>> {
    static CACHE: OnceLock<Mutex<HashMap<Id, AssumedCreds>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn assume_cache_get(id: &Id) -> Option<StaticCreds> {
    let map = assume_cache().lock().unwrap_or_else(|p| p.into_inner());
    map.get(id)
        .filter(|a| {
            a.fetched.elapsed() < ASSUME_ROLE_TTL && a.expiry.is_none_or(|exp| exp > Utc::now())
        })
        .map(|a| a.creds.clone())
}

pub(crate) fn assumed_expiry(id: &Id) -> Option<DateTime<Utc>> {
    assume_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id)
        .filter(|a| a.fetched.elapsed() < ASSUME_ROLE_TTL)?
        .expiry
}

fn assume_cache_put(id: &Id, creds: StaticCreds, expiry: Option<DateTime<Utc>>) {
    let mut map = assume_cache().lock().unwrap_or_else(|p| p.into_inner());
    map.insert(
        id.clone(),
        AssumedCreds {
            creds,
            fetched: Instant::now(),
            expiry,
        },
    );
}

fn assume_cache_evict(id: &Id) {
    let mut map = assume_cache().lock().unwrap_or_else(|p| p.into_inner());
    map.remove(id);
}

/// Per-(kind, account) single-flight lock for the credential miss paths
/// (`configure export-credentials`, `sts assume-role`). An all-regions
/// fan-out starts up to six calls at once; on a cold or expired account each
/// would otherwise run its own export (= its own SSO `GetRoleCredentials`).
/// The first caller fetches, the rest wait and re-read the cache.
fn cred_lock(kind: &'static str, id: &Id) -> Arc<tokio::sync::Mutex<()>> {
    type Locks = Mutex<HashMap<(&'static str, Id), Arc<tokio::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    // Bounded: drop locks nobody is holding or waiting on.
    map.retain(|_, l| Arc::strong_count(l) > 1);
    map.entry((kind, id.clone())).or_default().clone()
}

/// How often a successful call may write `last_used_at` per account. The
/// Logs tail / Insights pollers run a call every 1–2 s; one SQLite write a
/// minute is plenty for a "last used" column.
const TOUCH_INTERVAL: Duration = Duration::from_secs(60);

/// `true` when `id`'s `last_used_at` is due for a write (and records it).
pub(crate) fn touch_due(id: &Id) -> bool {
    static LAST: OnceLock<Mutex<HashMap<Id, Instant>>> = OnceLock::new();
    let mut map = LAST
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    match map.get(id) {
        Some(at) if at.elapsed() < TOUCH_INTERVAL => false,
        _ => {
            map.insert(id.clone(), Instant::now());
            true
        }
    }
}

/// `sts assume-role` JSON → temp creds.
pub fn parse_assumed(v: &serde_json::Value) -> Option<StaticCreds> {
    let c = v.get("Credentials")?;
    let s = |k: &str| c.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Some(StaticCreds {
        access_key_id: s("AccessKeyId")?,
        secret_access_key: s("SecretAccessKey")?,
        session_token: s("SessionToken"),
    })
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/// Cheap to construct per request (holds only handles).
#[derive(Clone)]
pub struct AwsService {
    pool: otto_state::DbPool,
    pub repo: AwsAccountsRepo,
    secrets: Arc<dyn SecretStore>,
    events: broadcast::Sender<Event>,
    pub data_dir: PathBuf,
    spawner: Arc<dyn Spawner>,
    native: crate::native::Mode,
    verified: Option<VerifiedEnv>,
}

#[derive(Clone)]
struct VerifiedEnv {
    id: Id,
    region: String,
    values: Vec<(String, String)>,
}

impl AwsService {
    /// Resolve the actual principal at dispatch, without updating the expected
    /// identity on failure. Reuse the exact resolved credential environment.
    pub(crate) async fn verified_for(
        mut self,
        a: &AwsAccountRow,
        region: Option<&str>,
        revision: Option<&str>,
        user: &otto_core::domain::User,
    ) -> Result<Self> {
        if revision.is_some_and(|r| r != target_revision(a)) {
            return Err(Error::Invalid(
                "AWS target changed. Reload the account and confirm again.".into(),
            ));
        }
        let saved = AwsAccount::from_row(a).identity.ok_or_else(|| {
            Error::Invalid("AWS identity unavailable. Test this account before continuing.".into())
        })?;
        // A profile can be repointed independently of the Otto account.
        crate::creds::evict(&a.id);
        assume_cache_evict(&a.id);
        let values = self.env_for(a, region).await?;
        self.verified = Some(VerifiedEnv {
            id: a.id.clone(),
            region: resolve_region(a, region)?.into(),
            values,
        });
        let raw = self
            .run_json(a, region, &["sts", "get-caller-identity"])
            .await?;
        let actual = parse_identity(&raw)
            .ok_or_else(|| Error::Upstream("Could not verify the AWS caller with STS.".into()))?;
        if !same_principal(&saved, &actual) {
            let detail = if crate::access::can_configure(&self.pool, user, &a.id).await? {
                format!("Resolved to {} · {}. ", actual.account, actual.arn)
            } else {
                String::new()
            };
            return Err(Error::Invalid(format!("AWS account or role changed. Action blocked. {detail}Review the account settings and reload.")));
        }
        Ok(self)
    }

    pub fn from_ctx(ctx: &dyn AwsCtx) -> Self {
        Self {
            pool: ctx.pool(),
            repo: AwsAccountsRepo::new(ctx.pool()),
            secrets: ctx.secrets().clone(),
            events: ctx.events().clone(),
            data_dir: ctx.data_dir().to_path_buf(),
            spawner: ctx.spawner().clone(),
            native: ctx.aws_native(),
            verified: None,
        }
    }

    /// F2d: static creds + region for an in-process SigV4 call, built from the
    /// same env a CLI child would get (cached exported / assumed / Keychain
    /// creds). `None` ⇒ use the CLI (no static keys, custom endpoint, native
    /// calls disabled).
    pub async fn native_target(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
    ) -> Result<Option<crate::native::Target>> {
        if self.native == crate::native::Mode::Off {
            return Ok(None);
        }
        let env = self.env_for(account, region).await?;
        Ok(crate::native::target_from_env(&self.native, &env))
    }

    /// Record a successful call against `account` (rate-limited write).
    pub(crate) async fn touch(&self, account: &AwsAccountRow) {
        if touch_due(&account.id) {
            self.repo.touch_used(&account.id).await;
        }
    }

    /// The `aws` binary, or the contract's `not installed` error.
    pub fn bin(&self) -> Result<PathBuf> {
        // `locate` stats every `$PATH` entry; every CLI call asks. Reuse the
        // last answer for a minute (re-checked with one stat), so an install
        // or uninstall is still picked up quickly. An explicit override is
        // authoritative and cheap — always honoured as-is.
        type BinCache = Mutex<Option<(PathBuf, PathBuf, Instant)>>;
        static CACHE: OnceLock<BinCache> = OnceLock::new();
        const BIN_TTL: Duration = Duration::from_secs(60);
        let not_installed = || Error::Invalid(cli::NOT_INSTALLED_MSG.into());
        if std::env::var_os(install::BIN_ENV).is_some() {
            return install::locate(&self.data_dir).ok_or_else(not_installed);
        }
        let cache = CACHE.get_or_init(|| Mutex::new(None));
        if let Some((dir, bin, at)) = cache.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            if dir == &self.data_dir && at.elapsed() < BIN_TTL && bin.is_file() {
                return Ok(bin.clone());
            }
        }
        let bin = install::locate(&self.data_dir).ok_or_else(not_installed)?;
        *cache.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((self.data_dir.clone(), bin.clone(), Instant::now()));
        Ok(bin)
    }

    fn emit(&self, account_id: &Id, deleted: bool) {
        // A changed account (profile, region, keys…) must not be answered
        // from a cached all-regions list built with the old settings.
        crate::regions::invalidate(account_id);
        let _ = self.events.send(Event::AwsAccountUpdated {
            account_id: account_id.clone(),
            deleted,
        });
    }

    // ----- CRUD -------------------------------------------------------------

    pub async fn list(&self) -> Result<Vec<AwsAccount>> {
        Ok(self
            .repo
            .list()
            .await?
            .iter()
            .map(AwsAccount::from_row)
            .collect())
    }

    pub async fn get_row(&self, id: &Id) -> Result<AwsAccountRow> {
        self.repo.get(id).await
    }

    pub async fn get(&self, id: &Id) -> Result<AwsAccount> {
        Ok(AwsAccount::from_row(&self.repo.get(id).await?))
    }

    pub async fn create(&self, creator: &Id, req: UpsertAwsAccountReq) -> Result<AwsAccount> {
        let user = otto_state::UsersRepo::new(self.pool.clone())
            .get(creator)
            .await?;
        crate::access::require_setup_authority(&user)?;
        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Invalid("name is required".into()))?
            .to_string();
        let mode = req.auth_mode.ok_or_else(|| {
            Error::Invalid("auth_mode is required ('profile' | 'access_keys')".into())
        })?;
        let region = req
            .region
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("us-east-1")
            .to_string();
        let mut params = serde_json::Map::new();
        let mut profile = None;
        let mut secret: Option<KeySecret> = None;
        match mode {
            AuthMode::Profile => {
                let p = req
                    .profile
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Invalid("profile mode needs 'profile'".into()))?;
                profile = Some(p.to_string());
            }
            AuthMode::AccessKeys => {
                let akid = req
                    .access_key_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Error::Invalid("access_keys mode needs 'access_key_id'".into())
                    })?;
                let sk = req
                    .secret_access_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Error::Invalid("access_keys mode needs 'secret_access_key'".into())
                    })?;
                params.insert("access_key_id".into(), akid.into());
                secret = Some(KeySecret {
                    secret_access_key: sk.to_string(),
                    session_token: req
                        .session_token
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                });
            }
        }
        if let Some(r) = req
            .role_arn
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.insert("role_arn".into(), r.into());
        }
        if let Some(u) = req
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.insert("endpoint_url".into(), validate_endpoint_url(u)?.into());
        }
        if let Some(c) = req
            .color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.insert("color".into(), c.into());
        }
        let row = self
            .repo
            .create(NewAwsAccount {
                name,
                auth_mode: mode.as_str().into(),
                profile,
                region,
                params: serde_json::Value::Object(params),
                secret_ref: None,
                environment: req.environment.unwrap_or_default(),
                created_by: Some(creator.clone()),
            })
            .await?;
        let user = otto_state::UsersRepo::new(self.pool.clone())
            .get(creator)
            .await?;
        crate::access::initialize(&self.pool, &user, &row.id).await?;
        let row = if let Some(s) = secret {
            let sref = secret_ref_for(&row.id);
            otto_core::secrets::put_async(&self.secrets, &sref, &serde_json::to_string(&s)?)
                .await?;
            self.repo
                .update(
                    &row.id,
                    AwsAccountPatch {
                        secret_ref: Some(Some(sref)),
                        ..Default::default()
                    },
                )
                .await?
        } else {
            row
        };
        // Best-effort identity — a wrong key or an expired SSO login must not
        // block saving the account (the card shows "Sign in" instead).
        let _ = self.probe_identity(&row).await;
        self.emit(&row.id, false);
        self.get(&row.id).await
    }

    pub async fn update(
        &self,
        id: &Id,
        user: &otto_core::domain::User,
        mut req: UpsertAwsAccountReq,
    ) -> Result<AwsAccount> {
        crate::access::check(&self.pool, user, id, "configure", None).await?;
        let cur = self.repo.get(id).await?;
        if !otto_core::auth::root_authority(user) {
            let current = AwsAccount::from_row(&cur);
            let changed = |value: &Option<String>, existing: Option<&str>| {
                value
                    .as_deref()
                    .is_some_and(|v| v.trim() != existing.unwrap_or(""))
            };
            if req.auth_mode.is_some_and(|mode| mode != current.auth_mode)
                || changed(&req.profile, current.profile.as_deref())
                || changed(&req.access_key_id, current.access_key_id.as_deref())
                || changed(&req.role_arn, current.role_arn.as_deref())
                || changed(&req.endpoint_url, current.endpoint_url.as_deref())
                || changed(&req.region, Some(&current.region))
                || req
                    .environment
                    .is_some_and(|environment| environment != current.environment)
                || req
                    .secret_access_key
                    .as_deref()
                    .is_some_and(|secret| !secret.trim().is_empty())
                || req.session_token.is_some()
            {
                return Err(Error::Forbidden(
                    "only root can change AWS identity or execution configuration".into(),
                ));
            }
            // Do not rewrite credentials (or probe native configuration) when
            // a full form submits its unchanged identity fields.
            let mut params = cur.params.as_object().cloned().unwrap_or_default();
            if let Some(color) = req.color {
                if color.trim().is_empty() {
                    params.remove("color");
                } else {
                    params.insert("color".into(), color.trim().into());
                }
            }
            self.repo
                .update(
                    id,
                    AwsAccountPatch {
                        name: req
                            .name
                            .take()
                            .map(|name| name.trim().to_string())
                            .filter(|name| !name.is_empty()),
                        params: Some(serde_json::Value::Object(params)),
                        ..Default::default()
                    },
                )
                .await?;
            self.emit(id, false);
            return self.get(id).await;
        }
        let mode = req
            .auth_mode
            .or_else(|| AuthMode::parse(&cur.auth_mode))
            .unwrap_or(AuthMode::Profile);
        let mut params = cur.params.as_object().cloned().unwrap_or_default();
        let mut patch = AwsAccountPatch {
            name: req
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            region: req
                .region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            environment: req.environment,
            ..Default::default()
        };
        if req.auth_mode.is_some() {
            patch.auth_mode = Some(mode.as_str().into());
        }
        if let Some(c) = &req.color {
            if c.trim().is_empty() {
                params.remove("color");
            } else {
                params.insert("color".into(), c.trim().into());
            }
        }
        if let Some(r) = &req.role_arn {
            if r.trim().is_empty() {
                params.remove("role_arn");
            } else {
                params.insert("role_arn".into(), r.trim().into());
            }
            assume_cache_evict(id);
            crate::creds::evict(id);
        }
        if let Some(u) = &req.endpoint_url {
            if u.trim().is_empty() {
                params.remove("endpoint_url");
            } else {
                params.insert("endpoint_url".into(), validate_endpoint_url(u)?.into());
            }
            // Assumed creds were minted against the old endpoint's STS.
            assume_cache_evict(id);
            crate::creds::evict(id);
        }
        match mode {
            AuthMode::Profile => {
                let p = req
                    .profile
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| cur.profile.clone())
                    .ok_or_else(|| Error::Invalid("profile mode needs 'profile'".into()))?;
                patch.profile = Some(Some(p));
                if req.auth_mode.is_some() && cur.auth_mode != "profile" {
                    // Switching away from keys: drop the secret.
                    if let Some(sref) = &cur.secret_ref {
                        let _ = otto_core::secrets::delete_async(&self.secrets, sref).await;
                    }
                    patch.secret_ref = Some(None);
                    params.remove("access_key_id");
                }
            }
            AuthMode::AccessKeys => {
                let prev_akid = params
                    .get("access_key_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let mut akid_changed = false;
                if let Some(a) = req
                    .access_key_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    akid_changed = prev_akid.as_deref() != Some(a);
                    params.insert("access_key_id".into(), a.into());
                }
                if !params.contains_key("access_key_id") {
                    return Err(Error::Invalid(
                        "access_keys mode needs 'access_key_id'".into(),
                    ));
                }
                let sref = cur.secret_ref.clone().unwrap_or_else(|| secret_ref_for(id));
                let existing: Option<KeySecret> =
                    otto_core::secrets::get_async(&self.secrets, &sref)
                        .await?
                        .and_then(|s| serde_json::from_str(&s).ok());
                let new_sk = req
                    .secret_access_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if new_sk.is_none() && existing.is_none() {
                    return Err(Error::Invalid(
                        "access_keys mode needs 'secret_access_key'".into(),
                    ));
                }
                let keys_rotated = keys_were_rotated(akid_changed, existing.as_ref(), new_sk);
                let merged = merge_key_secret(
                    existing.as_ref(),
                    new_sk,
                    req.session_token.as_deref(),
                    keys_rotated,
                );
                otto_core::secrets::put_async(
                    &self.secrets,
                    &sref,
                    &serde_json::to_string(&merged)?,
                )
                .await?;
                patch.secret_ref = Some(Some(sref));
                if req.auth_mode.is_some() && cur.auth_mode != "access_keys" {
                    patch.profile = Some(None);
                }
                assume_cache_evict(id);
                crate::creds::evict(id);
            }
        }
        patch.params = Some(serde_json::Value::Object(params));
        let row = self.repo.update(id, patch).await?;
        let _ = self.probe_identity(&row).await;
        self.emit(id, false);
        self.get(id).await
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        let cur = self.repo.get(id).await?;
        if let Some(sref) = &cur.secret_ref {
            let _ = otto_core::secrets::delete_async(&self.secrets, sref).await;
        }
        assume_cache_evict(id);
        crate::creds::evict(id);
        self.repo.delete(id).await?;
        self.emit(id, true);
        Ok(())
    }

    // ----- Env / run --------------------------------------------------------

    /// Static creds for a keys-mode account (from the Keychain).
    async fn static_creds(&self, account: &AwsAccountRow) -> Result<StaticCreds> {
        let akid = account
            .params
            .get("access_key_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Invalid("account has no access_key_id".into()))?
            .to_string();
        let sref = account
            .secret_ref
            .as_deref()
            .ok_or_else(|| Error::Invalid("account has no stored secret".into()))?;
        let raw = otto_core::secrets::get_async(&self.secrets, sref)
            .await?
            .ok_or_else(|| Error::Invalid("login required: the stored secret key is missing from the Keychain — re-enter the access keys".into()))?;
        let ks: KeySecret = serde_json::from_str(&raw)?;
        Ok(StaticCreds {
            access_key_id: akid,
            secret_access_key: ks.secret_access_key,
            session_token: ks.session_token,
        })
    }

    /// Build the subprocess env for `account` (§1), running `sts assume-role`
    /// (cached ~1 h) when `params.role_arn` is set.
    pub async fn env_for(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let region = resolve_region(account, region)?;
        if let Some(v) = &self.verified {
            if v.id != account.id || v.region != region {
                return Err(Error::Invalid("Verified AWS target changed".into()));
            }
            return Ok(v.values.clone());
        }
        let mode = AuthMode::parse(&account.auth_mode).unwrap_or(AuthMode::Profile);
        let base_creds = match mode {
            AuthMode::Profile => None,
            AuthMode::AccessKeys => Some(self.static_creds(account).await?),
        };
        let endpoint = endpoint_url_of(account);
        let mut base = build_env(
            mode,
            account.profile.as_deref(),
            region,
            base_creds.as_ref(),
            endpoint,
        );
        if let (AuthMode::Profile, Some(profile)) = (mode, account.profile.as_deref()) {
            if let Some(c) = self.exported_creds(account, profile, &base).await? {
                push_creds(&mut base, &c);
            }
        }
        let role_arn = account
            .params
            .get("role_arn")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let Some(role_arn) = role_arn else {
            return Ok(base);
        };
        // Profile-mode accounts whose profile already carries `role_arn` let the
        // CLI chain roles itself; an explicit params.role_arn on top is the
        // "assume this from the base creds" case, handled here.
        let _assume_guard;
        let cached = match assume_cache_get(&account.id) {
            Some(c) => Some(c),
            None => {
                _assume_guard = cred_lock("assume", &account.id).lock_owned().await;
                assume_cache_get(&account.id)
            }
        };
        let creds = match cached {
            Some(c) => c,
            None => {
                let bin = self.bin()?;
                let session_name = role_session_name(&account.id);
                let args: Vec<String> = [
                    "sts",
                    "assume-role",
                    "--role-arn",
                    role_arn,
                    "--role-session-name",
                    &session_name,
                    "--output",
                    "json",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();
                let v = cli::run_json(&bin, &args, &base, DEFAULT_TIMEOUT).await.map_err(|e| match e {
                    Error::Forbidden(msg) => Error::Forbidden(format!("Final AssumeRole failed. Check the source identity and the target role trust policy. {msg}")),
                    Error::Invalid(msg) if msg.starts_with("login required") => Error::Invalid(format!("{msg} (source credentials for AssumeRole)")),
                    other => other,
                })?;
                let c = parse_assumed(&v).ok_or_else(|| {
                    Error::Upstream("sts assume-role returned no Credentials".into())
                })?;
                let expiry = v
                    .pointer("/Credentials/Expiration")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse().ok());
                assume_cache_put(&account.id, c.clone(), expiry);
                c
            }
        };
        Ok(build_env(
            AuthMode::AccessKeys,
            None,
            region,
            Some(&creds),
            endpoint,
        ))
    }

    /// A-5: the profile's credentials, exported once and cached until shortly
    /// before they expire (`creds.rs`). `Ok(None)` ⇒ let the child resolve the
    /// profile itself (old CLI without `export-credentials`, or a recent
    /// non-credential failure). A credential failure is returned as the
    /// `login required:` error, naming the profile and the fix.
    async fn exported_creds(
        &self,
        account: &AwsAccountRow,
        profile: &str,
        base: &[(String, String)],
    ) -> Result<Option<StaticCreds>> {
        if let Some(c) = crate::creds::get(&account.id, profile) {
            return Ok(Some(c));
        }
        if crate::creds::recently_failed(&account.id) {
            return Ok(None);
        }
        // Single-flight: whoever got here first exports; the rest re-check.
        let _guard = cred_lock("export", &account.id).lock_owned().await;
        if let Some(c) = crate::creds::get(&account.id, profile) {
            return Ok(Some(c));
        }
        if crate::creds::recently_failed(&account.id) {
            return Ok(None);
        }
        let bin = self.bin()?;
        let args: Vec<String> = [
            "configure",
            "export-credentials",
            "--profile",
            profile,
            "--format",
            "process",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let out = match cli::run_raw(&bin, &args, base, PROBE_TIMEOUT, None).await {
            Ok(out) => out,
            // A missing binary is a setup problem every call reports anyway.
            Err(Error::Invalid(m)) if m.contains("not installed") => return Err(Error::Invalid(m)),
            // A hung / failed export must never block the call itself: back off
            // and let the child resolve the profile as before.
            Err(e) => {
                tracing::debug!(account = %account.id, "export-credentials failed: {e}");
                crate::creds::mark_failed(&account.id);
                return Ok(None);
            }
        };
        if !out.ok() {
            if cli::classify_stderr(&out.stderr) == StderrClass::LoginRequired {
                crate::creds::evict(&account.id);
                return Err(Error::Invalid(format!(
                    "login required: the sign-in for AWS profile '{profile}' has expired — press Sign in (runs `aws sso login --profile {profile}`) and retry"
                )));
            }
            // A nested role denial during profile resolution precedes any
            // explicit role configured on this Otto account. Do not mislabel
            // it as a failure of that final hop or echo arbitrary stderr.
            if cli::classify_stderr(&out.stderr) == StderrClass::AccessDenied
                && out.stderr.contains("AssumeRole")
            {
                crate::creds::evict(&account.id);
                return Err(Error::Forbidden(
                    "Source profile failed at AssumeRole. Check the profile’s source credentials and role trust policy. Otto did not request the final role.".into()
                ));
            }
            tracing::debug!(
                account = %account.id,
                "export-credentials unavailable, falling back to per-call resolution: {}",
                cli::redact_stderr(out.stderr.lines().next().unwrap_or(""))
            );
            crate::creds::mark_failed(&account.id);
            return Ok(None);
        }
        let parsed = cli::parse_stdout(&out.stdout)
            .ok()
            .as_ref()
            .and_then(crate::creds::parse_exported);
        match parsed {
            Some((c, exp)) => {
                crate::creds::put(&account.id, profile, c.clone(), exp);
                Ok(Some(c))
            }
            None => {
                crate::creds::mark_failed(&account.id);
                Ok(None)
            }
        }
    }

    /// Expiry of the temporary credentials this account currently signs with
    /// (exported SSO / process creds), when known.
    pub fn temporary_credentials_expiry(&self, account: &AwsAccountRow) -> Option<DateTime<Utc>> {
        crate::creds::expires_at(&account.id)
    }

    /// Run `aws <args> --output json` for `account` and return the raw output
    /// (errors already mapped: non-zero exit ⇒ classified `Error`).
    pub async fn run(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
        args: &[&str],
    ) -> Result<CliOutput> {
        self.run_with(account, region, args, DEFAULT_TIMEOUT, None)
            .await
    }

    pub async fn run_with(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
        args: &[&str],
        timeout: Duration,
        stdin: Option<&[u8]>,
    ) -> Result<CliOutput> {
        let bin = self.bin()?;
        let env = self.env_for(account, region).await?;
        let argv = with_json_output(args);
        let out = cli::run(&bin, &argv, &env, timeout, stdin).await;
        if out.is_ok() && touch_due(&account.id) {
            self.repo.touch_used(&account.id).await;
        }
        out
    }

    /// [`Self::run_json`] with `stdin` piped to the child: a caller's free
    /// text (an SQS message body, Athena SQL) is passed as [`STDIN_PARAM`]
    /// instead of argv, so it never shows up in `ps` / process accounting and
    /// is not bounded by the argv size limit.
    pub async fn run_json_stdin(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
        args: &[&str],
        stdin: &[u8],
    ) -> Result<serde_json::Value> {
        let out = self
            .run_with(account, region, args, DEFAULT_TIMEOUT, Some(stdin))
            .await?;
        cli::parse_stdout(&out.stdout)
    }

    /// [`Self::run`] + JSON parse.
    pub async fn run_json(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
        args: &[&str],
    ) -> Result<serde_json::Value> {
        let out = self.run(account, region, args).await?;
        cli::parse_stdout(&out.stdout)
    }

    /// Resolved binary + env for callers that spawn their own child (S3
    /// download stream, `sso login` PTY).
    pub async fn bin_and_env(
        &self,
        account: &AwsAccountRow,
        region: Option<&str>,
    ) -> Result<(PathBuf, Vec<(String, String)>)> {
        Ok((self.bin()?, self.env_for(account, region).await?))
    }

    // ----- test / permissions / login --------------------------------------

    /// `sts get-caller-identity`; caches the identity on success.
    async fn probe_identity(&self, account: &AwsAccountRow) -> Result<AwsIdentity> {
        let native = match self.native_target(account, None).await? {
            Some(t) => crate::native::fallback(crate::native::sts_get_caller_identity(&t).await)?,
            None => None,
        };
        let v = match native {
            Some(v) => {
                self.touch(account).await;
                v
            }
            None => {
                self.run_json(account, None, &["sts", "get-caller-identity"])
                    .await?
            }
        };
        let ident = parse_identity(&v).ok_or_else(|| {
            Error::Upstream("sts get-caller-identity returned no Account/Arn".into())
        })?;
        self.repo
            .set_identity(&account.id, &serde_json::to_value(&ident)?)
            .await?;
        Ok(ident)
    }

    pub async fn test(&self, id: &Id) -> Result<AwsTestResp> {
        let account = self.repo.get(id).await?;
        let started = Instant::now();
        match self.probe_identity(&account).await {
            Ok(identity) => Ok(AwsTestResp {
                ok: true,
                latency_ms: started.elapsed().as_millis() as u64,
                message: format!("{} · {}", identity.account, identity.arn),
                identity: Some(identity),
                login_required: false,
            }),
            // "not installed" is a setup problem, not a credential one — let it
            // surface as the 400 the first-run panel keys off.
            Err(Error::Invalid(m)) if m.contains("not installed") => Err(Error::Invalid(m)),
            Err(e) => {
                let message = match &e {
                    Error::Invalid(m)
                    | Error::Forbidden(m)
                    | Error::Upstream(m)
                    | Error::Internal(m) => m.clone(),
                    other => other.to_string(),
                };
                Ok(AwsTestResp {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    login_required: message.starts_with("login required:"),
                    message,
                    identity: None,
                })
            }
        }
    }

    /// Per-service permission probe, cached 10 min in `permissions_json`.
    pub async fn permissions(&self, id: &Id, refresh: bool) -> Result<AwsPermissions> {
        self.permissions_in(id, refresh, None).await
    }

    pub async fn permissions_in(
        &self,
        id: &Id,
        refresh: bool,
        region: Option<&str>,
    ) -> Result<AwsPermissions> {
        let account = self.repo.get(id).await?;
        if !refresh && region.is_none() {
            if let (Some(v), Some(at)) = (&account.permissions, account.permissions_checked_at) {
                if Utc::now()
                    .signed_duration_since(at)
                    .to_std()
                    .unwrap_or(Duration::MAX)
                    < PERMISSIONS_TTL
                {
                    if let Ok(p) = serde_json::from_value::<AwsPermissions>(v.clone()) {
                        return Ok(p);
                    }
                }
            }
        }
        let env = self.env_for(&account, region).await?;
        let native_target = crate::native::target_from_env(&self.native, &env);
        if native_target.is_none() {
            // Preserve the "not installed" error when native calls aren't available.
            let _ = self.bin()?;
        }
        type NativeProbeFut =
            std::pin::Pin<Box<dyn std::future::Future<Output = Result<serde_json::Value>> + Send>>;
        let cli_probe = |args: &'static [&'static str]| {
            let env = env.clone();
            async move {
                let bin = self.bin()?;
                let argv = with_json_output(args);
                // 7 probes per account must not crowd out user clicks (N1).
                cli::background(cli::run_raw(&bin, &argv, &env, PROBE_TIMEOUT, None)).await
            }
        };
        let classify_native =
            |res: Result<serde_json::Value>| -> Option<(PermState, bool, Option<serde_json::Value>)> {
                match res {
                    Ok(v) => Some((PermState::Allowed, false, Some(v))),
                    Err(Error::Forbidden(_)) => Some((PermState::Denied, false, None)),
                    Err(Error::Invalid(m)) if m.starts_with("login required:") => {
                        Some((PermState::Unknown, true, None))
                    }
                    Err(Error::Upstream(m)) if m.starts_with("native transport:") => None,
                    Err(_) => Some((PermState::Unknown, false, None)),
                }
            };
        let probe_or_cli = |native_fut: Option<NativeProbeFut>,
                            cli_args: &'static [&'static str]| {
            let cli_fut = cli_probe(cli_args);
            async move {
                if let Some(fut) = native_fut {
                    if let Some(outcome) = classify_native(fut.await) {
                        return outcome;
                    }
                }
                let out = cli_fut.await;
                let (state, lr) = classify_probe(&out);
                let val = match out {
                    Ok(o) if o.ok() => cli::parse_stdout(&o.stdout).ok(),
                    _ => None,
                };
                (state, lr, val)
            }
        };
        let (sts, s3, sqs, ec2, athena, eks, rds) = tokio::join!(
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(async move {
                    crate::native::sts_get_caller_identity(&t).await
                }) as NativeProbeFut),
                &["sts", "get-caller-identity"],
            ),
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(async move {
                    crate::native::s3_list_buckets(&t, Some(1)).await
                }) as NativeProbeFut),
                &["s3api", "list-buckets", "--max-items", "1"],
            ),
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(async move {
                    crate::native::sqs_list_queues(&t, None, Some(1)).await
                }) as NativeProbeFut),
                &["sqs", "list-queues", "--max-results", "1"],
            ),
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(
                    async move { crate::native::ec2_probe(&t).await }
                ) as NativeProbeFut),
                &["ec2", "describe-instances", "--max-results", "5"],
            ),
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(async move {
                    crate::native::json_call(
                        &t,
                        "athena",
                        "AmazonAthena",
                        "ListWorkGroups",
                        &serde_json::json!({ "MaxResults": 1 }),
                    )
                    .await
                }) as NativeProbeFut),
                &["athena", "list-work-groups", "--max-results", "1"],
            ),
            probe_or_cli(
                native_target.clone().map(|t| Box::pin(async move {
                    crate::native::eks_list_clusters(&t, Some(1)).await
                }) as NativeProbeFut),
                &["eks", "list-clusters", "--max-results", "1"],
            ),
            // `--max-records` floors at 20 for describe-db-instances.
            probe_or_cli(
                native_target.map(|t| Box::pin(async move {
                    crate::native::rds_describe_db_instances(&t, None, Some(20)).await
                }) as NativeProbeFut),
                &["rds", "describe-db-instances", "--max-records", "20"],
            ),
        );
        let login_required = sts.1 || s3.1 || sqs.1 || ec2.1 || athena.1 || eks.1 || rds.1;
        let services = AwsServicePerms {
            s3: s3.0,
            sqs: sqs.0,
            ec2: ec2.0,
            athena: athena.0,
            eks: eks.0,
            rds: rds.0,
        };
        let identity = sts.2.as_ref().and_then(parse_identity);
        if region.is_none() {
            if let Some(i) = &identity {
                if let Err(e) = self.repo.set_identity(id, &serde_json::to_value(i)?).await {
                    tracing::warn!(account_id = %id, error = %e, "failed to persist AWS caller identity");
                }
            }
        }
        let perms = AwsPermissions {
            checked_at: Utc::now(),
            identity,
            services,
            login_required,
        };
        // Don't cache a login-required snapshot: the next call after
        // `sso login` should re-probe immediately.
        if !login_required && region.is_none() {
            self.repo
                .set_permissions(id, &serde_json::to_value(&perms)?)
                .await?;
        }
        if region.is_none() {
            self.emit(id, false);
        }
        Ok(perms)
    }

    /// Spawn `aws sso login --profile <p>` as a PTY session (profile mode only).
    pub async fn login(&self, id: &Id, ws_id: &Id, user_id: &Id) -> Result<Session> {
        let user = otto_state::UsersRepo::new(self.pool.clone())
            .get(user_id)
            .await?;
        crate::access::check(&self.pool, &user, id, "configure", None).await?;
        let account = self.repo.get(id).await?;
        if AuthMode::parse(&account.auth_mode) != Some(AuthMode::Profile) {
            return Err(Error::Invalid(
                "login is only for profile accounts — access-keys accounts have nothing to sign in to; re-enter the keys instead".into(),
            ));
        }
        let profile = account
            .profile
            .clone()
            .ok_or_else(|| Error::Invalid("account has no profile".into()))?;
        let bin = self.bin()?;
        // A fresh sign-in must be picked up by the next call, not a stale
        // export (or the failure back-off).
        crate::creds::evict(&account.id);
        // No assume-role here: the login is for the base profile.
        let env = build_env(
            AuthMode::Profile,
            Some(&profile),
            &account.region,
            None,
            endpoint_url_of(&account),
        );
        let spec = CommandSpec {
            program: bin.to_string_lossy().into_owned(),
            args: vec![
                "sso".into(),
                "login".into(),
                "--profile".into(),
                profile.clone(),
            ],
            cwd: None,
            env,
        };
        let title = format!("aws sso login · {}", account.name);
        let meta = serde_json::json!({ "aws": { "account_id": id, "profile": profile } });
        self.spawner
            .spawn_command(ws_id, user_id, "aws", spec, title, Some(meta))
            .await
    }
}

/// `params_json.endpoint_url` of a row, if set and non-empty.
pub fn endpoint_url_of(account: &AwsAccountRow) -> Option<&str> {
    account
        .params
        .get("endpoint_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Append `--output json` unless the caller already chose an output mode
/// (`s3 cp … -` streams bytes, `s3 ls` is text).
pub fn with_json_output(args: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let is_s3_hl = args.first() == Some(&"s3");
    if !is_s3_hl && !args.contains(&"--output") {
        v.push("--output".into());
        v.push("json".into());
    }
    v
}

fn role_session_name(account_id: &str) -> String {
    let mut end = account_id.len().min(24);
    while end > 0 && !account_id.is_char_boundary(end) {
        end -= 1;
    }
    format!("otto-{}", &account_id[..end])
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / secret store is fine
mod tests {
    use super::*;

    fn env_map(v: Vec<(String, String)>) -> HashMap<String, String> {
        v.into_iter().collect()
    }

    #[test]
    fn env_for_profile_mode() {
        let e = env_map(build_env(
            AuthMode::Profile,
            Some("dev-sso"),
            "eu-west-1",
            None,
            None,
        ));
        assert_eq!(e["AWS_PROFILE"], "dev-sso");
        assert_eq!(e["AWS_REGION"], "eu-west-1");
        assert_eq!(e["AWS_DEFAULT_REGION"], "eu-west-1");
        assert_eq!(e["AWS_PAGER"], "");
        assert_eq!(e["AWS_CLI_AUTO_PROMPT"], "off");
        assert!(!e.contains_key("AWS_ACCESS_KEY_ID"));
        assert!(!e.contains_key("AWS_SECRET_ACCESS_KEY"));
    }

    #[test]
    fn env_for_access_keys_mode() {
        let creds = StaticCreds {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: Some("tok".into()),
        };
        let e = env_map(build_env(
            AuthMode::AccessKeys,
            None,
            "us-west-2",
            Some(&creds),
            None,
        ));
        assert_eq!(e["AWS_ACCESS_KEY_ID"], "AKIAIOSFODNN7EXAMPLE");
        assert_eq!(
            e["AWS_SECRET_ACCESS_KEY"],
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        );
        assert_eq!(e["AWS_SESSION_TOKEN"], "tok");
        assert_eq!(e["AWS_REGION"], "us-west-2");
        // A daemon-level AWS_PROFILE is stripped by the spawner, never blanked
        // (`AWS_PROFILE=""` breaks the CLI: "config profile () could not be found").
        assert!(!e.contains_key("AWS_PROFILE"));

        let no_tok = StaticCreds {
            session_token: None,
            ..creds
        };
        let e = env_map(build_env(
            AuthMode::AccessKeys,
            None,
            "us-west-2",
            Some(&no_tok),
            None,
        ));
        assert!(!e.contains_key("AWS_SESSION_TOKEN"));
        assert!(!e.contains_key("AWS_ENDPOINT_URL"));
        assert!(!e.contains_key("AWS_EC2_METADATA_DISABLED"));
    }

    #[test]
    fn endpoint_url_is_injected_in_both_auth_modes() {
        let e = env_map(build_env(
            AuthMode::Profile,
            Some("p"),
            "us-east-1",
            None,
            Some("http://localhost:4566"),
        ));
        assert_eq!(e["AWS_ENDPOINT_URL"], "http://localhost:4566");
        assert_eq!(e["AWS_EC2_METADATA_DISABLED"], "true");
        assert_eq!(e["AWS_PROFILE"], "p");

        let creds = StaticCreds {
            access_key_id: "test".into(),
            secret_access_key: "test".into(),
            session_token: None,
        };
        let e = env_map(build_env(
            AuthMode::AccessKeys,
            None,
            "us-east-1",
            Some(&creds),
            Some("http://127.0.0.1:4566"),
        ));
        assert_eq!(e["AWS_ENDPOINT_URL"], "http://127.0.0.1:4566");
        assert_eq!(e["AWS_EC2_METADATA_DISABLED"], "true");
        assert_eq!(e["AWS_ACCESS_KEY_ID"], "test");
        // Blank / whitespace endpoint ⇒ nothing injected.
        let e = env_map(build_env(
            AuthMode::Profile,
            Some("p"),
            "us-east-1",
            None,
            Some("  "),
        ));
        assert!(!e.contains_key("AWS_ENDPOINT_URL"));
    }

    #[test]
    fn endpoint_url_validation() {
        assert_eq!(
            validate_endpoint_url(" http://localhost:4566/ ").unwrap(),
            "http://localhost:4566"
        );
        assert_eq!(
            validate_endpoint_url("http://127.0.0.1:4566").unwrap(),
            "http://127.0.0.1:4566"
        );
        assert_eq!(
            validate_endpoint_url("http://[::1]:4566").unwrap(),
            "http://[::1]:4566"
        );
        assert_eq!(
            validate_endpoint_url("https://vpce-0abc.s3.eu-west-1.vpce.amazonaws.com").unwrap(),
            "https://vpce-0abc.s3.eu-west-1.vpce.amazonaws.com"
        );
        // Plain http to a non-loopback host leaks credentials.
        assert!(matches!(
            validate_endpoint_url("http://minio.internal:9000"),
            Err(Error::Invalid(m)) if m.contains("https")
        ));
        assert!(validate_endpoint_url("http://10.0.0.5:4566").is_err());
        // Non-http(s) schemes and junk are rejected up front.
        assert!(validate_endpoint_url("ws://localhost:4566").is_err());
        assert!(validate_endpoint_url("file:///etc/passwd").is_err());
        assert!(validate_endpoint_url("localhost:4566").is_err());
        assert!(validate_endpoint_url("http://localhost:4566 --debug").is_err());
        assert!(validate_endpoint_url("").is_err());
    }

    #[test]
    fn endpoint_url_of_reads_params() {
        let mut row = AwsAccountRow {
            id: "01J".into(),
            name: "n".into(),
            auth_mode: "access_keys".into(),
            profile: None,
            region: "us-east-1".into(),
            params: serde_json::json!({"access_key_id": "test", "endpoint_url": "http://localhost:4566"}),
            secret_ref: None,
            identity: None,
            permissions: None,
            permissions_checked_at: None,
            environment: Environment::Dev,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
        };
        assert_eq!(endpoint_url_of(&row), Some("http://localhost:4566"));
        assert_eq!(
            AwsAccount::from_row(&row).endpoint_url.as_deref(),
            Some("http://localhost:4566")
        );
        row.params = serde_json::json!({"access_key_id": "test", "endpoint_url": ""});
        assert_eq!(endpoint_url_of(&row), None);
        assert!(AwsAccount::from_row(&row).endpoint_url.is_none());
    }

    #[test]
    fn assumed_expiry_excludes_stale_cache_entries() {
        let id = otto_core::new_id();
        let expires = Utc::now() + chrono::Duration::minutes(15);
        let creds = StaticCreds {
            access_key_id: "example".into(),
            secret_access_key: "fixture".into(),
            session_token: None,
        };
        assume_cache_put(&id, creds.clone(), Some(expires));
        assert_eq!(assumed_expiry(&id), Some(expires));
        assert!(assume_cache_get(&id).is_some());
        assume_cache().lock().unwrap().get_mut(&id).unwrap().fetched =
            Instant::now() - ASSUME_ROLE_TTL;
        assert_eq!(assumed_expiry(&id), None);
        assert!(assume_cache_get(&id).is_none());
        assume_cache_put(&id, creds, Some(Utc::now() - chrono::Duration::seconds(1)));
        assert!(assume_cache_get(&id).is_none());
        assume_cache_evict(&id);
    }

    #[test]
    fn changing_account_or_role_invalidates_a_confirmation() {
        let mut i = AwsIdentity {
            account: "123".into(),
            arn: "arn:aws:sts::123:assumed-role/dev/a".into(),
            user_id: "id:a".into(),
        };
        let saved = i.clone();
        i.arn = "arn:aws:sts::123:assumed-role/dev/b".into();
        i.user_id = "id:b".into();
        assert!(same_principal(&saved, &i));
        i.arn = "arn:aws:sts::123:assumed-role/prod/b".into();
        assert!(!same_principal(&saved, &i));
        i = saved.clone();
        i.account = "456".into();
        assert!(!same_principal(&saved, &i));
    }

    #[test]
    fn identity_and_assumed_parse_from_real_shapes() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"UserId": "AROAEXAMPLE:otto", "Account": "123456789012", "Arn": "arn:aws:sts::123456789012:assumed-role/Dev/otto"}"#,
        )
        .unwrap();
        let i = parse_identity(&v).unwrap();
        assert_eq!(i.account, "123456789012");
        assert!(i.arn.ends_with("/otto"));

        let v: serde_json::Value = serde_json::from_str(
            r#"{"Credentials": {"AccessKeyId": "ASIAEXAMPLE", "SecretAccessKey": "s", "SessionToken": "t", "Expiration": "2026-09-02T12:00:00+00:00"}, "AssumedRoleUser": {"AssumedRoleId": "x", "Arn": "y"}}"#,
        )
        .unwrap();
        let c = parse_assumed(&v).unwrap();
        assert_eq!(c.access_key_id, "ASIAEXAMPLE");
        assert_eq!(c.session_token.as_deref(), Some("t"));
        assert!(parse_assumed(&serde_json::json!({})).is_none());
    }

    #[test]
    fn probe_classification() {
        let out = |status: i32, stderr: &str| -> Result<CliOutput> {
            Ok(CliOutput {
                status,
                stdout: String::new(),
                stderr: stderr.into(),
                duration_ms: 0,
            })
        };
        assert_eq!(classify_probe(&out(0, "")), (PermState::Allowed, false));
        assert_eq!(
            classify_probe(&out(
                254,
                "An error occurred (AccessDenied) when calling the ListBuckets operation"
            )),
            (PermState::Denied, false)
        );
        assert_eq!(
            classify_probe(&out(
                255,
                "An error occurred (UnauthorizedOperation) when calling DescribeInstances"
            )),
            (PermState::Denied, false)
        );
        assert_eq!(
            classify_probe(&out(255, "Error loading SSO Token: expired")),
            (PermState::Unknown, true)
        );
        assert_eq!(
            classify_probe(&out(255, "Could not connect to the endpoint URL")),
            (PermState::Unknown, false)
        );
        assert_eq!(
            classify_probe(&Err(Error::Upstream("timed out".into()))),
            (PermState::Unknown, false)
        );
    }

    #[test]
    fn json_output_appended_except_for_s3_high_level() {
        assert_eq!(
            with_json_output(&["sqs", "list-queues"]),
            vec!["sqs", "list-queues", "--output", "json"]
        );
        assert_eq!(
            with_json_output(&["s3", "cp", "s3://b/k", "-"]),
            vec!["s3", "cp", "s3://b/k", "-"]
        );
        assert_eq!(
            with_json_output(&["ec2", "describe-instances", "--output", "json"]),
            vec!["ec2", "describe-instances", "--output", "json"]
        );
    }

    #[test]
    fn account_dto_never_carries_secrets() {
        let row = AwsAccountRow {
            id: "01J".into(),
            name: "n".into(),
            auth_mode: "access_keys".into(),
            profile: None,
            region: "us-east-1".into(),
            params: serde_json::json!({"access_key_id": "AKIAX", "color": "#0f0"}),
            secret_ref: Some("aws-01J".into()),
            identity: Some(serde_json::json!({"account": "1", "arn": "a", "user_id": "u"})),
            permissions: None,
            permissions_checked_at: None,
            environment: Environment::Dev,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
        };
        let dto = AwsAccount::from_row(&row);
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["auth_mode"], "access_keys");
        assert_eq!(v["access_key_id"], "AKIAX");
        assert_eq!(v["color"], "#0f0");
        assert_eq!(v["identity"]["account"], "1");
        assert!(v.get("secret_ref").is_none());
        assert!(v.get("secret_access_key").is_none());
    }

    #[test]
    fn key_rotation_clears_incompatible_session_token_while_metadata_edit_keeps_it() {
        let existing = KeySecret {
            secret_access_key: "old-secret".into(),
            session_token: Some("old-temp-token".into()),
        };

        // Metadata-only update (same keys, omitted token) preserves stored token.
        let kept = merge_key_secret(Some(&existing), None, None, false);
        assert_eq!(kept.secret_access_key, "old-secret");
        assert_eq!(kept.session_token.as_deref(), Some("old-temp-token"));

        // Explicit empty string clears the token even without rotating keys.
        let cleared = merge_key_secret(Some(&existing), None, Some(""), false);
        assert_eq!(cleared.secret_access_key, "old-secret");
        assert_eq!(cleared.session_token, None);

        // Re-entering the identical secret with unchanged access_key_id is not
        // rotation and must preserve the stored temporary session token.
        assert!(!keys_were_rotated(
            false,
            Some(&existing),
            Some("old-secret")
        ));
        let kept_same_secret = merge_key_secret(
            Some(&existing),
            Some("old-secret"),
            None,
            keys_were_rotated(false, Some(&existing), Some("old-secret")),
        );
        assert_eq!(kept_same_secret.secret_access_key, "old-secret");
        assert_eq!(
            kept_same_secret.session_token.as_deref(),
            Some("old-temp-token")
        );

        // Entering a different secret IS rotation and clears the old token.
        assert!(keys_were_rotated(
            false,
            Some(&existing),
            Some("new-long-lived-secret")
        ));
        assert!(keys_were_rotated(true, Some(&existing), Some("old-secret")));

        // Rotating access_key_id or secret_access_key with omitted token clears old token.
        let rotated = merge_key_secret(Some(&existing), Some("new-long-lived-secret"), None, true);
        assert_eq!(rotated.secret_access_key, "new-long-lived-secret");
        assert_eq!(rotated.session_token, None);

        // Rotating keys with a new temporary session token stores the new token.
        let rotated_temp = merge_key_secret(
            Some(&existing),
            Some("new-temp-secret"),
            Some("  new-temp-token  "),
            true,
        );
        assert_eq!(rotated_temp.secret_access_key, "new-temp-secret");
        assert_eq!(
            rotated_temp.session_token.as_deref(),
            Some("new-temp-token")
        );
    }

    #[test]
    fn role_session_name_truncates_on_utf8_char_boundary() {
        assert_eq!(
            role_session_name("01234567890123456789012😀rest"),
            "otto-01234567890123456789012"
        );
        assert_eq!(role_session_name("acc-1"), "otto-acc-1");
    }
}
