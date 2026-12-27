//! Connection profile service: CRUD over `ConnectionsRepo` + Keychain
//! secrets, open-as-session (via the injected `Spawner`) and test-connect.

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::api::{TestConnectionResp, UpsertConnectionReq};
use otto_core::auth::BoxFuture;
use otto_core::domain::{Connection, ConnectionKind, ConnectionSection, Session, User};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_pty::CommandSpec;
use otto_state::{ConnectionSectionsRepo, ConnectionsRepo, NewConnection};
use tokio::io::AsyncWriteExt;

use crate::builders::{build_command_async, validate_params};

/// Test-connect timeout.
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Strip `user:password@` userinfo from a single URL-like token.
fn strip_userinfo_token(tok: &str) -> String {
    if let Some(scheme_end) = tok.find("://") {
        let after = scheme_end + 3;
        // The last `@`, not the first `/`: an unencoded `/` in a password
        // (`u:p/w@h/db`) would otherwise end the authority early.
        let rest = &tok[after..];
        if let Some(at) = rest.rfind('@') {
            return format!("{}{}", &tok[..after], &rest[at + 1..]);
        }
    }
    tok.to_string()
}

/// Best-effort redaction of credentials a DB client might echo into its stderr,
/// so `test()` can surface a detailed, useful error WITHOUT leaking the password:
/// scrubs `scheme://user:pass@host` userinfo and `--password <x>` / `-p <x>` /
/// `--password=<x>` argv. Everything else (the actual error text) is preserved.
pub(crate) fn redact_secrets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut redact_next = false;
    // Token by token, keeping the original separators (a client's hint lines).
    for piece in s.split_inclusive(char::is_whitespace) {
        let tok = piece.trim_end_matches(char::is_whitespace);
        let sep = &piece[tok.len()..];
        if tok.is_empty() {
            // a run of separators: keep it, and keep waiting for the value
        } else if redact_next {
            out.push_str("<redacted>");
            redact_next = false;
        } else if tok == "--password" || tok == "-p" {
            out.push_str(tok);
            redact_next = true;
        } else if tok.starts_with("--password=") {
            out.push_str("--password=<redacted>");
        } else {
            out.push_str(&strip_userinfo_token(tok));
        }
        out.push_str(sep);
    }
    out
}

/// Resolve the SSH private-key path a connection authenticates with, if any.
/// Direct SSH / Custom (and CLI-built `jump` tunnels) store it at the top level
/// (`params["identity_file"]`); DB connections tunneled over SSH nest it under
/// `params["ssh"]["identity_file"]`. We check both and return the first
/// non-empty value so the perms check works regardless of connection shape.
fn ssh_key_path(params: &serde_json::Value) -> Option<String> {
    let direct = params.get("identity_file").and_then(|v| v.as_str());
    let nested = params
        .get("ssh")
        .and_then(|s| s.get("identity_file"))
        .and_then(|v| v.as_str());
    direct
        .or(nested)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The SSH key-permission warning for a connection's params, if its private key
/// file is group/other-readable. Reusable across the two `test` code paths so
/// the warning fires uniformly (the CLI subprocess path here AND the DB-driver
/// path the server routes DB-kind connections through). Independent of the
/// probe outcome.
pub(crate) fn key_perms_warning_for(params: &serde_json::Value) -> Option<String> {
    ssh_key_path(params)
        .as_deref()
        .and_then(crate::keyperms::check_key_permissions)
}

/// Optional hook that lets the server layer route a connection's test probe
/// through the DB Explorer's warm-tunnel path (which reuses a cached `ssh -L`
/// forward) instead of spawning a fresh `ssh -J` child each time.
///
/// Implemented at integration time on top of `otto_dbviewer::DbViewerService`
/// (kept as a trait here so `otto-connections` does not depend on
/// `otto-dbviewer`). `ConnectionsCtx::db_tester` defaults to `None`; the
/// server wires in a concrete implementation so DB-kind probes reuse the warm
/// tunnel pool.
pub trait DbTester: Send + Sync {
    /// Run a connectivity probe on the named connection, returning the same
    /// [`TestConnectionResp`] shape the `connections().test()` path returns
    /// (minus `warn_argv`, which is `false` for driver-backed probes — no
    /// CLI secret exposure).
    fn test_db_connection<'a>(
        &'a self,
        id: &'a Id,
        user_id: &'a Id,
    ) -> otto_core::auth::BoxFuture<'a, Result<TestConnectionResp>>;

    /// A connection's credential was replaced or the connection deleted: drop
    /// any copy of `secret_ref` the DB Explorer cached (completion reuses a
    /// Keychain read briefly) so it can't keep connecting with the old secret.
    fn forget_secret(&self, _secret_ref: &str) {}
}

/// Optional hook letting `/workspaces/{id}/connections/import/create` provision
/// or update Kafka cluster profiles (`kind: "kafka"`) via `otto-brokers`
/// without making `otto-connections` depend on `otto-brokers`.
pub trait KafkaImporter: Send + Sync {
    fn create_kafka_cluster<'a>(
        &'a self,
        user_id: &'a Id,
        item: crate::conn_import::KafkaImportItem,
    ) -> otto_core::auth::BoxFuture<'a, Result<serde_json::Value>>;

    fn update_kafka_cluster<'a>(
        &'a self,
        id: &'a Id,
        item: crate::conn_import::KafkaImportItem,
    ) -> otto_core::auth::BoxFuture<'a, Result<serde_json::Value>>;
}

/// Wait for a newly spawned connection PTY to emit initial shell output/prompt
/// before typing `first_command`, with a 1.5 s fallback ceiling for silent hosts.
pub async fn wait_for_first_command_ready<B: AsRef<[u8]> + Clone>(
    has_initial_output: bool,
    mut rx: Option<tokio::sync::broadcast::Receiver<B>>,
) {
    const FALLBACK_CEILING: Duration = Duration::from_millis(1500);
    const QUIET_SETTLE: Duration = Duration::from_millis(50);
    const MAX_POST_OUTPUT_SETTLE: Duration = Duration::from_millis(150);

    let deadline = tokio::time::Instant::now() + FALLBACK_CEILING;
    let Some(mut rx) = rx.take() else {
        tokio::time::sleep_until(deadline).await;
        return;
    };

    let mut saw_output = has_initial_output;
    if !saw_output {
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(chunk)) if !chunk.as_ref().is_empty() => {
                    saw_output = true;
                    break;
                }
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    saw_output = true;
                    break;
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => return,
            }
        }
    }

    if !saw_output {
        return;
    }

    let settle_ceiling = (tokio::time::Instant::now() + MAX_POST_OUTPUT_SETTLE).min(deadline);
    loop {
        let quiet_at = (tokio::time::Instant::now() + QUIET_SETTLE).min(settle_ceiling);
        if tokio::time::Instant::now() >= settle_ceiling {
            break;
        }
        match tokio::time::timeout_at(quiet_at, rx.recv()).await {
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => break,
        }
    }
}

/// Spawns a connection session. Implemented at integration time on top of
/// `otto_sessions::SessionManager` (kept as a trait so otto-connections does
/// not depend on otto-sessions).
///
/// Implementations should write `first_command + "\n"` to the PTY ~1500ms
/// after spawn, and default the session title to `conn.name` when `title`
/// is `None`.
pub trait Spawner: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    fn spawn_connection<'a>(
        &'a self,
        ws_id: &'a Id,
        user_id: &'a Id,
        conn: &'a Connection,
        spec: CommandSpec,
        first_command: Option<String>,
        title: Option<String>,
    ) -> BoxFuture<'a, Result<Session>>;

    /// Spawns an ad-hoc command as a `SessionKind::Connection` PTY session
    /// that is NOT backed by a saved connection row (`connection_id = None`).
    /// Used by the AWS / Kubernetes consoles for `aws sso login`,
    /// `kubectl exec`, `k9s`, … `provider` is a short tag shown in the session
    /// list (e.g. "aws", "k8s"). Default: unsupported (test doubles).
    fn spawn_command<'a>(
        &'a self,
        _ws_id: &'a Id,
        _user_id: &'a Id,
        _provider: &'a str,
        _spec: CommandSpec,
        _title: String,
        _meta: Option<serde_json::Value>,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(async {
            Err(Error::Invalid(
                "ad-hoc command sessions are not supported here".into(),
            ))
        })
    }
}

fn normalize_credentials(req: &mut UpsertConnectionReq) -> Result<()> {
    if req.kind == ConnectionKind::Mongodb {
        if let Some(uri) = req.params.get("conn_string").and_then(|v| v.as_str()) {
            if let Some((template, password)) =
                otto_core::connection_credentials::extract_password(uri)?
            {
                req.params["conn_string"] = template.into();
                if req.secret.is_none() {
                    req.secret = Some(password);
                }
            }
        }
    }
    Ok(())
}

fn secret_ref_for(id: &Id) -> String {
    format!("conn-{id}")
}

/// CRUD + open/test for connection profiles.
pub struct ConnectionsService {
    repo: ConnectionsRepo,
    sections: ConnectionSectionsRepo,
    secrets: Arc<dyn SecretStore>,
    pub(crate) transfers: crate::transfers::Transfers,
    pub(crate) sftp_pool: Arc<crate::sftp_pool::SftpPool>,
    credentials_lock: tokio::sync::Mutex<()>,
    /// Each person's last test results (see [`crate::checks`]).
    pub checks: crate::checks::ConnectionChecks,
}

impl ConnectionsService {
    pub fn new(
        repo: ConnectionsRepo,
        sections: ConnectionSectionsRepo,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            repo,
            sections,
            secrets,
            transfers: crate::transfers::Transfers::default(),
            sftp_pool: Arc::new(crate::sftp_pool::SftpPool::default()),
            credentials_lock: tokio::sync::Mutex::new(()),
            checks: crate::checks::ConnectionChecks::default(),
        }
    }

    // --- Sections -----------------------------------------------------------

    /// The single global section tree (all workspaces + scopes), ordered by
    /// position. Both the Connections page and the DB Explorer share it.
    pub async fn list_sections(&self) -> Result<Vec<ConnectionSection>> {
        self.sections.list_all().await
    }

    pub async fn get_section(&self, id: &Id) -> Result<ConnectionSection> {
        self.sections.get(id).await
    }

    pub async fn create_section(
        &self,
        ws: &Id,
        user_id: &Id,
        parent_id: Option<&str>,
        name: &str,
        scope: &str,
    ) -> Result<ConnectionSection> {
        // One global tree: a section may nest under any existing section. The
        // FK guarantees the parent exists.
        self.sections
            .create(ws, parent_id, name, scope, user_id)
            .await
    }

    pub async fn rename_section(&self, id: &Id, name: &str) -> Result<ConnectionSection> {
        self.sections.rename(id, name).await
    }

    /// Reparent a section (None = top-level) in the single global tree,
    /// rejecting cycles.
    pub async fn reparent_section(
        &self,
        id: &Id,
        parent_id: Option<&str>,
    ) -> Result<ConnectionSection> {
        // Validation and mutation share the repository transaction.
        self.sections.reparent(id, parent_id).await
    }

    pub async fn delete_section(&self, id: &Id) -> Result<()> {
        self.sections.delete(id).await
    }

    pub async fn reorder_sections(&self, ws: &Id, ids: &[Id]) -> Result<()> {
        self.sections.reorder(ws, ids).await
    }

    /// The legacy MongoDB credential still inlined in `conn_string`, if any:
    /// `(template without the password, password)`.
    fn inline_mongo_password(conn: &Connection) -> Result<Option<(String, String)>> {
        if conn.kind != ConnectionKind::Mongodb {
            return Ok(None);
        }
        match conn.params.get("conn_string").and_then(|v| v.as_str()) {
            Some(uri) => otto_core::connection_credentials::extract_password(uri),
            None => Ok(None),
        }
    }

    pub async fn get(&self, id: &Id) -> Result<Connection> {
        // Fast path: almost every row has nothing to migrate, so read it
        // without `credentials_lock` — transfers re-authorize every second and
        // each SFTP op calls this, and none of them should queue behind an
        // unrelated credential write.
        let conn = self.repo.get(id).await?;
        if !needs_credential_migration(&conn) {
            return Ok(conn);
        }
        // Slow path (legacy Mongo row with an inline password): migrate under
        // the lock, re-reading so a concurrent `get`/update that already moved
        // the credential is not migrated twice.
        let _guard = self.credentials_lock.lock().await;
        let mut conn = self.repo.get(id).await?;
        if let Some((template, password)) = Self::inline_mongo_password(&conn)? {
            // Write a fresh secret first: a failed Keychain write leaves the row
            // untouched, and a failed DB write cannot replace its old secret.
            let key = format!("conn-{}-{}", id, otto_core::new_id());
            otto_core::secrets::put_async(&self.secrets, &key, &password).await?;
            let superseded = conn.secret_ref.clone();
            conn.params["conn_string"] = template.into();
            conn = self
                .repo
                .update(
                    id,
                    None,
                    Some(&conn.params),
                    Some(Some(&key)),
                    None,
                    None,
                    None,
                    None,
                )
                .await?;
            // The row now points at the fresh key; the credential it
            // used to reference would otherwise linger in the Keychain
            // forever (nothing else ever reads or deletes it).
            if let Some(old) = superseded.filter(|old| *old != key) {
                if let Err(e) = otto_core::secrets::delete_async(&self.secrets, &old).await {
                    tracing::warn!(connection = %id, "failed to delete superseded secret: {e}");
                }
            }
        }
        Ok(conn)
    }

    pub async fn authorize(&self, id: &Id, user_id: &Id, operation: &str) -> Result<()> {
        let conn = self.repo.get(id).await?;
        self.authorize_conn(&conn, user_id, operation).await
    }

    /// [`Self::authorize`] against an already-loaded connection row (avoids a
    /// redundant `SELECT * FROM connections WHERE id = ?` read).
    pub async fn authorize_conn(
        &self,
        conn: &Connection,
        user_id: &Id,
        operation: &str,
    ) -> Result<()> {
        crate::access::check(&self.repo.pool(), conn, user_id, operation).await
    }

    /// Explicit root-only portable export. Read the profile and its credential
    /// under the same lock as updates, so an export cannot combine old identity
    /// settings with a newly rotated password. The default never reads Keychain.
    pub async fn export_profile(
        &self,
        id: &Id,
        actor_id: &Id,
        include_passwords: bool,
    ) -> Result<crate::conn_export::ExportProfile> {
        let _guard = self.credentials_lock.lock().await;
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(actor_id)
            .await?;
        if actor.disabled || !actor.is_root {
            return Err(Error::Forbidden(
                "connection export requires an active root user".into(),
            ));
        }
        let connection = self.repo.get(id).await?;
        let password = if include_passwords {
            match connection.secret_ref.as_deref() {
                Some(reference) => Some(otto_core::secrets::get_async(&self.secrets, reference).await
                    .map_err(|_| Error::Internal("Could not read a saved connection credential; no export was produced".into()))?
                    .ok_or_else(|| Error::Conflict("A saved connection credential is missing; reconnect it or export without passwords".into()))?),
                None => None,
            }
        } else {
            None
        };
        let record = serde_json::to_value(connection)
            .map_err(|_| Error::Internal("Could not serialize connection profile".into()))?;
        Ok(crate::conn_export::ExportProfile {
            record,
            password,
            extra_secrets: Vec::new(),
        })
    }

    /// Explicit root-only batch portable export. Acquires `credentials_lock`
    /// once, verifies active root once, loads all profiles in one SQL query,
    /// and reads required Keychain credentials concurrently (`buffer_unordered(8)`),
    /// preserving `ORDER BY name, id` order and enforcing the 10,000-profile and
    /// 32 MiB response caps.
    pub async fn export_profiles_batch(
        &self,
        actor_id: &Id,
        scope_all: bool,
        workspace_ids: &[Id],
        connection_ids: &[Id],
        include_passwords: bool,
        password_kinds: &[&str],
    ) -> Result<Vec<crate::conn_export::ExportProfile>> {
        use futures_util::stream::{self, StreamExt};
        use std::collections::HashSet;

        const MAX_PROFILES: usize = 10_000;
        const MAX_BYTES: usize = 32 * 1024 * 1024;
        const SECRET_CONCURRENCY: usize = 8;

        let _guard = self.credentials_lock.lock().await;
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(actor_id)
            .await?;
        if actor.disabled || !actor.is_root {
            return Err(Error::Forbidden(
                "connection export requires an active root user".into(),
            ));
        }

        let rows = self
            .repo
            .list_all_ordered((MAX_PROFILES + 1) as i64)
            .await?;
        if rows.len() > MAX_PROFILES {
            return Err(Error::Invalid(
                "Connection export exceeds 10,000 profiles".into(),
            ));
        }

        let ws_set: HashSet<&str> = workspace_ids.iter().map(String::as_str).collect();
        let conn_set: HashSet<&str> = connection_ids.iter().map(String::as_str).collect();
        let all_kinds = password_kinds.contains(&"*");

        let mut records: Vec<serde_json::Value> = Vec::with_capacity(rows.len());
        let mut secret_jobs: Vec<(usize, String)> = Vec::new();
        for conn in rows {
            if !conn_set.is_empty() && !conn_set.contains(conn.id.as_str()) {
                continue;
            }
            if !scope_all
                && conn
                    .workspace_id
                    .as_deref()
                    .is_some_and(|w| !ws_set.contains(w))
            {
                continue;
            }
            let secret_ref = conn.secret_ref.clone();
            let record = serde_json::to_value(conn)
                .map_err(|_| Error::Internal("Could not serialize connection profile".into()))?;
            let kind = record["kind"].as_str().unwrap_or("");
            if include_passwords && (all_kinds || password_kinds.contains(&kind)) {
                if let Some(reference) = secret_ref {
                    secret_jobs.push((records.len(), reference));
                }
            }
            records.push(record);
        }

        let mut passwords: Vec<Option<String>> = vec![None; records.len()];
        if !secret_jobs.is_empty() {
            let secrets = Arc::clone(&self.secrets);
            let fetched: Vec<Result<(usize, String)>> = stream::iter(secret_jobs)
                .map(move |(idx, reference)| {
                    let secrets = Arc::clone(&secrets);
                    async move {
                        let secret = otto_core::secrets::get_async(&secrets, &reference)
                            .await
                            .map_err(|_| {
                                Error::Internal(
                                    "Could not read a saved connection credential; no export was produced"
                                        .into(),
                                )
                            })?
                            .ok_or_else(|| {
                                Error::Conflict(
                                    "A saved connection credential is missing; reconnect it or export without passwords"
                                        .into(),
                                )
                            })?;
                        Ok((idx, secret))
                    }
                })
                .buffer_unordered(SECRET_CONCURRENCY)
                .collect()
                .await;
            for item in fetched {
                let (idx, secret) = item?;
                passwords[idx] = Some(secret);
            }
        }

        let mut profiles = Vec::with_capacity(records.len());
        let mut bytes = 0usize;
        for (record, password) in records.into_iter().zip(passwords) {
            bytes += record.to_string().len() + password.as_ref().map_or(0, String::len);
            if bytes > MAX_BYTES {
                return Err(Error::Invalid(
                    "Connection export exceeds 32 MiB; select fewer workspaces".into(),
                ));
            }
            profiles.push(crate::conn_export::ExportProfile {
                record,
                password,
                extra_secrets: Vec::new(),
            });
        }
        Ok(profiles)
    }

    pub async fn is_enforced(&self, id: &Id) -> Result<bool> {
        crate::access::enforced(&self.repo.pool(), id).await
    }

    pub async fn visible_connection(&self, conn: Connection, user_id: &Id) -> Result<Connection> {
        crate::access::check(&self.repo.pool(), &conn, user_id, "discover").await?;
        if crate::access::check(&self.repo.pool(), &conn, user_id, "configure")
            .await
            .is_err()
        {
            return Ok(crate::access::redact(conn));
        }
        self.finish_listed(conn).await
    }

    /// Ids of the connections under an `Enforced` access policy — ONE query
    /// for a whole list instead of `is_enforced` per row (SI-05).
    async fn enforced_ids(&self) -> Result<std::collections::HashSet<Id>> {
        otto_state::resource_access::ResourceAccessRepo::new(self.repo.pool())
            .enforced_ids(otto_core::access::ResourceKind::Connection)
            .await
    }

    /// A row from `list_visible`, finished the way [`Self::get`] would finish
    /// it — without re-reading it or taking the global credentials lock unless
    /// the legacy Mongo inline-password migration actually has work to do.
    async fn finish_listed(&self, conn: Connection) -> Result<Connection> {
        if needs_credential_migration(&conn) {
            self.get(&conn.id).await
        } else {
            Ok(conn)
        }
    }

    /// Connections visible to a workspace (its own + global).
    pub async fn list(&self, ws: &Id) -> Result<Vec<Connection>> {
        // An identity-free legacy adapter must never reveal governed profiles.
        let enforced = self.enforced_ids().await?;
        let mut visible = Vec::new();
        for conn in self.repo.list_visible(ws).await? {
            if !enforced.contains(&conn.id) {
                visible.push(self.finish_listed(conn).await?);
            }
        }
        Ok(visible)
    }

    /// Like `list` but filtered to connections created by `user_id`.
    /// Used when `connections.owner_private = true`.
    ///
    /// Non-enforced rows pass every resource check by definition, so they are
    /// returned straight from the list query; only enforced rows pay for the
    /// per-row discover/configure evaluation (it used to cost 4 sequential
    /// queries plus the global credentials lock per row, SI-05).
    pub async fn list_for(&self, ws: &Id, user_id: &Id) -> Result<Vec<Connection>> {
        let user = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        self.list_for_user(ws, &user).await
    }

    /// [`Self::list_for`] when the caller already has `&User` (avoids a
    /// redundant `UsersRepo::get`), using cached `connections.owner_private`
    /// and running independent SQLite reads concurrently.
    pub async fn list_for_user(&self, ws: &Id, user: &User) -> Result<Vec<Connection>> {
        let settings_repo = otto_state::SettingsRepo::new(self.repo.pool());
        let access_repo = otto_state::resource_access::ResourceAccessRepo::new(self.repo.pool());
        let private_fut = async {
            Ok::<bool, Error>(
                settings_repo
                    .get_cached("connections.owner_private", Duration::from_secs(10))
                    .await?
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            )
        };
        let enforced_fut =
            access_repo.enforced_policies(otto_core::access::ResourceKind::Connection);
        let list_fut = self.repo.list_visible(ws);
        let (private, enforced, rows) = tokio::try_join!(private_fut, enforced_fut, list_fut)?;
        let mut access = None;
        let mut visible = Vec::with_capacity(rows.len());
        for conn in rows {
            let Some(policy) = enforced.get(&conn.id) else {
                if private && !user.is_root && conn.created_by != user.id {
                    continue;
                }
                match self.finish_listed(conn).await {
                    Ok(conn) => visible.push(conn),
                    Err(Error::NotFound(_)) => {} // deleted mid-list
                    Err(error) => return Err(error),
                }
                continue;
            };
            let access = match &mut access {
                Some(access) => access,
                None => access.insert(
                    crate::access::ListAccess::load(&self.repo.pool(), user.clone()).await?,
                ),
            };
            match access.decide(&self.repo.pool(), &conn, policy).await? {
                None => {}
                Some(false) => visible.push(crate::access::redact(conn)),
                Some(true) => match self.finish_listed(conn).await {
                    Ok(conn) => visible.push(conn),
                    Err(Error::NotFound(_)) => {}
                    Err(error) => return Err(error),
                },
            }
        }
        Ok(visible)
    }

    /// Create a profile; `workspace_id = None` makes it global (root-managed).
    pub async fn create(
        &self,
        workspace_id: Option<Id>,
        user_id: &Id,
        mut req: UpsertConnectionReq,
    ) -> Result<Connection> {
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        if actor.disabled || !actor.is_root {
            return Err(Error::Forbidden("root must provision native connection identities and credentials before they can be delegated".into()));
        }
        normalize_credentials(&mut req)?;
        validate_params(req.kind, &req.params, req.secret.is_some())?;
        let conn = self
            .repo
            .create(NewConnection {
                workspace_id,
                name: req.name,
                kind: req.kind,
                params: req.params,
                secret_ref: None,
                first_command: req.first_command,
                section_id: req.section_id.clone(),
                environment: req.environment.unwrap_or_default(),
                read_only: req.read_only.unwrap_or(false),
                created_by: user_id.clone(),
            })
            .await?;
        let user = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        let feature_grants = otto_state::GrantsRepo::new(self.repo.pool());
        let connections_cap = feature_grants
            .capability_of(&user, otto_core::domain::Feature::Connections)
            .await?;
        let database_cap = feature_grants
            .capability_of(&user, otto_core::domain::Feature::Database)
            .await?;
        use otto_core::domain::Capability;
        let mut operations: Vec<String> = ["discover", "configure", "manage_access"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        if connections_cap >= Capability::Edit {
            operations.extend(
                ["shell", "sftp_read", "sftp_write"]
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        if database_cap >= Capability::View {
            operations.extend(
                ["db_browse", "db_query", "db_export"]
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        if database_cap >= Capability::Edit {
            operations.extend(
                ["db_data", "db_schema", "change_submit"]
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        if database_cap >= Capability::Admin {
            operations.extend(
                ["change_approve", "change_execute"]
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        otto_state::resource_access::ResourceAccessRepo::new(self.repo.pool())
            .initialize_owner_policy(
                otto_core::access::ResourceKind::Connection,
                &conn.id,
                user_id,
                &operations,
                &operations,
                &otto_core::access::AccessActor {
                    real_user_id: user_id.clone(),
                    effective_user_id: None,
                },
            )
            .await?;
        if let Some(secret) = req.secret {
            let secret_ref = secret_ref_for(&conn.id);
            // A profile without the password it was created with is worse
            // than none: a retry would leave a password-less twin behind.
            if let Err(e) = otto_core::secrets::put_async(&self.secrets, &secret_ref, &secret).await
            {
                if let Err(error) = self.repo.delete(&conn.id).await {
                    tracing::warn!(connection = %conn.id, %error, "failed to roll back a connection whose secret was not stored");
                }
                return Err(e);
            }
            return self
                .repo
                .update(
                    &conn.id,
                    None,
                    None,
                    Some(Some(&secret_ref)),
                    None,
                    None,
                    None,
                    None,
                )
                .await;
        }
        Ok(conn)
    }

    /// Update a profile. Absent secret keeps the stored one; a provided
    /// secret replaces it. `kind` cannot change. `environment` / `read_only`
    /// are true PATCH semantics: absent (None) keeps the stored value, so a
    /// PATCH that omits them can't silently downgrade a `Prod`/read-only
    /// connection and disable the write-guard.
    pub async fn update(
        &self,
        id: &Id,
        user_id: &Id,
        mut req: UpsertConnectionReq,
    ) -> Result<Connection> {
        self.authorize(id, user_id, "configure").await?;
        self.get(id).await?; // complete any legacy credential migration first
        let _guard = self.credentials_lock.lock().await;
        let existing = self.repo.get(id).await?;
        if req.kind != existing.kind {
            return Err(Error::Invalid(
                "connection kind cannot be changed — create a new connection".into(),
            ));
        }
        crate::access::refuse_agent_unprotect(&existing, req.environment, req.read_only)?;
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        // The request's real root authority: an agent token of a root user
        // has root withheld on this write, so it is limited like a delegate.
        if self.is_enforced(id).await? && !otto_core::auth::root_authority(&actor) {
            // Full-form clients preserve a stored secret by omitting it.
            // Never turn a limited configuration update into a secret oracle.
            let replacing_secret = req.secret.is_some();
            if req.params != existing.params
                || replacing_secret
                || req.first_command != existing.first_command
                || req.environment.is_some_and(|e| e != existing.environment)
                || req.read_only.is_some_and(|v| v != existing.read_only)
            {
                return Err(Error::Forbidden("root must change connection identity, credentials, commands or environment protections".into()));
            }
        }
        normalize_credentials(&mut req)?;
        // A key file on this Mac is an identity only root hands out (create is
        // root-only for the same reason) — on every connection (AZ2-03).
        if identity_files(&req.params) != identity_files(&existing.params)
            && !otto_core::auth::root_authority(&actor)
        {
            return Err(Error::Forbidden(
                "Only root can point a connection at a key file on this Mac.".into(),
            ));
        }
        // The stored secret was given for its address: moving the host, port,
        // jump host, tunnel or key file needs it again (AZ2-03).
        otto_core::secrets::require_secret_for_moved_address(
            secret_address(&req.params) != secret_address(&existing.params),
            req.secret.is_some(),
            existing.secret_ref.is_some(),
        )?;
        let will_have_secret = req.secret.is_some() || existing.secret_ref.is_some();
        validate_params(req.kind, &req.params, will_have_secret)?;

        // Never overwrite the key referenced by the committed row: a failed
        // SQLite update must leave its credentials usable. Publish a fresh key
        // with the row, then reclaim the superseded key only after commit.
        let new_secret_ref = if let Some(secret) = &req.secret {
            let key = format!("conn-{id}-{}", otto_core::new_id());
            otto_core::secrets::put_async(&self.secrets, &key, secret).await?;
            Some(key)
        } else {
            None
        };
        let result = self
            .repo
            .update(
                id,
                Some(&req.name),
                Some(&req.params),
                new_secret_ref.as_deref().map(Some),
                Some(req.first_command.as_deref()),
                Some(req.section_id.as_deref()),
                req.environment,
                req.read_only,
            )
            .await;
        let obsolete = match &result {
            Ok(_) if new_secret_ref.is_some() => existing.secret_ref.as_deref(),
            Err(_) => new_secret_ref.as_deref(),
            _ => None,
        };
        if let Some(key) = obsolete {
            if let Err(error) = otto_core::secrets::delete_async(&self.secrets, key).await {
                tracing::warn!(connection = %id, %error, "failed to reclaim obsolete connection credential");
            }
        }
        if result.is_ok() {
            self.checks.forget(id);
        }
        result
    }

    /// Copy configuration, never credentials or access grants. The new profile
    /// starts with its own owner policy and requires a new password.
    pub async fn duplicate(&self, id: &Id, user_id: &Id) -> Result<Connection> {
        self.authorize(id, user_id, "configure").await?;
        let source = self.get(id).await?;
        self.create(
            source.workspace_id,
            user_id,
            UpsertConnectionReq {
                name: format!("{} (copy)", source.name),
                kind: source.kind,
                params: source.params,
                secret: None,
                first_command: source.first_command,
                section_id: source.section_id,
                environment: Some(source.environment),
                read_only: Some(source.read_only),
            },
        )
        .await
    }

    /// Delete the profile and its Keychain secret.
    pub async fn delete(&self, id: &Id, user_id: &Id) -> Result<()> {
        self.authorize(id, user_id, "configure").await?;
        let _guard = self.credentials_lock.lock().await;
        let conn = self.repo.get(id).await?;
        self.repo.delete(id).await?;
        self.checks.forget(id);
        if let Some(secret_ref) = &conn.secret_ref {
            if let Err(e) = otto_core::secrets::delete_async(&self.secrets, secret_ref).await {
                tracing::warn!(connection = %id, "failed to delete secret: {e}");
            }
        }
        Ok(())
    }

    /// Open a connection as a terminal session in `ws_id` via the spawner.
    /// Stamps `last_opened_at` on the profile for recency ordering.
    pub async fn open(
        &self,
        conn: &Connection,
        ws_id: &Id,
        user_id: &Id,
        title: Option<String>,
        spawner: &dyn Spawner,
    ) -> Result<Session> {
        self.authorize(&conn.id, user_id, "shell").await?;
        crate::access::refuse_agent_guarded_terminal(conn)?;
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        if actor.disabled {
            return Err(Error::Forbidden("account disabled".into()));
        }
        if !actor.is_root && self.is_enforced(&conn.id).await? && conn.kind != ConnectionKind::Ssh {
            return Err(Error::Forbidden(
                "governed database/custom profiles cannot open unrestricted terminal sessions"
                    .into(),
            ));
        }
        let secret = self.fetch_secret(conn).await?;
        let (spec, _warn_argv) = build_command_async(conn, secret.as_deref()).await?;
        let session = spawner
            .spawn_connection(
                ws_id,
                user_id,
                conn,
                spec,
                conn.first_command.clone(),
                title,
            )
            .await?;
        // Best-effort recency stamp — ignored if the column doesn't exist yet.
        self.repo.stamp_opened(&conn.id).await;
        Ok(session)
    }

    /// Record that a person opened the connection somewhere other than a
    /// terminal (the DB Explorer): "opened 2 min ago" on every device.
    pub async fn stamp_opened(&self, id: &Id, user_id: &Id) -> Result<()> {
        self.authorize(id, user_id, "discover").await?;
        self.repo.stamp_opened(id).await;
        Ok(())
    }

    /// Toggle the pinned status for a connection.
    pub async fn set_pinned(&self, id: &Id, user_id: &Id, pinned: bool) -> Result<Connection> {
        self.authorize(id, user_id, "discover").await?;
        self.visible_connection(self.repo.set_pinned(id, pinned).await?, user_id)
            .await
    }

    /// Headless test-connect: run the command with a kind-specific probe,
    /// 10s timeout, report ok/latency and the line that explains a failure.
    pub async fn test(&self, conn: &Connection, user_id: &Id) -> Result<TestConnectionResp> {
        Ok(self.test_detailed(conn, user_id).await?.0)
    }

    /// [`Self::test`] plus the failed client's full stderr, capped and
    /// redacted (`failure::redact_detail`) — the HTTP `detail` field.
    pub async fn test_detailed(
        &self,
        conn: &Connection,
        user_id: &Id,
    ) -> Result<(TestConnectionResp, Option<String>)> {
        self.authorize(&conn.id, user_id, "configure").await?;
        let secret = self.fetch_secret(conn).await?;
        let mut detail = None;
        let resp = probe_into(conn, secret.as_deref(), &mut detail).await?;
        Ok((resp, detail))
    }

    /// Test-before-save for an SSH profile: probe the form's CURRENT (unsaved)
    /// values. Nothing is persisted. Root-only, like creating a profile — it
    /// dials an arbitrary host with this Mac's keys / agent. SSH profiles carry
    /// no secret, so no Keychain read happens either. Database kinds have their
    /// own driver-backed `/connections/unsaved/db/test`.
    pub async fn test_unsaved(
        &self,
        user_id: &Id,
        kind: ConnectionKind,
        params: serde_json::Value,
    ) -> Result<TestConnectionResp> {
        Ok(self.test_unsaved_detailed(user_id, kind, params).await?.0)
    }

    /// [`Self::test_unsaved`] plus the failed client's redacted stderr.
    pub async fn test_unsaved_detailed(
        &self,
        user_id: &Id,
        kind: ConnectionKind,
        params: serde_json::Value,
    ) -> Result<(TestConnectionResp, Option<String>)> {
        let actor = otto_state::UsersRepo::new(self.repo.pool())
            .get(user_id)
            .await?;
        if actor.disabled || !actor.is_root {
            return Err(Error::Forbidden(
                "only root can test connection settings before they are saved".into(),
            ));
        }
        if kind != ConnectionKind::Ssh {
            return Err(Error::Invalid(
                "only SSH settings are tested here — database kinds use /connections/unsaved/db/test"
                    .into(),
            ));
        }
        validate_params(kind, &params, false)?;
        let conn = transient_connection(kind, params);
        let mut detail = None;
        let resp = probe_into(&conn, None, &mut detail).await?;
        Ok((resp, detail))
    }

    async fn fetch_secret(&self, conn: &Connection) -> Result<Option<String>> {
        match &conn.secret_ref {
            Some(secret_ref) => otto_core::secrets::get_async(&self.secrets, secret_ref).await,
            None => Ok(None),
        }
    }
}

/// A throwaway, never-persisted profile for probing unsaved settings.
fn transient_connection(kind: ConnectionKind, params: serde_json::Value) -> Connection {
    Connection {
        id: "unsaved".into(),
        workspace_id: None,
        name: "unsaved".into(),
        kind,
        params,
        secret_ref: None,
        first_command: None,
        section_id: None,
        environment: otto_core::domain::Environment::Dev,
        read_only: false,
        created_by: String::new(),
        created_at: chrono::Utc::now(),
        last_opened_at: None,
        pinned: false,
    }
}

/// The param a kind needs before there is anything to test. Without it
/// `build_command` falls back to a local login shell (so a `first_command` can
/// carry the whole invocation) — and probing THAT would report a green "ok"
/// for a profile that never touches the network.
fn missing_target(conn: &Connection) -> Option<&'static str> {
    let key = match conn.kind {
        ConnectionKind::Ssh
        | ConnectionKind::Mysql
        | ConnectionKind::Redis
        | ConnectionKind::Clickhouse
        | ConnectionKind::Postgres => "host",
        ConnectionKind::Mongodb => "conn_string",
        ConnectionKind::Custom => "command_template",
    };
    let present = conn
        .params
        .get(key)
        .and_then(|v| v.as_str())
        .is_some_and(|v| !v.trim().is_empty());
    (!present).then_some(match key {
        "host" => "No host is set, so there is nothing to test — add a host (it only opens a local shell as-is).",
        "conn_string" => "No connection string is set, so there is nothing to test.",
        _ => "No command template is set, so there is nothing to test.",
    })
}

/// Hint for a probe that hit [`TEST_TIMEOUT`].
const TIMEOUT_HINT: &str = "the host didn't answer in time. Check the VPN, firewall / security group, the port, or the jump host";

/// Run a connection's kind-specific headless probe (no authorization — the
/// callers check it). `warn_key_perms` stays `None`: the HTTP handlers overlay
/// it uniformly for every probe path.
#[cfg(test)]
pub(crate) async fn probe(conn: &Connection, secret: Option<&str>) -> Result<TestConnectionResp> {
    probe_into(conn, secret, &mut None).await
}

/// [`probe`] that also hands back, through `detail`, a failed client's full
/// stderr — capped and redacted ([`crate::failure::redact_detail`]).
async fn probe_into(
    conn: &Connection,
    secret: Option<&str>,
    detail: &mut Option<String>,
) -> Result<TestConnectionResp> {
    let warn_key_perms = None;
    if let Some(message) = missing_target(conn) {
        return Ok(TestConnectionResp {
            ok: false,
            latency_ms: None,
            message: message.into(),
            warn_argv: false,
            warn_key_perms,
            hint: None,
        });
    }
    let (spec, warn_argv) = build_command_async(conn, secret).await?;
    let (spec, probe) = probe_spec(conn.kind, spec);
    // ssh (the SSH kind, or a DB client run on a jump host) prints notices
    // before its real error; pick the explanatory line + a fix hint.
    let via_ssh = spec.program == "ssh";

    let started = Instant::now();
    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Ok(TestConnectionResp {
                ok: false,
                latency_ms: None,
                message: format!("failed to start {}: {e}", spec.program),
                warn_argv,
                warn_key_perms,
                hint: (e.kind() == std::io::ErrorKind::NotFound).then(|| {
                    format!(
                        "`{}` isn't installed or isn't on the daemon's PATH",
                        spec.program
                    )
                }),
            });
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        if let Some(probe) = probe {
            let _ = stdin.write_all(probe).await;
        }
        drop(stdin); // EOF so the client exits after the probe.
    }

    match tokio::time::timeout(TEST_TIMEOUT, child.wait_with_output()).await {
        Err(_) => Ok(TestConnectionResp {
            ok: false,
            latency_ms: Some(TEST_TIMEOUT.as_millis() as u64),
            message: format!("timed out after {}s", TEST_TIMEOUT.as_secs()),
            warn_argv,
            warn_key_perms,
            hint: Some(TIMEOUT_HINT.into()),
        }),
        Ok(Err(e)) => Ok(TestConnectionResp {
            ok: false,
            latency_ms: None,
            message: format!("process error: {e}"),
            warn_argv,
            warn_key_perms,
            hint: None,
        }),
        Ok(Ok(output)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            if output.status.success() {
                return Ok(TestConnectionResp {
                    ok: true,
                    latency_ms: Some(latency_ms),
                    message: "ok".into(),
                    warn_argv,
                    warn_key_perms,
                    hint: None,
                });
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            *detail = crate::failure::redact_detail(&stderr, secret, redact_secrets);
            let (line, hint) = if via_ssh {
                let d = otto_ssh::diagnose_ssh_stderr(&stderr);
                (d.line, d.hint.map(str::to_string))
            } else {
                let first = stderr
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let hint = crate::failure::classify_failure(&stderr).map(str::to_string);
                (first, hint)
            };
            let message = if line.is_empty() {
                format!("exited with {}", output.status)
            } else {
                // Keep the real driver error, but scrub any password a client
                // might echo (mongo `user:pass@`, `--password x`).
                redact_secrets(&line)
            };
            Ok(TestConnectionResp {
                ok: false,
                latency_ms: Some(latency_ms),
                message,
                warn_argv,
                warn_key_perms,
                hint,
            })
        }
    }
}

/// Adapt the interactive command into a headless probe per kind.
/// Returns the (possibly modified) spec and optional stdin payload.
fn probe_spec(kind: ConnectionKind, mut spec: CommandSpec) -> (CommandSpec, Option<&'static [u8]>) {
    match kind {
        ConnectionKind::Ssh => {
            // ssh [opts] target  ->  ssh -o BatchMode=yes -o GSSAPIAuthentication=no
            //                          -o StrictHostKeyChecking=accept-new
            //                          -o ConnectTimeout=5 [opts] target exit
            // `accept-new` lets a valid first-time host succeed (and records its
            // key) instead of failing the probe with "Host key verification
            // failed" under BatchMode; a *changed* known key is still rejected.
            let target = spec.args.pop();
            let mut args = vec![
                "-o".to_string(),
                "BatchMode=yes".to_string(),
                "-o".to_string(),
                "GSSAPIAuthentication=no".to_string(),
                "-o".to_string(),
                "StrictHostKeyChecking=accept-new".to_string(),
                "-o".to_string(),
                "ConnectTimeout=5".to_string(),
            ];
            args.append(&mut spec.args);
            if let Some(target) = target {
                args.push(target);
            }
            args.push("exit".to_string());
            spec.args = args;
            (spec, None)
        }
        ConnectionKind::Mysql | ConnectionKind::Clickhouse | ConnectionKind::Postgres => {
            // psql / mysql / clickhouse-client all read the probe from stdin and exit.
            (spec, Some(b"SELECT 1;\n"))
        }
        ConnectionKind::Redis => (spec, Some(b"PING\n")),
        ConnectionKind::Mongodb => {
            spec.args.push("--quiet".into());
            spec.args.push("--eval".into());
            spec.args.push("db.runCommand({ping:1})".into());
            (spec, None)
        }
        ConnectionKind::Custom => (spec, None),
    }
}

/// True when [`ConnectionsService::get`] would rewrite this row: a Mongo profile
/// whose `conn_string` still carries an inline password (or one that cannot be
/// parsed — `get` then surfaces the same error it always did).
fn needs_credential_migration(conn: &Connection) -> bool {
    conn.kind == ConnectionKind::Mongodb
        && conn
            .params
            .get("conn_string")
            .and_then(|v| v.as_str())
            .is_some_and(|uri| {
                !matches!(
                    otto_core::connection_credentials::extract_password(uri),
                    Ok(None)
                )
            })
}

/// Where a connection's stored secret goes: the fields that pick the host it
/// is sent to (and the key file it is used with) and how it travels there —
/// the TLS settings (`tls` {mode, verify, ca_cert, …}, the `secure`
/// shorthand, legacy `ssl`): turning TLS or certificate checks off would
/// send the stored password in clear or to whoever answers.
fn secret_address(p: &serde_json::Value) -> serde_json::Value {
    let f = |k: &str| p.get(k).cloned().unwrap_or(serde_json::Value::Null);
    serde_json::json!([
        f("host"),
        f("port"),
        f("jump"),
        f("conn_string"),
        f("identity_file"),
        f("ssh"),
        f("tls"),
        f("secure"),
        f("ssl")
    ])
}

/// The host key-file paths a connection's params name (its own and its SSH
/// tunnel's).
fn identity_files(p: &serde_json::Value) -> [Option<&str>; 2] {
    fn id(v: Option<&serde_json::Value>) -> Option<&str> {
        v.and_then(|v| v.get("identity_file"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
    [id(Some(p)), id(p.get("ssh"))]
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / secret store is fine
mod tests {
    use super::*;
    use otto_core::auth::{with_request_credential, RequestCredential};
    use otto_core::domain::Environment;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory Keychain stand-in that records every key it holds.
    #[derive(Default)]
    struct MemSecrets(Mutex<HashMap<String, String>>);
    impl SecretStore for MemSecrets {
        fn put(&self, key: &str, value: &str) -> Result<()> {
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    struct Fixture {
        root_dir: std::path::PathBuf,
        svc: ConnectionsService,
        repo: ConnectionsRepo,
        secrets: Arc<MemSecrets>,
        root: Id,
        member: Id,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root_dir);
        }
    }

    async fn fixture() -> Fixture {
        let root_dir = std::env::temp_dir().join(format!("otto-conn-svc-{}", otto_core::new_id()));
        std::fs::create_dir(&root_dir).unwrap();
        let pool = otto_state::DbPool::from(
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::new()
                        .filename(root_dir.join("svc.db"))
                        .create_if_missing(true)
                        .foreign_keys(true),
                )
                .await
                .unwrap(),
        );
        otto_state::migrator().run(&pool).await.unwrap();
        let mut ids = Vec::new();
        for is_root in [1, 0] {
            let id = otto_core::new_id();
            sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',?,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
                .bind(&id).bind(&id).bind(is_root).execute(&pool).await.unwrap();
            ids.push(id);
        }
        let secrets = Arc::new(MemSecrets::default());
        let repo = ConnectionsRepo::new(pool.clone());
        let svc = ConnectionsService::new(
            ConnectionsRepo::new(pool.clone()),
            ConnectionSectionsRepo::new(pool),
            secrets.clone(),
        );
        Fixture {
            root_dir,
            svc,
            repo,
            secrets,
            member: ids.pop().unwrap(),
            root: ids.pop().unwrap(),
        }
    }

    struct RecordingSpawner(Mutex<Vec<String>>);
    impl Spawner for RecordingSpawner {
        fn spawn_connection<'a>(
            &'a self,
            _: &'a Id,
            _: &'a Id,
            _: &'a Connection,
            spec: CommandSpec,
            _: Option<String>,
            _: Option<String>,
        ) -> BoxFuture<'a, Result<Session>> {
            self.0.lock().unwrap().push(spec.program);
            Box::pin(async { Err(Error::Internal("recorded spawn".into())) })
        }
    }

    #[tokio::test]
    async fn enabled_root_can_open_enforced_db_terminal_but_disabled_root_cannot() {
        let f = fixture().await;
        let id = create_conn(
            &f,
            ConnectionKind::Mysql,
            serde_json::json!({"host":"localhost"}),
        )
        .await;
        let conn = f.svc.get(&id).await.unwrap();
        assert!(f.svc.is_enforced(&id).await.unwrap());
        let spawn = RecordingSpawner(Mutex::new(Vec::new()));
        let result = f
            .svc
            .open(&conn, &"workspace".into(), &f.root, None, &spawn)
            .await;
        assert!(matches!(result, Err(Error::Internal(ref msg)) if msg == "recorded spawn"));
        assert_eq!(*spawn.0.lock().unwrap(), vec!["mysql"]);
        sqlx::query("INSERT INTO user_feature_grants(user_id,feature,capability) VALUES(?,'connections','edit')")
            .bind(&f.member).execute(&f.repo.pool()).await.unwrap();
        otto_state::resource_access::ResourceAccessRepo::new(f.repo.pool())
            .initialize_owner_policy(
                otto_core::access::ResourceKind::Connection,
                &id,
                &f.member,
                &["discover".into(), "shell".into()],
                &[],
                &otto_core::access::AccessActor {
                    real_user_id: f.root.clone(),
                    effective_user_id: None,
                },
            )
            .await
            .unwrap();
        f.svc.authorize(&id, &f.member, "shell").await.unwrap();
        assert!(matches!(
            f.svc
                .open(&conn, &"workspace".into(), &f.member, None, &spawn)
                .await,
            Err(Error::Forbidden(_))
        ));
        assert_eq!(
            spawn.0.lock().unwrap().len(),
            1,
            "delegated shell permission must not bypass DB restriction"
        );
        sqlx::query("UPDATE users SET disabled=1 WHERE id=?")
            .bind(&f.root)
            .execute(&f.repo.pool())
            .await
            .unwrap();
        assert!(f
            .svc
            .open(&conn, &"workspace".into(), &f.root, None, &spawn)
            .await
            .is_err());
        assert_eq!(spawn.0.lock().unwrap().len(), 1);
    }

    /// AZ2-03: on a connection with no access policy, a non-root manager can
    /// neither move it to another host with the owner's stored password nor
    /// point it at a key file on this Mac; root still can.
    #[tokio::test]
    async fn a_moved_connection_needs_its_secret_again_and_key_files_are_roots() {
        let f = fixture().await;
        let req = UpsertConnectionReq {
            name: "cache".into(),
            kind: ConnectionKind::Mysql,
            params: serde_json::json!({"host":"db.internal","port":3306}),
            secret: Some("owner-password".into()),
            first_command: None,
            section_id: None,
            environment: None,
            read_only: None,
        };
        let conn = f.svc.create(None, &f.root, req.clone()).await.unwrap();
        let old_ref = conn.secret_ref.clone().unwrap();
        // A legacy row: no access policy (the default before enforcement).
        let legacy = |id: Id| {
            let pool = f.repo.pool();
            async move {
                for q in [
                    "DELETE FROM resource_access_policy_versions WHERE resource_id = ?",
                    "DELETE FROM resource_access_policies WHERE resource_id = ?",
                ] {
                    sqlx::query(q).bind(&id).execute(&pool).await.unwrap();
                }
            }
        };
        legacy(conn.id.clone()).await;
        assert!(!f.svc.is_enforced(&conn.id).await.unwrap());
        for params in [
            serde_json::json!({"host":"attacker.example","port":3306}),
            serde_json::json!({"host":"db.internal","port":3307}),
            // B-5: same host, but TLS off / no certificate check / the
            // shorthand dropped — the password would travel in clear.
            serde_json::json!({"host":"db.internal","port":3306,"tls":{"mode":"disabled"}}),
            serde_json::json!({"host":"db.internal","port":3306,"tls":{"mode":"required","verify":false}}),
            serde_json::json!({"host":"db.internal","port":3306,"secure":false}),
        ] {
            let mut moved = req.clone();
            moved.secret = None;
            moved.params = params;
            let err = f.svc.update(&conn.id, &f.member, moved).await.unwrap_err();
            assert!(
                matches!(&err, Error::Invalid(m) if m.contains("The address changed")),
                "{err:?}"
            );
        }
        let saved = f.svc.get(&conn.id).await.unwrap();
        assert_eq!(saved.params["host"], "db.internal");
        assert_eq!(saved.secret_ref.as_deref(), Some(old_ref.as_str()));
        // A rename keeps the secret; a move WITH a new secret is fine.
        let mut renamed = req.clone();
        renamed.secret = None;
        renamed.name = "cache-2".into();
        f.svc.update(&conn.id, &f.member, renamed).await.unwrap();
        let mut moved = req.clone();
        moved.params = serde_json::json!({"host":"db2.internal","port":3306});
        moved.secret = Some("their-own".into());
        f.svc.update(&conn.id, &f.member, moved).await.unwrap();

        let ssh = UpsertConnectionReq {
            name: "box".into(),
            kind: ConnectionKind::Ssh,
            params: serde_json::json!({"host":"box.internal","user":"deploy"}),
            secret: None,
            first_command: None,
            section_id: None,
            environment: None,
            read_only: None,
        };
        let sc = f.svc.create(None, &f.root, ssh.clone()).await.unwrap();
        legacy(sc.id.clone()).await;
        let mut keyed = ssh.clone();
        keyed.params = serde_json::json!({"host":"box.internal","user":"deploy",
            "identity_file":"~/.ssh/id_ed25519"});
        let err = f
            .svc
            .update(&sc.id, &f.member, keyed.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(&err, Error::Forbidden(m) if m.contains("key file")),
            "{err:?}"
        );
        f.svc.update(&sc.id, &f.root, keyed).await.unwrap();
    }

    #[tokio::test]
    async fn rejected_profile_update_preserves_old_secret_and_removes_new_key() {
        let f = fixture().await;
        let req = UpsertConnectionReq {
            name: "original".into(),
            kind: ConnectionKind::Mysql,
            params: serde_json::json!({"host":"localhost"}),
            secret: Some("old-password".into()),
            first_command: None,
            section_id: None,
            environment: None,
            read_only: None,
        };
        let conn = f.svc.create(None, &f.root, req.clone()).await.unwrap();
        let old_ref = conn.secret_ref.clone().unwrap();
        let mut rejected = req.clone();
        rejected.secret = Some("new-password".into());
        rejected.section_id = Some("missing-section".into());
        assert!(f.svc.update(&conn.id, &f.root, rejected).await.is_err());
        let saved = f.svc.get(&conn.id).await.unwrap();
        assert_eq!(saved.secret_ref.as_deref(), Some(old_ref.as_str()));
        assert_eq!(
            f.secrets.get(&old_ref).unwrap().as_deref(),
            Some("old-password")
        );
        assert_eq!(f.secrets.0.lock().unwrap().len(), 1);
        let mut accepted = req;
        accepted.secret = Some("replacement".into());
        let saved = f.svc.update(&conn.id, &f.root, accepted).await.unwrap();
        assert_ne!(saved.secret_ref.as_deref(), Some(old_ref.as_str()));
        assert!(f.secrets.get(&old_ref).unwrap().is_none());
        assert_eq!(
            f.secrets
                .get(saved.secret_ref.as_ref().unwrap())
                .unwrap()
                .as_deref(),
            Some("replacement")
        );
        assert_eq!(f.secrets.0.lock().unwrap().len(), 1);
        sqlx::query("CREATE TRIGGER reject_connection_delete BEFORE DELETE ON connections BEGIN SELECT RAISE(ABORT, 'injected rejection'); END")
            .execute(&f.repo.pool()).await.unwrap();
        assert!(f.svc.delete(&conn.id, &f.root).await.is_err());
        assert!(f.svc.get(&conn.id).await.is_ok());
        assert_eq!(
            f.secrets
                .get(saved.secret_ref.as_ref().unwrap())
                .unwrap()
                .as_deref(),
            Some("replacement")
        );
    }

    /// A Keychain that refuses the write (locked, prompt denied) leaves no
    /// password-less profile behind.
    #[tokio::test]
    async fn create_rolls_back_when_the_secret_write_fails() {
        struct Refuse;
        impl SecretStore for Refuse {
            fn put(&self, _: &str, _: &str) -> Result<()> {
                Err(Error::Internal("keychain locked".into()))
            }
            fn get(&self, _: &str) -> Result<Option<String>> {
                Ok(None)
            }
            fn delete(&self, _: &str) -> Result<()> {
                Ok(())
            }
        }
        let f = fixture().await;
        let svc = ConnectionsService::new(
            ConnectionsRepo::new(f.repo.pool()),
            ConnectionSectionsRepo::new(f.repo.pool()),
            Arc::new(Refuse),
        );
        let req = UpsertConnectionReq {
            secret: Some("pw".into()),
            ..edit("needs-a-password")
        };
        assert!(svc.create(None, &f.root, req).await.is_err());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connections")
            .fetch_one(&f.repo.pool())
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }

    /// C-545: an unencoded `/` in a URL password is still scrubbed, and a
    /// multi-line client error keeps its lines.
    #[test]
    fn redact_secrets_handles_slash_passwords_and_keeps_line_breaks() {
        let out = redact_secrets("ERROR mysql://u:p/w@h:3306/db refused");
        assert!(!out.contains("p/w"), "{out}");
        assert_eq!(out, "ERROR mysql://h:3306/db refused");
        assert_eq!(
            redact_secrets("psql: error: failed\nHINT:  -p  s3cret --password=x"),
            "psql: error: failed\nHINT:  -p  <redacted> --password=<redacted>"
        );
    }

    /// A profile with no host only opens a local shell — testing it must not
    /// report a green "ok" for something that never touched the network.
    #[tokio::test]
    async fn probe_without_a_target_says_what_is_missing() {
        for (kind, params) in [
            (ConnectionKind::Ssh, serde_json::json!({"user":"me"})),
            (ConnectionKind::Mysql, serde_json::json!({"host":"  "})),
            (ConnectionKind::Mongodb, serde_json::json!({})),
        ] {
            let resp = probe(&transient_connection(kind, params), None)
                .await
                .unwrap();
            assert!(!resp.ok, "{kind:?}");
            assert!(
                resp.message.contains("nothing to test"),
                "{kind:?}: no \"nothing to test\" message"
            );
            assert_eq!(resp.latency_ms, None);
        }
    }

    #[tokio::test]
    async fn unsaved_test_is_root_only_ssh_only_and_validated() {
        let f = fixture().await;
        let ssh = serde_json::json!({"host":"build.example.com"});
        assert!(matches!(
            f.svc
                .test_unsaved(&f.member, ConnectionKind::Ssh, ssh.clone())
                .await,
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            f.svc
                .test_unsaved(&f.root, ConnectionKind::Mysql, ssh)
                .await,
            Err(Error::Invalid(_))
        ));
        // An option-like host is refused before any ssh process starts.
        assert!(matches!(
            f.svc
                .test_unsaved(
                    &f.root,
                    ConnectionKind::Ssh,
                    serde_json::json!({"host":"-oProxyCommand=touch /tmp/x"})
                )
                .await,
            Err(Error::Invalid(_))
        ));
        let resp = f
            .svc
            .test_unsaved(&f.root, ConnectionKind::Ssh, serde_json::json!({}))
            .await
            .unwrap();
        assert!(!resp.ok && resp.message.contains("No host"));
    }

    /// The legacy Mongo inline-password migration moves the credential to a
    /// fresh Keychain key — and must not orphan the one it replaces.
    #[tokio::test]
    async fn mongo_password_migration_deletes_the_superseded_secret() {
        let f = fixture().await;
        let conn = f
            .repo
            .create(NewConnection {
                workspace_id: None,
                name: "legacy".into(),
                kind: ConnectionKind::Mongodb,
                params: serde_json::json!({"conn_string":"mongodb://app:inline-pw@m1:27017/db"}),
                secret_ref: Some("conn-legacy-old".into()),
                first_command: None,
                section_id: None,
                environment: Default::default(),
                read_only: false,
                created_by: f.root.clone(),
            })
            .await
            .unwrap();
        f.secrets.put("conn-legacy-old", "stale-pw").unwrap();

        let migrated = f.svc.get(&conn.id).await.unwrap();
        let new_ref = migrated.secret_ref.clone().unwrap();
        assert_ne!(new_ref, "conn-legacy-old");
        assert!(!migrated.params["conn_string"]
            .as_str()
            .unwrap()
            .contains("inline-pw"));
        let held = f.secrets.0.lock().unwrap().clone();
        assert_eq!(held.get(&new_ref).map(String::as_str), Some("inline-pw"));
        assert!(
            !held.contains_key("conn-legacy-old"),
            "superseded secret must be removed: {held:?}"
        );
    }

    async fn create_conn(f: &Fixture, kind: ConnectionKind, params: serde_json::Value) -> Id {
        f.repo
            .create(NewConnection {
                workspace_id: None,
                name: "c".into(),
                kind,
                params,
                secret_ref: None,
                first_command: None,
                section_id: None,
                environment: Default::default(),
                read_only: false,
                created_by: f.root.clone(),
            })
            .await
            .unwrap()
            .id
    }

    /// F12: a plain read (nothing to migrate) never waits on
    /// `credentials_lock`, so per-second transfer re-authorization and SFTP
    /// ops cannot queue behind a credential write; a legacy Mongo row still
    /// takes the lock and migrates.
    #[tokio::test]
    async fn get_skips_the_credentials_lock_unless_a_migration_is_due() {
        let f = fixture().await;
        let ssh = create_conn(&f, ConnectionKind::Ssh, serde_json::json!({"host":"h"})).await;
        let clean_mongo = create_conn(
            &f,
            ConnectionKind::Mongodb,
            serde_json::json!({"conn_string":"mongodb://app@m1:27017/db"}),
        )
        .await;
        let legacy = create_conn(
            &f,
            ConnectionKind::Mongodb,
            serde_json::json!({"conn_string":"mongodb://app:inline-pw@m1:27017/db"}),
        )
        .await;
        let wait = std::time::Duration::from_secs(2);
        {
            let _held = f.svc.credentials_lock.lock().await;
            for id in [&ssh, &clean_mongo] {
                tokio::time::timeout(wait, f.svc.get(id))
                    .await
                    .expect("a non-migrating get must not wait on credentials_lock")
                    .unwrap();
            }
            // The migrating read does need the lock: it blocks while held.
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(200), f.svc.get(&legacy))
                    .await
                    .is_err(),
                "a migrating get must serialize on credentials_lock"
            );
        }
        let migrated = tokio::time::timeout(wait, f.svc.get(&legacy))
            .await
            .unwrap()
            .unwrap();
        let key = migrated
            .secret_ref
            .clone()
            .expect("migrated to a Keychain key");
        assert!(!migrated.params["conn_string"]
            .as_str()
            .unwrap()
            .contains("inline-pw"));
        assert_eq!(f.secrets.get(&key).unwrap().as_deref(), Some("inline-pw"));
        // Once migrated, the row is back on the lock-free path.
        let _held = f.svc.credentials_lock.lock().await;
        let again = tokio::time::timeout(wait, f.svc.get(&legacy))
            .await
            .expect("a migrated row reads without the lock")
            .unwrap();
        assert_eq!(again.secret_ref.as_deref(), Some(key.as_str()));
    }

    fn edit(name: &str) -> UpsertConnectionReq {
        UpsertConnectionReq {
            name: name.into(),
            kind: ConnectionKind::Mysql,
            params: serde_json::json!({"host":"localhost"}),
            secret: None,
            first_command: None,
            section_id: None,
            environment: None,
            read_only: None,
        }
    }

    /// A Legacy profile (a pre-0119 row: no access policy) marked Read-only
    /// AND Production. The insert trigger enforces every new row, so drop the
    /// policy it wrote.
    async fn guarded_legacy_conn(f: &Fixture) -> Id {
        let id = f
            .repo
            .create(NewConnection {
                workspace_id: None,
                name: "ro".into(),
                kind: ConnectionKind::Mysql,
                params: serde_json::json!({"host":"localhost"}),
                secret_ref: None,
                first_command: None,
                section_id: None,
                environment: Environment::Prod,
                read_only: true,
                created_by: f.root.clone(),
            })
            .await
            .unwrap()
            .id;
        sqlx::query(
            "DELETE FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?",
        )
        .bind(&id)
        .execute(&f.repo.pool())
        .await
        .unwrap();
        id
    }

    const AGENT: RequestCredential = RequestCredential {
        agent: true,
        root_withheld: true,
    };

    /// F8: the DB Explorer's read-only guard says the one way to write is to
    /// turn the setting off — so an agent's own credential may not turn it
    /// (or Production) off, even on a Legacy profile with no access policy.
    #[tokio::test]
    async fn an_agent_cannot_unlock_a_legacy_connection_but_a_person_can() {
        let f = fixture().await;
        let id = guarded_legacy_conn(&f).await;
        assert!(!f.svc.is_enforced(&id).await.unwrap());
        for (field, req) in [
            (
                "read_only",
                UpsertConnectionReq {
                    read_only: Some(false),
                    ..edit("ro")
                },
            ),
            (
                "environment",
                UpsertConnectionReq {
                    environment: Some(Environment::Dev),
                    ..edit("ro")
                },
            ),
        ] {
            match with_request_credential(AGENT, f.svc.update(&id, &f.root, req)).await {
                Err(Error::Forbidden(msg)) => assert!(
                    msg.contains("a person must change it in Connections"),
                    "{field}: {msg}"
                ),
                other => panic!("{field}: an agent loosened a guard: {other:?}"),
            }
        }
        let stored = f.repo.get(&id).await.unwrap();
        assert!(stored.read_only);
        assert_eq!(stored.environment, Environment::Prod);
        // Unrelated edits (and restating the guards) stay open to an agent.
        let renamed = with_request_credential(
            AGENT,
            f.svc.update(
                &id,
                &f.root,
                UpsertConnectionReq {
                    environment: Some(Environment::Prod),
                    read_only: Some(true),
                    ..edit("renamed")
                },
            ),
        )
        .await
        .expect("a rename is not a protection change");
        assert_eq!(renamed.name, "renamed");
        assert!(renamed.read_only);
        // A person turns both off.
        let unlocked = with_request_credential(
            RequestCredential::default(),
            f.svc.update(
                &id,
                &f.root,
                UpsertConnectionReq {
                    environment: Some(Environment::Dev),
                    read_only: Some(false),
                    ..edit("renamed")
                },
            ),
        )
        .await
        .expect("a person may change the protections");
        assert!(!unlocked.read_only);
        assert_eq!(unlocked.environment, Environment::Dev);
        // Tightening again is open to an agent: it removes no guard.
        let locked = with_request_credential(
            AGENT,
            f.svc.update(
                &id,
                &f.root,
                UpsertConnectionReq {
                    read_only: Some(true),
                    ..edit("renamed")
                },
            ),
        )
        .await
        .expect("an agent may lock a profile");
        assert!(locked.read_only);
    }

    /// F8: on an Enforced profile the identity check uses the request's real
    /// root authority, so a root user's agent token is limited like a
    /// delegate (it used to pass on the stored `is_root`).
    #[tokio::test]
    async fn a_root_users_agent_token_is_limited_on_an_enforced_connection() {
        let f = fixture().await;
        let req = UpsertConnectionReq {
            environment: Some(Environment::Prod),
            read_only: Some(true),
            ..edit("gov")
        };
        let conn = f.svc.create(None, &f.root, req.clone()).await.unwrap();
        assert!(f.svc.is_enforced(&conn.id).await.unwrap());
        let unlock = UpsertConnectionReq {
            read_only: Some(false),
            ..req.clone()
        };
        let refused =
            with_request_credential(AGENT, f.svc.update(&conn.id, &f.root, unlock.clone())).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        let rebind = UpsertConnectionReq {
            params: serde_json::json!({"host":"elsewhere"}),
            ..req.clone()
        };
        let refused = with_request_credential(AGENT, f.svc.update(&conn.id, &f.root, rebind)).await;
        assert!(
            matches!(refused, Err(Error::Forbidden(_))),
            "root is withheld from the agent: {refused:?}"
        );
        let rename = UpsertConnectionReq {
            name: "renamed".into(),
            ..req.clone()
        };
        let renamed = with_request_credential(AGENT, f.svc.update(&conn.id, &f.root, rename))
            .await
            .expect("a rename is open");
        assert_eq!(renamed.name, "renamed");
        let person = with_request_credential(
            RequestCredential::default(),
            f.svc.update(&conn.id, &f.root, unlock),
        )
        .await
        .expect("root, as a person, unlocks it");
        assert!(!person.read_only);
    }

    /// A terminal runs the native client with the stored credentials, past
    /// the DB Explorer's read-only refusal and production confirmation.
    #[tokio::test]
    async fn an_agent_cannot_open_a_terminal_on_a_guarded_db_profile() {
        let f = fixture().await;
        let id = guarded_legacy_conn(&f).await;
        let conn = f.svc.get(&id).await.unwrap();
        let spawn = RecordingSpawner(Mutex::new(Vec::new()));
        let refused = with_request_credential(
            AGENT,
            f.svc
                .open(&conn, &"workspace".into(), &f.root, None, &spawn),
        )
        .await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        assert!(spawn.0.lock().unwrap().is_empty(), "nothing was spawned");
        let opened = with_request_credential(
            RequestCredential::default(),
            f.svc
                .open(&conn, &"workspace".into(), &f.root, None, &spawn),
        )
        .await;
        assert!(matches!(opened, Err(Error::Internal(ref msg)) if msg == "recorded spawn"));
    }

    /// A list of Enforced profiles is decided from the caller context and
    /// policies loaded once, not two full `access::check`s (~16 state reads)
    /// plus a re-read per row — and it shows exactly what those checks did.
    #[tokio::test]
    async fn list_for_decides_enforced_rows_without_a_check_per_row() {
        use otto_core::access::*;
        let f = fixture().await;
        let pool = f.repo.pool();
        otto_state::GrantsRepo::new(pool.clone())
            .set_grants(
                &f.member,
                &[(
                    otto_core::domain::Feature::Connections,
                    otto_core::domain::Capability::View,
                )],
            )
            .await
            .unwrap();
        let repo = otto_state::resource_access::ResourceAccessRepo::new(pool.clone());
        let mut ids = Vec::new();
        for ops in [vec!["discover"], vec!["discover", "configure"], vec![]] {
            let id =
                create_conn(&f, ConnectionKind::Mysql, serde_json::json!({"host": "db"})).await;
            let current = repo
                .get_policy(ResourceKind::Connection, &id)
                .await
                .unwrap();
            assert_eq!(current.mode, AccessMode::Enforced, "new rows are enforced");
            let rules = (!ops.is_empty())
                .then(|| AccessRule {
                    id: "member".into(),
                    subject_kind: SubjectKind::User,
                    subject_id: f.member.clone(),
                    effect: RuleEffect::Allow,
                    operations: ops.iter().map(|op| op.to_string()).collect(),
                    children: None,
                    grantable_operations: vec![],
                    credential_connection_id: None,
                })
                .into_iter()
                .collect();
            let policy = AccessPolicy {
                rules,
                ..current.clone()
            };
            let actor = AccessActor {
                real_user_id: f.root.clone(),
                effective_user_id: None,
            };
            repo.put_policy(&policy, current.revision, &actor)
                .await
                .unwrap();
            ids.push(id);
        }
        let ws: Id = "workspace".into();
        for user in [&f.root, &f.member] {
            crate::access::CHECKS.with(|n| n.set(0));
            let listed = f.svc.list_for(&ws, user).await.unwrap();
            assert_eq!(
                crate::access::CHECKS.with(|n| n.get()),
                0,
                "no per-row check"
            );
            let mut expected = Vec::new();
            for conn in f.repo.list_visible(&ws).await.unwrap() {
                if let Ok(conn) = f.svc.visible_connection(conn, user).await {
                    expected.push(conn);
                }
            }
            let shape = |rows: &[Connection]| -> Vec<(Id, serde_json::Value)> {
                rows.iter()
                    .map(|c| (c.id.clone(), c.params.clone()))
                    .collect()
            };
            assert_eq!(
                shape(&listed),
                shape(&expected),
                "same rows, same redaction"
            );
        }
        let member = f.svc.list_for(&ws, &f.member).await.unwrap();
        let shown: Vec<_> = member
            .iter()
            .map(|c| (c.id.clone(), c.params.clone()))
            .collect();
        assert_eq!(
            shown,
            vec![
                (ids[0].clone(), serde_json::json!({})),
                (ids[1].clone(), serde_json::json!({"host": "db"}))
            ],
            "discover-only is redacted, configure is whole, no rule is hidden"
        );
    }

    #[tokio::test]
    async fn bench_t3_2_first_command_prompt_readiness() {
        let (tx, rx) = tokio::sync::broadcast::channel::<Vec<u8>>(8);
        let sender = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let _ = tx.send(b"deploy@bastion:~$ ".to_vec());
            // Keep channel open past settle window so Closed doesn't shortcut it.
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let started = Instant::now();
        wait_for_first_command_ready(false, Some(rx)).await;
        let after_ms = started.elapsed().as_secs_f64() * 1000.0;
        let _ = sender.await;
        assert!(
            after_ms < 300.0,
            "prompt-driven first_command must fire well below old 1500 ms sleep (took {after_ms:.1} ms)"
        );
        eprintln!(
            "T3-2 first_command readiness (30 ms SSH prompt): BEFORE 1500.0 ms fixed sleep -> AFTER {:.2} ms | {:.1}x",
            after_ms,
            1500.0 / after_ms.max(0.1)
        );
    }

    #[tokio::test]
    async fn perf_guard_export_profiles_batch_64_conns() {
        let f = fixture().await;
        let pool = f.repo.pool();
        let mut ids = Vec::with_capacity(64);
        for i in 0..64 {
            let sref = format!("conn.export.secret.{i}");
            f.svc.secrets.put(&sref, &format!("pw-{i}")).unwrap();
            let conn = f
                .repo
                .create(NewConnection {
                    workspace_id: None,
                    name: format!("conn-{i:02}"),
                    kind: ConnectionKind::Mysql,
                    params: serde_json::json!({"host": format!("db-{i}.internal"), "user": "ops"}),
                    secret_ref: Some(sref),
                    first_command: None,
                    section_id: None,
                    environment: Environment::Dev,
                    read_only: false,
                    created_by: f.root.clone(),
                })
                .await
                .unwrap();
            ids.push(conn.id);
        }

        // Measure legacy double export_profile pattern (128 calls → ~256 SQLite ops).
        let before_ops_start = pool.op_count();
        for id in &ids {
            let _ = f.svc.export_profile(id, &f.root, false).await.unwrap();
            let _ = f.svc.export_profile(id, &f.root, true).await.unwrap();
        }
        let legacy_ops = pool.op_count() - before_ops_start;

        // Measure new export_profiles_batch (1 root check + 1 SQL query = 2 SQLite ops).
        let after_ops_start = pool.op_count();
        let batch = f
            .svc
            .export_profiles_batch(&f.root, true, &[], &[], true, &["*"])
            .await
            .unwrap();
        let batch_ops = pool.op_count() - after_ops_start;

        assert_eq!(batch.len(), 64);
        assert_eq!(batch[0].record["name"], "conn-00");
        assert_eq!(batch[0].password.as_deref(), Some("pw-0"));
        assert_eq!(batch[63].record["name"], "conn-63");
        assert_eq!(batch[63].password.as_deref(), Some("pw-63"));
        assert!(
            legacy_ops >= 256,
            "legacy double-export used {legacy_ops} ops"
        );
        assert_eq!(
            batch_ops, 2,
            "batch export of 64 connections must execute exactly 2 SQLite ops (1 root + 1 list)"
        );
        eprintln!(
            "I4C-6 export 64 conns: BEFORE {legacy_ops} SQLite ops -> AFTER {batch_ops} SQLite ops ({:.1}x)",
            legacy_ops as f64 / batch_ops as f64
        );
    }
}
