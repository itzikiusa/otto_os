//! Governed asynchronous SFTP transfers. Partial files have unique names and
//! only become the destination after successful transfer and reauthorization.
use crate::http::{
    check_conn_role, expand_home, open_sftp_with_connection, ApiErr, ConnectionsCtx,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Extension, Json,
};
use otto_core::{
    api::{SftpTransfer, SftpTransferReq},
    auth::AuthUser,
    domain::WorkspaceRole,
    Error, Id,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;
mod verified;
pub(crate) use verified::preview;

struct Job {
    user: Id,
    connection: Id,
    snapshot: SftpTransfer,
    cancel: watch::Sender<bool>,
    touched: Instant,
    resume: Option<verified::Checkpoint>,
}
#[derive(Default)]
pub(crate) struct Transfers(Mutex<HashMap<Id, Job>>);
impl Transfers {
    fn insert(
        &self,
        user: Id,
        connection: Id,
        snapshot: SftpTransfer,
    ) -> Result<watch::Receiver<bool>, Error> {
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        jobs.retain(|_, j| {
            j.resume.is_some()
                || j.snapshot.status == "running"
                || j.snapshot.status == "finalizing"
                || j.touched.elapsed() < Duration::from_secs(1800)
        });
        if jobs.len() >= 128 {
            let oldest = jobs
                .iter()
                .filter(|(_, j)| {
                    j.resume.is_none()
                        && !matches!(j.snapshot.status.as_str(), "running" | "finalizing")
                })
                .min_by_key(|(_, j)| j.touched)
                .map(|(id, _)| id.clone());
            if let Some(id) = oldest {
                jobs.remove(&id);
            } else {
                return Err(Error::Conflict("too many active transfers".into()));
            }
        }
        let (cancel, rx) = watch::channel(false);
        jobs.insert(
            snapshot.id.clone(),
            Job {
                user,
                connection,
                snapshot,
                cancel,
                touched: Instant::now(),
                resume: None,
            },
        );
        Ok(rx)
    }
    fn update(&self, snapshot: &SftpTransfer) {
        if let Some(job) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&snapshot.id)
        {
            job.snapshot = snapshot.clone();
            job.touched = Instant::now();
        }
    }
    fn list(&self, user: &str, conn: &str) -> Vec<SftpTransfer> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|j| j.user == user && j.connection == conn)
            .map(|j| j.snapshot.clone())
            .collect()
    }
    fn cancel(&self, user: &str, conn: &str, id: &str) -> Result<(), Error> {
        let jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let job = jobs
            .get(id)
            .filter(|j| j.user == user && j.connection == conn)
            .ok_or_else(|| Error::NotFound("transfer".into()))?;
        if job.snapshot.status == "running" {
            let _ = job.cancel.send(true);
        }
        Ok(())
    }
}

async fn authorize_transfer(
    ctx: &dyn ConnectionsCtx,
    actor: &Id,
    id: &Id,
    params: &serde_json::Value,
    operation: &str,
) -> Result<(), Error> {
    let user = otto_state::UsersRepo::new(ctx.pool()).get(actor).await?;
    if user.disabled {
        return Err(Error::Forbidden("account disabled".into()));
    }
    let conn = ctx.connections().get(id).await?;
    check_conn_role(ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let governed = ctx.connections().is_enforced(id).await?;
    // A transfer reads or writes a DAEMON-HOST path: root-only for every
    // connection, Legacy included (S6-302).
    if !user.is_root {
        return Err(Error::Forbidden(crate::http::HOST_PATH_ROOT_ONLY.into()));
    }
    if !governed && crate::http::owner_private_enabled(ctx).await {
        crate::http::require_conn_owner_or_root(&user, &conn)?;
    }
    ctx.connections().authorize(id, actor, operation).await?;
    if operation == "sftp_write" && conn.read_only {
        return Err(Error::Forbidden("This SSH profile is read-only".into()));
    }
    if &conn.params != params {
        return Err(Error::Conflict(
            "connection settings changed during transfer".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn list(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> Result<Json<Vec<SftpTransfer>>, ApiErr> {
    let conn = ctx.connections().get(&id).await?;
    check_conn_role(&ctx, &user, &conn, WorkspaceRole::Editor).await?;
    let items = ctx.connections().transfers.list(&user.id, &id);
    // Authorize each distinct direction present at most ONCE outside the loop
    // (at most 2 checks total instead of N serial DB+policy round-trips).
    let has_upload = items.iter().any(|t| t.direction == "upload");
    let has_download = items.iter().any(|t| t.direction != "upload");
    if has_upload {
        ctx.connections()
            .authorize(&id, &user.id, "sftp_write")
            .await?;
    }
    if has_download {
        ctx.connections()
            .authorize(&id, &user.id, "sftp_read")
            .await?;
    }
    Ok(Json(items))
}
pub(crate) async fn cancel(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, transfer)): Path<(Id, Id)>,
) -> Result<StatusCode, ApiErr> {
    // The initiating actor can always stop its own work, including after access
    // revocation; this endpoint cannot discover another actor's transfer.
    ctx.connections()
        .transfers
        .cancel(&user.id, &id, &transfer)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct SftpTransferQuery {
    #[serde(default)]
    pub overwrite: bool,
}

pub(crate) async fn start_route(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SftpTransferQuery>,
    Json(request): Json<verified::Request>,
) -> Result<(StatusCode, Json<SftpTransfer>), ApiErr> {
    if request.verify.is_some() || request.resume_id.is_some() {
        return verified::start(ctx, user, id, request, q.overwrite).await;
    }
    start_with_overwrite(ctx, user, id, request.transfer, q.overwrite).await
}

#[cfg(test)]
pub(crate) async fn start(
    State(ctx): State<Arc<dyn ConnectionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SftpTransferReq>,
) -> Result<(StatusCode, Json<SftpTransfer>), ApiErr> {
    start_with_overwrite(ctx, user, id, req, false).await
}

async fn start_with_overwrite(
    ctx: Arc<dyn ConnectionsCtx>,
    user: otto_core::domain::User,
    id: Id,
    req: SftpTransferReq,
    overwrite: bool,
) -> Result<(StatusCode, Json<SftpTransfer>), ApiErr> {
    let upload = match req.direction.as_str() {
        "upload" => true,
        "download" => false,
        _ => return Err(Error::Invalid("direction must be upload or download".into()).into()),
    };
    if req.local_path.trim().is_empty() || req.remote_path.trim().is_empty() {
        return Err(Error::Invalid("local_path and remote_path are required".into()).into());
    }
    let timeout = req.timeout_secs.unwrap_or(600);
    if !(1..=600).contains(&timeout) {
        return Err(Error::Invalid("timeout_secs must be between 1 and 600".into()).into());
    }
    // Root-only for every connection (S6-302): the local side is a path on
    // the daemon host.
    {
        let current = otto_state::UsersRepo::new(ctx.pool()).get(&user.id).await?;
        if !current.is_root || current.disabled {
            return Err(Error::Forbidden(crate::http::HOST_PATH_ROOT_ONLY.into()).into());
        }
    }
    let operation = if upload { "sftp_write" } else { "sftp_read" };
    let (connection, sftp) =
        open_sftp_with_connection(&ctx, &user, &id, WorkspaceRole::Editor, operation).await?;
    let mut local = expand_home(&req.local_path)?;
    if !upload && tokio::fs::metadata(&local).await.is_ok_and(|m| m.is_dir()) {
        let name = std::path::Path::new(&req.remote_path)
            .file_name()
            .ok_or_else(|| Error::Invalid("remote_path must name a file".into()))?;
        local.push(name);
    }
    let total = if upload {
        let metadata = tokio::fs::metadata(&local)
            .await
            .map_err(|e| Error::Invalid(format!("local file: {e}")))?;
        if !metadata.is_file() {
            return Err(Error::Invalid("upload source must be a file".into()).into());
        }
        if !overwrite && sftp.exists(&req.remote_path).await.map_err(ApiErr)? {
            return Err(Error::Conflict(
                "upload destination already exists; confirm overwrite to replace it".into(),
            )
            .into());
        }
        Some(metadata.len())
    } else {
        if tokio::fs::symlink_metadata(&local).await.is_ok() {
            return Err(Error::Conflict(
                "download destination already exists; choose a new filename".into(),
            )
            .into());
        }
        None
    };
    let transfer_id = otto_core::new_id();
    let stage_local = local.with_file_name(format!(".otto-transfer-{transfer_id}.part"));
    let stage_remote = staging_path(&req.remote_path, &transfer_id);
    let snapshot = SftpTransfer {
        id: transfer_id,
        direction: req.direction,
        local_path: local.to_string_lossy().into_owned(),
        remote_path: req.remote_path,
        status: "running".into(),
        bytes: 0,
        total_bytes: total,
        elapsed_secs: 0,
        resumable: false,
        verified: false,
        phase: None,
        error: None,
    };
    let mut cancellation =
        ctx.connections()
            .transfers
            .insert(user.id.clone(), id.clone(), snapshot.clone())?;
    let initial = snapshot.clone();
    tokio::spawn(async move {
        let mut snapshot = snapshot;
        let started = Instant::now();
        let stage_local_str = stage_local.to_string_lossy().into_owned();
        let work = async {
            if !upload {
                if let Some(parent) = local.parent().filter(|p| !p.as_os_str().is_empty()) {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| Error::Invalid(format!("local directory: {e}")))?;
                }
            }
            let transfer = async {
                if upload {
                    sftp.upload(&snapshot.local_path, &stage_remote).await
                } else {
                    sftp.download(&snapshot.remote_path, &stage_local_str).await
                }
            };
            tokio::pin!(transfer);
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            let mut progress_probe = ProgressProbeSchedule::new(Instant::now());
            loop {
                tokio::select! {
                    biased;
                    result = &mut transfer => { result?; break; }
                    _ = interval.tick() => {
                        authorize_transfer(&ctx, &user.id, &id, &connection.params, operation).await?;
                        snapshot.elapsed_secs = started.elapsed().as_secs();
                        if upload {
                            if progress_probe.ready(Instant::now()) {
                                let size = sftp.file_size(&stage_remote).await;
                                progress_probe.record(Instant::now(), size.is_ok());
                                if let Ok(size) = size { snapshot.bytes = size; }
                            }
                        } else {
                            snapshot.bytes = tokio::fs::metadata(&stage_local).await.map(|m| m.len()).unwrap_or(snapshot.bytes);
                        }
                        ctx.connections().transfers.update(&snapshot);
                    }
                }
            }
            Ok::<(), Error>(())
        };
        let mut result = tokio::select! {
            biased;
            _ = cancellation.changed() => Err(Error::Conflict("transfer cancelled".into())),
            result = tokio::time::timeout(Duration::from_secs(timeout), work) => result.unwrap_or_else(|_| Err(Error::Upstream("transfer timed out".into()))),
        };
        let mut outcome_unknown = false;
        if result.is_ok() {
            // Publication is a commit point. Revalidate immediately beforehand,
            // then await it without cancellation: a stopped await cannot undo a
            // remote rename or an in-flight local filesystem operation.
            result = async {
                authorize_transfer(&ctx, &user.id, &id, &connection.params, operation).await?;
                if *cancellation.borrow() { return Err(Error::Conflict("transfer cancelled".into())) }
                snapshot.status = "finalizing".into();
                ctx.connections().transfers.update(&snapshot);
                if upload {
                    if !overwrite && sftp.exists(&snapshot.remote_path).await? {
                        return Err(Error::Conflict(
                            "upload destination already exists; confirm overwrite to replace it"
                                .into(),
                        ));
                    }
                    let published = if overwrite {
                        sftp.rename(&stage_remote, &snapshot.remote_path).await
                    } else {
                        sftp.publish_no_replace(&stage_remote, &snapshot.remote_path).await
                    };
                    if let Err(error) = published {
                        outcome_unknown = true;
                        return Err(Error::Upstream(format!("could not confirm remote publication; inspect the destination before retrying: {error}")));
                    }
                    snapshot.bytes = snapshot.total_bytes.unwrap_or(snapshot.bytes);
                } else {
                    snapshot.bytes = tokio::fs::metadata(&stage_local).await.map(|m| m.len()).unwrap_or(snapshot.bytes);
                    snapshot.total_bytes = Some(snapshot.bytes);
                    tokio::fs::hard_link(&stage_local, &local).await.map_err(|e| Error::Conflict(format!("cannot finalize download: {e}")))?;
                }
                Ok(())
            }.await;
        }
        snapshot.elapsed_secs = started.elapsed().as_secs();
        snapshot.status = match &result {
            Ok(()) => "completed",
            Err(_) if outcome_unknown => "outcome_unknown",
            Err(_) if *cancellation.borrow() => "cancelled",
            Err(_) if started.elapsed() >= Duration::from_secs(timeout) => "timed_out",
            Err(_) => "failed",
        }
        .into();
        snapshot.error = result.err().map(|e| e.to_string());
        ctx.connections().transfers.update(&snapshot);
        if upload && (!overwrite || snapshot.status != "completed") {
            let _ = tokio::time::timeout(Duration::from_secs(5), sftp.remove(&stage_remote)).await;
        }
        if !upload {
            let _ = tokio::fs::remove_file(stage_local).await;
        }
    });
    Ok((StatusCode::ACCEPTED, Json(initial)))
}

pub(crate) fn staging_path(remote_path: &str, id: &str) -> String {
    let parent = remote_path.rsplit_once('/').map_or(".", |(p, _)| p);
    format!("{parent}/.otto-transfer-{id}.part")
}

/// Metadata probes may back off; authorization continues on its independent1s tick.
struct ProgressProbeSchedule {
    next: Instant,
    failures: u32,
}
impl ProgressProbeSchedule {
    fn new(now: Instant) -> Self {
        Self {
            next: now,
            failures: 0,
        }
    }
    fn ready(&self, now: Instant) -> bool {
        now >= self.next
    }
    fn record(&mut self, now: Instant, success: bool) {
        self.failures = if success {
            0
        } else {
            (self.failures + 1).min(3)
        };
        self.next = now + Duration::from_secs(1 << self.failures);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / secret store is fine
mod tests {
    use super::*;
    #[test]
    fn progress_probe_backoff_is_bounded_and_success_resets_cadence() {
        let start = Instant::now();
        let mut schedule = ProgressProbeSchedule::new(start);
        assert!(schedule.ready(start));
        let mut now = start;
        for seconds in [2, 4, 8, 8] {
            schedule.record(now, false);
            assert!(!schedule.ready(now + Duration::from_secs(seconds - 1)));
            now += Duration::from_secs(seconds);
            assert!(schedule.ready(now));
        }
        schedule.record(now, true);
        assert!(!schedule.ready(now));
        assert!(schedule.ready(now + Duration::from_secs(1)));
    }
    #[test]
    fn cancellation_is_actor_and_connection_scoped() {
        let jobs = Transfers::default();
        let snapshot = SftpTransfer {
            id: "job".into(),
            direction: "download".into(),
            local_path: "local".into(),
            remote_path: "remote".into(),
            status: "running".into(),
            bytes: 0,
            total_bytes: None,
            elapsed_secs: 0,
            resumable: false,
            verified: false,
            phase: None,
            error: None,
        };
        let rx = jobs
            .insert("alice".into(), "conn".into(), snapshot)
            .unwrap();
        assert!(jobs.cancel("bob", "conn", "job").is_err());
        assert!(jobs.cancel("alice", "other", "job").is_err());
        assert!(!*rx.borrow());
        assert!(jobs.list("bob", "conn").is_empty());
        jobs.cancel("alice", "conn", "job").unwrap();
        assert!(*rx.borrow());
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs is fine
mod transport_tests {
    mod verified_fixture {
        include!("transfers/fixture_tests.rs");
    }
    use super::*;
    use crate::http::open_sftp;
    use crate::service::{ConnectionsService, Spawner};
    use otto_core::{
        auth::{BoxFuture, RoleChecker},
        domain::{Connection, Session, User},
        Result,
    };
    use otto_state::{ConnectionSectionsRepo, ConnectionsRepo, DbPool};
    use std::path::PathBuf;
    struct Secrets;
    impl otto_core::secrets::SecretStore for Secrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }
    struct Roles;
    impl RoleChecker for Roles {
        fn check<'a>(
            &'a self,
            _: &'a User,
            _: &'a Id,
            _: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }
    struct Spawn;
    impl Spawner for Spawn {
        fn spawn_connection<'a>(
            &'a self,
            _: &'a Id,
            _: &'a Id,
            _: &'a Connection,
            _: otto_pty::CommandSpec,
            _: Option<String>,
            _: Option<String>,
        ) -> BoxFuture<'a, Result<Session>> {
            Box::pin(async { Err(Error::Invalid("unused".into())) })
        }
    }
    #[derive(Clone)]
    struct Ctx {
        svc: Arc<ConnectionsService>,
        pool: DbPool,
        roles: Arc<dyn RoleChecker>,
        spawner: Arc<dyn Spawner>,
    }
    impl ConnectionsCtx for Ctx {
        fn connections(&self) -> &Arc<ConnectionsService> {
            &self.svc
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn spawner(&self) -> &Arc<dyn Spawner> {
            &self.spawner
        }
        fn pool(&self) -> DbPool {
            self.pool.clone()
        }
    }
    struct Fixture {
        root: PathBuf,
        ctx: Ctx,
        user: User,
        connection: Connection,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    impl Fixture {
        async fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;
            let root =
                std::env::temp_dir().join(format!("otto-sftp-fixture-{}", otto_core::new_id()));
            std::fs::create_dir(&root).unwrap();
            let program = root.join("sftp-fixture");
            // Only the batch-language adapter is faked. Production subprocess,
            // transfer task, registry, progress and authorization paths are real.
            std::fs::write(&program, r#"#!/usr/bin/env python3
import sys, shlex, pathlib, time, os
for line in sys.stdin:
    args = shlex.split(line)
    if not args: continue
    cmd = args[0].lstrip('@')
    if cmd in ('get', 'put'):
        src, dst = map(pathlib.Path, args[-2:])
        with src.open('rb') as source, dst.open('xb') as dest:
            while True:
                block = source.read(4096)
                if not block: break
                dest.write(block); dest.flush(); time.sleep(0.12)
    elif cmd == 'cd': os.chdir(args[-1])
    elif cmd == 'ls':
        target=pathlib.Path(args[-1]) if len(args) > 2 else pathlib.Path('.')
        with pathlib.Path(__file__).with_name('ls-probes').open('a') as log: log.write(str(target)+'\n')
        if not target.exists():
            sys.stderr.write(f'Can\'t ls: "{target}" not found\n')
            sys.exit(1)
        entries=list(target.iterdir()) if target.is_dir() else [target]
        for entry in entries:
            print('-rw-r--r-- 1 1000 1000 %d Sep 13 12:00 %s' % (entry.stat().st_size, str(entry)), flush=True)
    elif cmd in ('rename', 'ln'):
        src, dst = map(pathlib.Path, args[-2:])
        if cmd == 'ln':
            if dst.name == "racepublish":
                dst.write_bytes(b"concurrent writer")
            os.link(src, dst)
        else:
            src.replace(dst)
        if dst.name == "slowpublish": time.sleep(1)
    elif cmd == 'rm': pathlib.Path(args[-1]).unlink(missing_ok=True)
    elif cmd == 'pwd': print('Remote working directory: /fixture')
"#).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
            let pool = otto_state::DbPool::from(
                sqlx::sqlite::SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect_with(
                        sqlx::sqlite::SqliteConnectOptions::new()
                            .filename(root.join("fixture.db"))
                            .create_if_missing(true)
                            .foreign_keys(true),
                    )
                    .await
                    .unwrap(),
            );
            otto_state::migrator().run(&pool).await.unwrap();
            let id = otto_core::new_id();
            sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',1,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
                .bind(&id).bind(&id).execute(&pool).await.unwrap();
            let user = otto_state::UsersRepo::new(pool.clone())
                .get(&id)
                .await
                .unwrap();
            let mut svc = ConnectionsService::new(
                ConnectionsRepo::new(pool.clone()),
                ConnectionSectionsRepo::new(pool.clone()),
                Arc::new(Secrets),
            );
            svc.sftp_pool = Arc::new(crate::sftp_pool::SftpPool::with_program(program));
            let connection = svc
                .create(
                    None,
                    &id,
                    otto_core::api::UpsertConnectionReq {
                        name: "Fixture".into(),
                        kind: otto_core::domain::ConnectionKind::Ssh,
                        params: serde_json::json!({"host":"isolated-fixture"}),
                        secret: None,
                        first_command: None,
                        section_id: None,
                        environment: None,
                        read_only: None,
                    },
                )
                .await
                .unwrap();
            Self {
                root,
                ctx: Ctx {
                    svc: Arc::new(svc),
                    pool,
                    roles: Arc::new(Roles),
                    spawner: Arc::new(Spawn),
                },
                user,
                connection,
            }
        }
        async fn start(
            &self,
            direction: &str,
            source: &str,
            destination: &str,
            timeout: u64,
        ) -> SftpTransfer {
            let (status, Json(job)) = start(
                State(Arc::new(self.ctx.clone()) as Arc<dyn ConnectionsCtx>),
                Extension(AuthUser(self.user.clone())),
                Path(self.connection.id.clone()),
                Json(SftpTransferReq {
                    direction: direction.into(),
                    local_path: self
                        .root
                        .join(if direction == "upload" {
                            source
                        } else {
                            destination
                        })
                        .to_string_lossy()
                        .into_owned(),
                    remote_path: self
                        .root
                        .join(if direction == "upload" {
                            destination
                        } else {
                            source
                        })
                        .to_string_lossy()
                        .into_owned(),
                    timeout_secs: Some(timeout),
                }),
            )
            .await
            .map_err(|e| e.0)
            .unwrap();
            assert_eq!(status, StatusCode::ACCEPTED);
            job
        }
        async fn wait(&self, id: &str, predicate: impl Fn(&SftpTransfer) -> bool) -> SftpTransfer {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let Json(jobs) = list(
                        State(Arc::new(self.ctx.clone()) as Arc<dyn ConnectionsCtx>),
                        Extension(AuthUser(self.user.clone())),
                        Path(self.connection.id.clone()),
                    )
                    .await
                    .map_err(|e| e.0)
                    .unwrap();
                    if let Some(job) = jobs.into_iter().find(|j| j.id == id && predicate(j)) {
                        return job;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap()
        }
    }
    #[tokio::test]
    async fn read_only_sftp_routes_allow_listing_but_refuse_overwrite_for_people_and_agents() {
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use otto_core::auth::{with_request_credential, RequestCredential};
        use serde_json::json;
        use tower::ServiceExt;

        let f = Fixture::new().await;
        sqlx::query("UPDATE connections SET read_only = 1 WHERE id = ?")
            .bind(&f.connection.id)
            .execute(&f.ctx.pool)
            .await
            .unwrap();
        let local = f.root.join("source");
        let remote = f.root.join("original");
        std::fs::write(&local, b"replacement").unwrap();
        std::fs::write(&remote, b"keep").unwrap();
        let app = crate::http::api_router(Arc::new(f.ctx.clone()))
            .layer(Extension(AuthUser(f.user.clone())));
        let base = format!("/connections/{}/sftp", f.connection.id);
        for agent in [false, true] {
            with_request_credential(
                RequestCredential {
                    agent,
                    root_withheld: agent,
                },
                async {
                    let list = Request::get(format!("{base}/list?path={}", f.root.display()))
                        .body(Body::empty())
                        .unwrap();
                    let res = app.clone().oneshot(list).await.unwrap();
                    assert_eq!(res.status(), StatusCode::OK);
                    let bytes = res.into_body().collect().await.unwrap().to_bytes();
                    let data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert!(data["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["name"] == "original"));
                    for (route, body) in [
                        (
                            "upload?overwrite=true",
                            json!({"local_path":local,"remote_path":remote}),
                        ),
                        (
                            "transfers?overwrite=true",
                            json!({"direction":"upload","local_path":local,"remote_path":remote}),
                        ),
                        ("mkdir", json!({"path":f.root.join("new")})),
                        ("remove", json!({"path":remote})),
                        ("rename", json!({"from":remote,"to":f.root.join("moved")})),
                    ] {
                        let req = Request::post(format!("{base}/{route}"))
                            .header("content-type", "application/json")
                            .body(Body::from(body.to_string()))
                            .unwrap();
                        let res = app.clone().oneshot(req).await.unwrap();
                        let status = res.status();
                        let bytes = res.into_body().collect().await.unwrap().to_bytes();
                        let reason = String::from_utf8_lossy(&bytes);
                        assert_eq!(status, StatusCode::FORBIDDEN, "{route}: {reason}");
                        assert!(reason.contains("read-only"), "{route}: {reason}");
                    }
                    assert_eq!(std::fs::read(&remote).unwrap(), b"keep");
                },
            )
            .await;
        }
    }

    #[tokio::test]
    async fn read_only_sftp_guard() {
        let f = Fixture::new().await;
        sqlx::query("UPDATE connections SET read_only = 1 WHERE id = ?")
            .bind(&f.connection.id)
            .execute(&f.ctx.pool)
            .await
            .unwrap();
        let read = open_sftp(
            &f.ctx,
            &f.user,
            &f.connection.id,
            WorkspaceRole::Viewer,
            "sftp_read",
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        assert_eq!(read.pwd().await.unwrap(), "/fixture");
        assert!(matches!(
            open_sftp(
                &f.ctx,
                &f.user,
                &f.connection.id,
                WorkspaceRole::Editor,
                "sftp_write"
            )
            .await,
            Err(ApiErr(Error::Forbidden(_)))
        ));
        assert!(matches!(
            authorize_transfer(
                &f.ctx,
                &f.user.id,
                &f.connection.id,
                &f.connection.params,
                "sftp_write"
            )
            .await,
            Err(Error::Forbidden(_))
        ));
    }
    /// Manual local timing only: this fixture has no SSH handshake or network.
    /// It quantifies allocation/authorization overhead and repeated batch-client
    /// invocation, not an expected speedup on user hosts. The nightly bench
    /// workflow (`.github/workflows/nightly-bench.yml`) sets
    /// `OTTO_BENCH_P95_MS` to turn a regression into a failure: every mode's
    /// browse p95 must stay under that many milliseconds. Unset (manual
    /// runs), it only prints.
    /// S6-302: the local side of an SFTP transfer / download / upload is a
    /// path on the daemon host — a non-root Editor of a LEGACY connection is
    /// refused before anything touches it; root keeps it.
    #[tokio::test]
    async fn non_root_cannot_name_daemon_host_paths_on_legacy_connections() {
        let fixture = Fixture::new().await;
        // New connections are created Enforced (migration 0119's insert
        // trigger); a row that predates it has no policy row — Legacy.
        sqlx::query("DELETE FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?")
            .bind(&fixture.connection.id)
            .execute(&fixture.ctx.pool)
            .await
            .unwrap();
        assert!(!fixture
            .ctx
            .connections()
            .is_enforced(&fixture.connection.id)
            .await
            .unwrap());
        let editor_id = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Editor',0,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&editor_id).bind(&editor_id).execute(&fixture.ctx.pool).await.unwrap();
        let editor = otto_state::UsersRepo::new(fixture.ctx.pool.clone())
            .get(&editor_id)
            .await
            .unwrap();
        let planted = fixture.root.join("planted.zshenv");
        let err = start(
            State(Arc::new(fixture.ctx.clone()) as Arc<dyn ConnectionsCtx>),
            Extension(AuthUser(editor.clone())),
            Path(fixture.connection.id.clone()),
            Json(SftpTransferReq {
                direction: "download".into(),
                local_path: planted.to_string_lossy().into_owned(),
                remote_path: "/etc/motd".into(),
                timeout_secs: Some(5),
            }),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.0)
        .unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "{err:?}");
        assert!(!planted.exists());
        assert!(matches!(
            authorize_transfer(
                &fixture.ctx,
                &editor_id,
                &fixture.connection.id,
                &fixture.connection.params,
                "sftp_read"
            )
            .await,
            Err(Error::Forbidden(_))
        ));
        // The direct download/upload routes share the helper.
        let err = crate::http::require_root_for_host_path(&fixture.ctx, &editor)
            .await
            .unwrap_err();
        assert!(matches!(err.0, Error::Forbidden(_)), "{:?}", err.0);
        crate::http::require_root_for_host_path(&fixture.ctx, &fixture.user)
            .await
            .map_err(|e| e.0)
            .expect("root keeps daemon-host transfers");
    }

    #[tokio::test]
    #[ignore = "manual synthetic SFTP latency measurement; timing is not a CI assertion"]
    async fn synthetic_sftp_browse_latency() {
        let fixture = Fixture::new().await;
        const SAMPLES: usize = 20;
        // The fixture's `ls` prints full paths (real `ls -la` prints bare names).
        let is_fixture_entry = |entry: &otto_ssh::SftpEntry| {
            std::path::Path::new(&entry.name).file_name() == Some("sftp-fixture".as_ref())
        };
        for cold in [true, false] {
            let mut acquisition_us = Vec::new();
            let mut browse_us = Vec::new();
            let mut previous = None;
            // Warm-up the process adapter and filesystem caches, excluding it.
            let session = open_sftp(
                &fixture.ctx,
                &fixture.user,
                &fixture.connection.id,
                WorkspaceRole::Viewer,
                "sftp_read",
            )
            .await
            .map_err(|e| e.0)
            .unwrap();
            assert!(session
                .list(fixture.root.to_str().unwrap())
                .await
                .unwrap()
                .iter()
                .any(is_fixture_entry));
            drop(session);
            for _ in 0..SAMPLES {
                if cold {
                    fixture.ctx.svc.sftp_pool.clear_for_benchmark().await;
                }
                let start = Instant::now();
                let session = open_sftp(
                    &fixture.ctx,
                    &fixture.user,
                    &fixture.connection.id,
                    WorkspaceRole::Viewer,
                    "sftp_read",
                )
                .await
                .map_err(|e| e.0)
                .unwrap();
                acquisition_us.push(start.elapsed().as_micros());
                if !cold {
                    if let Some(previous) = &previous {
                        assert!(Arc::ptr_eq(previous, &session));
                    }
                    previous = Some(session.clone());
                }
                assert!(session
                    .list(fixture.root.to_str().unwrap())
                    .await
                    .unwrap()
                    .iter()
                    .any(is_fixture_entry));
                browse_us.push(start.elapsed().as_micros());
            }
            acquisition_us.sort_unstable();
            browse_us.sort_unstable();
            println!("SFTP_SYNTHETIC mode={} samples={} acquire_us_median={} acquire_us_p95={} browse_us_median={} browse_us_p95={}",
                if cold { "new_transport" } else { "cached_transport" }, SAMPLES,
                acquisition_us[SAMPLES / 2], acquisition_us[(SAMPLES * 95 / 100) - 1],
                browse_us[SAMPLES / 2], browse_us[(SAMPLES * 95 / 100) - 1]);
            if let Some(ceiling_ms) = std::env::var("OTTO_BENCH_P95_MS")
                .ok()
                .and_then(|v| v.trim().parse::<u128>().ok())
            {
                let p95_us = browse_us[(SAMPLES * 95 / 100) - 1];
                assert!(
                    p95_us <= ceiling_ms * 1000,
                    "SFTP browse p95 {p95_us}us exceeds OTTO_BENCH_P95_MS={ceiling_ms} (cold={cold})"
                );
            }
        }
    }

    #[tokio::test]
    async fn upload_progress_probes_staging_file_not_parent_directory() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("source"), vec![42; 128 * 1024]).unwrap();
        let job = fixture.start("upload", "source", "uploaded", 15).await;
        fixture
            .wait(&job.id, |j| j.status == "running" && j.bytes > 0)
            .await;
        let probes = std::fs::read_to_string(fixture.root.join("ls-probes")).unwrap();
        let probe_names: Vec<_> = probes
            .lines()
            .map(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            probes
                .lines()
                .all(|p| std::path::Path::new(p) != fixture.root),
            "parent directory was enumerated: {probes}"
        );
        let staging_probes: Vec<_> = probe_names
            .iter()
            .filter(|name| name.starts_with(".otto-transfer-"))
            .collect();
        assert!(
            !staging_probes.is_empty(),
            "expected staging file probes: {probes}"
        );
        assert!(
            probe_names
                .iter()
                .all(|name| name == "uploaded" || name.starts_with(".otto-transfer-")),
            "unexpected ls probe: {probes}"
        );
        fixture.wait(&job.id, |j| j.status == "completed").await;
    }

    #[tokio::test]
    async fn upload_refuses_existing_destination_unless_overwrite_is_true() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("source"), b"new-content").unwrap();
        std::fs::write(fixture.root.join("existing"), b"old-content").unwrap();
        let req = SftpTransferReq {
            direction: "upload".into(),
            local_path: fixture.root.join("source").to_string_lossy().into_owned(),
            remote_path: fixture.root.join("existing").to_string_lossy().into_owned(),
            timeout_secs: Some(15),
        };
        let err = start_with_overwrite(
            Arc::new(fixture.ctx.clone()),
            fixture.user.clone(),
            fixture.connection.id.clone(),
            req.clone(),
            false,
        )
        .await
        .unwrap_err()
        .0;
        assert!(matches!(err, Error::Conflict(_)), "{err:?}");
        assert_eq!(
            std::fs::read(fixture.root.join("existing")).unwrap(),
            b"old-content"
        );

        let (status, Json(job)) = start_with_overwrite(
            Arc::new(fixture.ctx.clone()),
            fixture.user.clone(),
            fixture.connection.id.clone(),
            req,
            true,
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        assert_eq!(status, StatusCode::ACCEPTED);
        let done = fixture
            .wait(&job.id, |j| {
                !matches!(j.status.as_str(), "running" | "finalizing")
            })
            .await;
        assert_eq!(done.status, "completed", "{:?}", done.error);
        assert_eq!(
            std::fs::read(fixture.root.join("existing")).unwrap(),
            b"new-content"
        );
    }
    #[tokio::test]
    async fn download_and_upload_report_actual_progress_then_publish_exact_content() {
        let fixture = Fixture::new().await;
        let content = vec![42; 128 * 1024];
        std::fs::write(fixture.root.join("source"), &content).unwrap();
        for (direction, destination) in [("download", "downloaded"), ("upload", "uploaded")] {
            let job = fixture.start(direction, "source", destination, 15).await;
            let progress = fixture
                .wait(&job.id, |j| j.bytes > 0 && j.status == "running")
                .await;
            assert!(progress.bytes < content.len() as u64);
            assert!(
                !fixture.root.join(destination).exists(),
                "partial file must not publish early"
            );
            let done = fixture
                .wait(&job.id, |j| {
                    !matches!(j.status.as_str(), "running" | "finalizing")
                })
                .await;
            assert_eq!(done.status, "completed", "{:?}", done.error);
            assert_eq!(done.bytes, content.len() as u64);
            assert_eq!(
                std::fs::read(fixture.root.join(destination)).unwrap(),
                content
            );
        }
    }
    #[tokio::test]
    async fn no_overwrite_preserves_a_destination_created_at_publication() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("source"), b"requested upload").unwrap();
        let job = fixture.start("upload", "source", "racepublish", 15).await;
        let terminal = fixture
            .wait(&job.id, |j| {
                !matches!(j.status.as_str(), "running" | "finalizing")
            })
            .await;
        assert_ne!(terminal.status, "completed");
        assert_eq!(
            std::fs::read(fixture.root.join("racepublish")).unwrap(),
            b"concurrent writer"
        );
    }

    #[tokio::test]
    async fn cancellation_during_publication_does_not_misreport_a_completed_remote_file() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("small"), b"published exactly once").unwrap();
        let job = fixture.start("upload", "small", "slowpublish", 15).await;
        fixture.wait(&job.id, |j| j.status == "finalizing").await;
        cancel(
            State(Arc::new(fixture.ctx.clone()) as Arc<dyn ConnectionsCtx>),
            Extension(AuthUser(fixture.user.clone())),
            Path((fixture.connection.id.clone(), job.id.clone())),
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        let completed = fixture.wait(&job.id, |j| j.status == "completed").await;
        assert!(completed.error.is_none());
        assert_eq!(
            std::fs::read(fixture.root.join("slowpublish")).unwrap(),
            b"published exactly once"
        );
    }

    #[tokio::test]
    async fn cancellation_and_timeout_kill_transfer_and_clean_only_owned_partial_files() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("large"), vec![1; 1024 * 1024]).unwrap();
        let cancelled = fixture.start("download", "large", "cancelled", 15).await;
        fixture.wait(&cancelled.id, |j| j.bytes > 0).await;
        cancel(
            State(Arc::new(fixture.ctx.clone()) as Arc<dyn ConnectionsCtx>),
            Extension(AuthUser(fixture.user.clone())),
            Path((fixture.connection.id.clone(), cancelled.id.clone())),
        )
        .await
        .map_err(|e| e.0)
        .unwrap();
        assert_eq!(
            fixture
                .wait(&cancelled.id, |j| !matches!(
                    j.status.as_str(),
                    "running" | "finalizing"
                ))
                .await
                .status,
            "cancelled"
        );
        let timed = fixture.start("upload", "large", "timed", 1).await;
        assert_eq!(
            fixture
                .wait(&timed.id, |j| !matches!(
                    j.status.as_str(),
                    "running" | "finalizing"
                ))
                .await
                .status,
            "timed_out"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!fixture.root.join("cancelled").exists());
        assert!(!fixture.root.join("timed").exists());
        assert!(fixture.root.join("large").exists());
        assert!(!std::fs::read_dir(&fixture.root).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part")));
    }
    #[tokio::test]
    async fn revocation_stops_an_existing_authorized_transfer_and_cached_session_cannot_bypass_it()
    {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("large"), vec![1; 1024 * 1024]).unwrap();
        let job = fixture.start("download", "large", "revoked", 15).await;
        fixture.wait(&job.id, |j| j.bytes > 0).await;
        sqlx::query("UPDATE users SET disabled = 1 WHERE id = ?")
            .bind(&fixture.user.id)
            .execute(&fixture.ctx.pool)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = fixture
                    .ctx
                    .svc
                    .transfers
                    .list(&fixture.user.id, &fixture.connection.id)
                    .into_iter()
                    .find(|j| j.id == job.id)
                    .unwrap();
                if state.status != "running" {
                    assert_eq!(state.status, "failed");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert!(open_sftp(
            &fixture.ctx,
            &fixture.user,
            &fixture.connection.id,
            WorkspaceRole::Editor,
            "sftp_read"
        )
        .await
        .is_err());
        assert!(!fixture.root.join("revoked").exists());
        sqlx::query("UPDATE resource_access_policies SET mode = 'legacy' WHERE resource_id = ?")
            .bind(&fixture.connection.id)
            .execute(&fixture.ctx.pool)
            .await
            .unwrap();
        assert!(
            authorize_transfer(
                &fixture.ctx,
                &fixture.user.id,
                &fixture.connection.id,
                &fixture.connection.params,
                "sftp_read"
            )
            .await
            .is_err(),
            "legacy mode must still reject a disabled initiating actor"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn download_rejects_dangling_symlink_destination_upfront() {
        let fixture = Fixture::new().await;
        std::fs::write(fixture.root.join("src.txt"), b"hello").unwrap();
        let dangling = fixture.root.join("dangling-dest");
        std::os::unix::fs::symlink(fixture.root.join("does-not-exist"), &dangling).unwrap();
        let res = start(
            State(Arc::new(fixture.ctx.clone()) as Arc<dyn ConnectionsCtx>),
            Extension(AuthUser(fixture.user.clone())),
            Path(fixture.connection.id.clone()),
            Json(SftpTransferReq {
                direction: "download".into(),
                local_path: dangling.to_string_lossy().into_owned(),
                remote_path: fixture.root.join("src.txt").to_string_lossy().into_owned(),
                timeout_secs: Some(30),
            }),
        )
        .await;
        let Err(ApiErr(Error::Conflict(msg))) = res else {
            panic!("expected Conflict for dangling symlink destination");
        };
        assert!(msg.contains("already exists"), "{msg}");
    }
}
