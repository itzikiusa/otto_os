//! Opt-in verified transfers. The checkpoint lives with the bounded actor-owned
//! job, never in the browser. A client cannot pick a staging path or offset.
use super::{
    authorize_transfer, expand_home, open_sftp_with_connection, ApiErr, ConnectionsCtx,
    SftpTransfer, SftpTransferReq,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Extension, Json,
};
use otto_core::{
    auth::AuthUser,
    domain::{Connection, Environment, User, WorkspaceRole},
    Error, Id, Result,
};
use otto_ssh::{
    sftp::wire::{Attributes, Channel, CHUNK},
    SftpSession,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path as FilePath, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::watch,
};

mod review;
pub(crate) use review::preview;
use review::Row;

#[derive(Deserialize)]
pub(crate) struct Request {
    #[serde(flatten)]
    pub transfer: SftpTransferReq,
    pub verify: Option<Options>,
    pub resume_id: Option<Id>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Target {
    id: Id,
    params: serde_json::Value,
    environment: Environment,
}
impl Target {
    fn check(&self, conn: &Connection) -> Result<()> {
        if conn.id != self.id || conn.params != self.params || conn.environment != self.environment
        {
            return Err(Error::Conflict(
                "SSH destination changed. Reopen Files to review it.".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(crate) struct Options {
    target: Target,
    #[serde(default)]
    preserve_time: bool,
    kib_per_second: Option<u32>,
    reviewed: Option<Row>,
}

fn local_error(e: io::Error) -> Error {
    Error::Invalid(format!("Local file: {e}"))
}
fn changed() -> Error {
    Error::Conflict("Source or destination changed. Compare the files again.".into())
}
async fn local_info(path: &FilePath) -> Result<Attributes> {
    let meta = fs::symlink_metadata(path).await.map_err(local_error)?;
    if !meta.is_file() {
        return Err(Error::Invalid(
            "Select a regular local file, without following links.".into(),
        ));
    }
    Ok(Attributes {
        size: meta.len(),
        mode: meta.mode(),
        uid: meta.uid(),
        gid: meta.gid(),
        modified: meta
            .mtime()
            .try_into()
            .map_err(|_| Error::Invalid("Timestamp is outside the SFTP range".into()))?,
    })
}
async fn digest(path: &FilePath, size: u64) -> Result<String> {
    let mut file = fs::File::open(path).await.map_err(local_error)?.take(size);
    let mut sha = Sha256::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        let count = file.read(&mut chunk).await.map_err(local_error)?;
        if count == 0 {
            break;
        }
        sha.update(&chunk[..count]);
    }
    if file.limit() != 0 {
        return Err(changed());
    }
    Ok(hex::encode(sha.finalize()))
}

#[derive(Default)]
struct Limit {
    rate: Option<u32>,
    next: Option<tokio::time::Instant>,
}
impl Limit {
    fn new(rate: Option<u32>) -> Result<Self> {
        if rate.is_some_and(|r| !(1..=1_048_576).contains(&r)) {
            return Err(Error::Invalid("Invalid bandwidth limit".into()));
        }
        Ok(Self { rate, next: None })
    }
    async fn pace(&mut self, count: usize) {
        if let Some(rate) = self.rate {
            let now = tokio::time::Instant::now();
            let next = self.next.unwrap_or(now).max(now)
                + Duration::from_secs_f64(count as f64 / (rate as f64 * 1024.));
            self.next = Some(next);
            tokio::time::sleep_until(next).await;
        }
    }
}

async fn remote_digest(
    channel: &mut Channel,
    path: &str,
    size: u64,
    limit: &mut Limit,
) -> Result<String> {
    let handle = channel.open(path, false, false).await?;
    let mut sha = Sha256::new();
    let mut offset = 0;
    while offset < size {
        let chunk = channel
            .read(&handle, offset, (size - offset) as usize)
            .await?;
        limit.pace(chunk.len()).await;
        sha.update(&chunk);
        offset += chunk.len() as u64;
    }
    channel.close(handle).await?;
    Ok(hex::encode(sha.finalize()))
}

pub(super) struct Checkpoint {
    options: Options,
    source: Attributes,
    hash: Option<String>,
    // A download never exposes a partial in a shared directory.
    _private_dir: Option<tempfile::TempDir>,
    stage: String,
    owned: bool,
}
struct Work {
    ctx: Arc<dyn ConnectionsCtx>,
    actor: Id,
    session: Arc<SftpSession>,
    job: SftpTransfer,
    checkpoint: Checkpoint,
    started: Instant,
    upload: bool,
    timeout: u64,
    cancel: watch::Receiver<bool>,
}
impl Work {
    fn progress(&mut self, phase: &str, bytes: u64) {
        self.job.elapsed_secs = self.started.elapsed().as_secs();
        self.job.phase = Some(phase.into());
        self.job.bytes = bytes;
        self.ctx.connections().transfers.update(&self.job);
    }

    async fn verify_and_copy(&mut self) -> Result<Channel> {
        let mut wire = self.session.channel().await?;
        let mut limit = Limit::new(self.checkpoint.options.kib_per_second)?;
        let local = PathBuf::from(&self.job.local_path);
        let remote = self.job.remote_path.clone();
        let size = self.checkpoint.source.size;
        self.progress("Checking source", 0);
        let source_hash = if self.upload {
            let row = self
                .checkpoint
                .options
                .reviewed
                .as_ref()
                .ok_or_else(changed)?;
            if local_info(&local).await? != row.local || wire.attrs(&remote).await? != row.remote {
                return Err(changed());
            }
            if row.remote.is_some() && !wire.atomic {
                return Err(Error::Conflict(
                    "Atomic replacement unavailable. Choose a new name.".into(),
                ));
            }
            let hash = digest(&local, size).await?;
            if row.local_hash.as_ref().is_some_and(|old| old != &hash) {
                return Err(changed());
            }
            if let (Some(existing), Some(expected)) = (&row.remote, &row.remote_hash) {
                if remote_digest(&mut wire, &remote, existing.size, &mut limit).await? != *expected
                {
                    return Err(changed());
                }
            }
            hash
        } else {
            if wire.attrs(&remote).await?.as_ref() != Some(&self.checkpoint.source) {
                return Err(changed());
            }
            remote_digest(&mut wire, &remote, size, &mut limit).await?
        };
        if self
            .checkpoint
            .hash
            .as_ref()
            .is_some_and(|old| old != &source_hash)
        {
            return Err(changed());
        }
        self.checkpoint.hash = Some(source_hash.clone());
        let stage = self.checkpoint.stage.clone();
        let (local_file, remote_file) = if self.upload {
            (local, stage.clone())
        } else {
            (PathBuf::from(&stage), remote.clone())
        };
        let mut offset = 0;
        if self.checkpoint.owned {
            let partial = if self.upload {
                wire.attrs(&stage).await?.ok_or_else(changed)?
            } else {
                local_info(&local_file).await?
            };
            if !partial.file() || partial.size > size {
                return Err(changed());
            }
            offset = partial.size;
            if digest(&local_file, offset).await?
                != remote_digest(&mut wire, &remote_file, offset, &mut limit).await?
            {
                return Err(Error::Conflict(
                    "Partial file failed its SHA-256 check. Start a new transfer.".into(),
                ));
            }
        }
        self.progress("Copying", offset);
        let mut file = fs::OpenOptions::new()
            .read(self.upload)
            .write(!self.upload)
            .create_new(!self.upload && !self.checkpoint.owned)
            .open(&local_file)
            .await
            .map_err(local_error)?;
        file.seek(io::SeekFrom::Start(offset))
            .await
            .map_err(local_error)?;
        let handle = wire
            .open(
                &remote_file,
                self.upload,
                self.upload && !self.checkpoint.owned,
            )
            .await?;
        self.checkpoint.owned = true;
        let mut buffer = vec![0; CHUNK];
        let mut tick = Instant::now();
        while offset < size {
            let len = CHUNK.min((size - offset) as usize);
            let count = if self.upload {
                file.read_exact(&mut buffer[..len])
                    .await
                    .map_err(local_error)?;
                limit.pace(len).await;
                wire.write(&handle, offset, &buffer[..len]).await?;
                len
            } else {
                let bytes = wire.read(&handle, offset, len).await?;
                file.write_all(&bytes).await.map_err(local_error)?;
                limit.pace(bytes.len()).await;
                bytes.len()
            };
            offset += count as u64;
            self.job.bytes = offset;
            if tick.elapsed() >= Duration::from_millis(250) {
                self.progress("Copying", offset);
                tick = Instant::now();
            }
        }
        if !self.upload {
            file.flush().await.map_err(local_error)?;
        }
        wire.close(handle).await?;
        self.progress("Verifying SHA-256", size);
        let remote_info = wire.attrs(&remote_file).await?.ok_or_else(changed)?;
        let info = local_info(&local_file).await?;
        if !remote_info.file()
            || info.size != size
            || remote_info.size != size
            || digest(&local_file, size).await? != source_hash
            || (self.upload
                && remote_digest(&mut wire, &remote_file, size, &mut limit).await? != source_hash)
            || (self.upload && info != self.checkpoint.source)
            || (!self.upload && remote_info != self.checkpoint.source)
        {
            return Err(Error::Conflict(
                "SHA-256 verification failed. Destination left unchanged.".into(),
            ));
        }
        if self.upload {
            // The reviewed permission bits exclude special bits. Ownership is
            // that of the SSH account, never copied from local numeric IDs.
            let handle = wire.open(&stage, true, false).await?;
            let modified = self
                .checkpoint
                .options
                .preserve_time
                .then_some(info.modified);
            wire.set_metadata(&handle, info.mode, modified).await?;
            wire.close(handle).await?;
            let staged = wire.attrs(&stage).await?.ok_or_else(changed)?;
            if staged.mode & 0o777 != info.mode & 0o777
                || modified.is_some_and(|t| t != staged.modified)
                || self
                    .checkpoint
                    .options
                    .reviewed
                    .as_ref()
                    .and_then(|r| r.remote.as_ref())
                    != wire.attrs(&remote).await?.as_ref()
            {
                return Err(changed());
            }
        }
        Ok(wire)
    }

    async fn run(mut self) {
        let target = self.checkpoint.options.target.clone();
        let ctx = self.ctx.clone();
        let actor = self.actor.clone();
        let upload = self.upload;
        let op = if upload { "sftp_write" } else { "sftp_read" };
        let authorize = || async {
            authorize_transfer(&ctx, &actor, &target.id, &target.params, op).await?;
            if upload {
                ctx.connections()
                    .authorize(&target.id, &actor, "sftp_read")
                    .await?;
            }
            target.check(&ctx.connections().get(&target.id).await?)
        };
        let mut cancel = self.cancel.clone();
        let timeout = Duration::from_secs(self.timeout);
        let copy = async {
            let task = self.verify_and_copy();
            tokio::pin!(task);
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    biased;
                    _=cancel.changed()=>return Err(Error::Conflict("Transfer cancelled".into())),
                    _=tick.tick()=>authorize().await?,
                    result=&mut task=>return result,
                }
            }
        };
        let result = tokio::time::timeout(timeout, copy).await;
        let timed_out = result.is_err();
        let mut unknown = false;
        let mut interrupted = false;
        let outcome = async {
            let mut wire = result
                .map_err(|_| Error::Upstream("Transfer timed out".into()))?
                .inspect_err(|e| {
                    interrupted = matches!(e, Error::Upstream(message)
                        if message.contains("interrupted") || message.contains("timed out"));
                })?;
            authorize().await?;
            if *self.cancel.borrow() {
                return Err(Error::Conflict("Transfer cancelled".into()));
            }
            self.job.status = "finalizing".into();
            self.progress("Publishing", self.checkpoint.source.size);
            if self.upload {
                let overwrite = self
                    .checkpoint
                    .options
                    .reviewed
                    .as_ref()
                    .is_some_and(|r| r.remote.is_some());
                if let Err(e) = wire
                    .publish(&self.checkpoint.stage, &self.job.remote_path, overwrite)
                    .await
                {
                    unknown = true;
                    let hint =
                        "Could not confirm publication. Inspect the destination before retrying.";
                    return Err(Error::Upstream(format!("{hint} {e}")));
                }
            } else {
                fs::hard_link(&self.checkpoint.stage, &self.job.local_path)
                    .await
                    .map_err(local_error)?;
            }
            Ok(())
        }
        .await;
        self.job.status = match &outcome {
            Ok(()) => "completed",
            Err(_) if unknown => "outcome_unknown",
            Err(_) if *self.cancel.borrow() => "cancelled",
            Err(_) if timed_out => "timed_out",
            Err(_) => "failed",
        }
        .into();
        self.job.elapsed_secs = self.started.elapsed().as_secs();
        self.job.verified = outcome.is_ok();
        self.job.phase = None;
        self.job.error = outcome.err().map(|e| e.to_string());
        self.job.resumable =
            (interrupted || timed_out) && self.checkpoint.owned && !*self.cancel.borrow();
        if self.job.resumable {
            let id = self.job.id.clone();
            let touched = Instant::now();
            {
                let mut jobs = ctx
                    .connections()
                    .transfers
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let Some(job) = jobs.get_mut(&id) else { return };
                job.snapshot = self.job;
                job.resume = Some(self.checkpoint);
                job.touched = touched;
            }
            // A successful claim replaces the sender. Release this timer and
            // session promptly instead of holding every resumed lease for 30 min.
            tokio::select! {
                _ = self.cancel.changed() => return,
                _ = tokio::time::sleep(Duration::from_secs(1800)) => (),
            }
            if let Some(staged) = take_expired(&ctx, &id, touched) {
                if self.upload && authorize().await.is_ok() {
                    let _ = self.session.remove(&staged.stage).await;
                }
            }
        } else {
            ctx.connections().transfers.update(&self.job);
            if self.upload
                && self.checkpoint.owned
                && !self.job.verified
                && !unknown
                && authorize().await.is_ok()
            {
                let _ = self.session.remove(&self.checkpoint.stage).await;
            }
        }
    }
}

fn take_expired(ctx: &dyn ConnectionsCtx, id: &str, touched: Instant) -> Option<Checkpoint> {
    let mut jobs = ctx
        .connections()
        .transfers
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let job = jobs.get_mut(id)?;
    if job.touched != touched {
        return None;
    }
    job.snapshot.resumable = false;
    job.resume.take()
}

pub(super) async fn start(
    ctx: Arc<dyn ConnectionsCtx>,
    user: User,
    id: Id,
    request: Request,
    overwrite: bool,
) -> std::result::Result<(StatusCode, Json<SftpTransfer>), ApiErr> {
    crate::http::require_root_for_host_path(&ctx, &user).await?;
    let req = request.transfer;
    let upload = match req.direction.as_str() {
        "upload" => true,
        "download" => false,
        _ => return Err(Error::Invalid("Invalid direction".into()).into()),
    };
    let timeout = req.timeout_secs.unwrap_or(600);
    if !(1..=600).contains(&timeout) {
        return Err(Error::Invalid("Invalid timeout".into()).into());
    }
    let (conn, session) = open_sftp_with_connection(
        &ctx,
        &user,
        &id,
        WorkspaceRole::Editor,
        if upload { "sftp_write" } else { "sftp_read" },
    )
    .await?;
    if upload {
        ctx.connections()
            .authorize(&id, &user.id, "sftp_read")
            .await?;
    }
    let registry = &ctx.connections().transfers;
    let (job, checkpoint, cancel) = if let Some(resume) = request.resume_id {
        let mut jobs = registry.0.lock().unwrap_or_else(|e| e.into_inner());
        let old = jobs
            .get_mut(&resume)
            .filter(|j| j.user == user.id && j.connection == id)
            .ok_or_else(|| Error::NotFound("Transfer".into()))?;
        let saved = old
            .resume
            .as_ref()
            .ok_or_else(|| Error::Conflict("Checkpoint expired or already in use".into()))?;
        saved.options.target.check(&conn)?;
        if old.snapshot.local_path != req.local_path
            || old.snapshot.remote_path != req.remote_path
            || old.snapshot.direction != req.direction
            || old.touched.elapsed() >= Duration::from_secs(1800)
        {
            return Err(Error::Conflict("Checkpoint does not match this transfer".into()).into());
        }
        let checkpoint = old.resume.take().ok_or_else(changed)?;
        let (tx, rx) = watch::channel(false);
        old.cancel = tx;
        old.snapshot.status = "running".into();
        old.snapshot.phase = Some("Checking partial".into());
        old.snapshot.error = None;
        old.snapshot.resumable = false;
        old.touched = Instant::now();
        (old.snapshot.clone(), checkpoint, rx)
    } else {
        let options = request.verify.ok_or_else(changed)?;
        options.target.check(&conn)?;
        Limit::new(options.kib_per_second)?;
        let mut local = expand_home(&req.local_path)?;
        if !local.is_absolute() || !req.remote_path.starts_with('/') {
            return Err(Error::Invalid("Use absolute transfer paths".into()).into());
        }
        let transfer_id = otto_core::new_id();
        let (source, stage, dir) = if upload {
            let row = options.reviewed.as_ref().ok_or_else(changed)?;
            if row.local_path != local
                || row.remote_path != req.remote_path
                || overwrite != row.remote.is_some()
                || row.remote.as_ref().is_some_and(|attrs| !attrs.file())
            {
                return Err(changed().into());
            }
            (
                row.local.clone(),
                super::staging_path(&req.remote_path, &transfer_id),
                None,
            )
        } else {
            if fs::metadata(&local).await.is_ok_and(|m| m.is_dir()) {
                local.push(
                    FilePath::new(&req.remote_path)
                        .file_name()
                        .ok_or_else(changed)?,
                );
            }
            if fs::symlink_metadata(&local).await.is_ok() {
                return Err(Error::Conflict(
                    "Download destination exists. Choose another folder.".into(),
                )
                .into());
            }
            let source = session
                .channel()
                .await?
                .attrs(&req.remote_path)
                .await?
                .filter(Attributes::file)
                .ok_or_else(|| Error::Invalid("Choose a regular remote file".into()))?;
            let parent = local.parent().ok_or_else(changed)?.to_owned();
            let dir = tokio::task::spawn_blocking(move || {
                tempfile::Builder::new()
                    .prefix(".otto-transfer-")
                    .tempdir_in(parent)
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
            .map_err(local_error)?;
            (
                source,
                dir.path()
                    .join("download.part")
                    .to_string_lossy()
                    .into_owned(),
                Some(dir),
            )
        };
        let snapshot = SftpTransfer {
            id: transfer_id,
            direction: req.direction,
            local_path: local.to_string_lossy().into_owned(),
            remote_path: req.remote_path,
            status: "running".into(),
            bytes: 0,
            total_bytes: Some(source.size),
            elapsed_secs: 0,
            resumable: false,
            verified: false,
            phase: Some("Checking source".into()),
            error: None,
        };
        let cancel = registry.insert(user.id.clone(), id, snapshot.clone())?;
        (
            snapshot,
            Checkpoint {
                options,
                source,
                stage,
                _private_dir: dir,
                owned: false,
                hash: None,
            },
            cancel,
        )
    };
    let work = Work {
        ctx,
        actor: user.id,
        session,
        job: job.clone(),
        checkpoint,
        started: Instant::now(),
        upload,
        timeout,
        cancel,
    };
    tokio::spawn(work.run());
    Ok((StatusCode::ACCEPTED, Json(job)))
}
