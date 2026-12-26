//! This Mac as a worker: it keeps one folder per repository and computer, and
//! runs what the computers it accepted ask for, a few at a time.
//!
//! The projects lie in folders of their own ([`crate::places`]), what a command
//! printed and its results in Otto's data folder. The person's checkouts are
//! not read and not written.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use otto_core::auth::BoxFuture;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::supervise::spawn_boxed;
use otto_core::{Error, Id, Result};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::sync::watch;

use crate::confine::{self, check_hex, check_id};
use crate::places::Places;
use crate::proc::{self, Folders};
use crate::send;
use crate::store::{now, JobRow, Store};
use crate::types::{
    FolderKind, HostFolder, JobOutput, JobView, ResultFile, RunState, SubmitJob, WorkerStatus,
};
use crate::{said, Host};

/// A run is refused below this much free disk, and stopped below the second.
const MIN_FREE: u64 = 5 * 1024 * 1024 * 1024;
const STOP_FREE: u64 = 2 * 1024 * 1024 * 1024;
/// Most output of one command.
pub const MAX_OUTPUT: u64 = 512 * 1024 * 1024;
/// Most bytes of one answer with output.
pub const PIECE: u64 = 256 * 1024;
/// Most bytes of one pack.
const MAX_PACK: u64 = 8 * 1024 * 1024 * 1024;
/// The free disk space is looked at after this many bytes of one.
const LOOK_AT_DISK: u64 = 16 * 1024 * 1024;
/// Commands one computer may have waiting here.
const MAX_WAITING: usize = 50;
pub const MAX_COMMAND: usize = 32 * 1024;

/// How a command ended.
struct End {
    state: RunState,
    exit: Option<i64>,
    error: Option<String>,
}

impl End {
    fn failed(e: impl ToString) -> Self {
        Self {
            state: RunState::Failed,
            exit: None,
            error: Some(e.to_string()),
        }
    }
}

/// A command that runs now. The watch carries "stop", with words for the
/// sender ('' = they asked for it).
struct Live {
    client: Id,
    repo: String,
    stop: watch::Sender<Option<String>>,
}

pub struct Worker {
    store: Store,
    data_dir: PathBuf,
    places: Arc<Places>,
    host: Arc<dyn Host>,
    live: Mutex<HashMap<Id, Live>>,
    /// Held while jobs are started and folders are removed.
    gate: tokio::sync::Mutex<()>,
    /// One transfer at a time per computer; whoever deletes its folders or
    /// tidies its git folder waits for that one too.
    transfers: KeyedLocks<Id>,
    /// Sent when a computer was removed or this Mac stopped running work: a
    /// transfer that goes on looks whether it still may.
    rights: watch::Sender<()>,
    /// As if the disk were full.
    #[cfg(test)]
    pub(crate) low_disk: std::sync::atomic::AtomicBool,
}

/// Off = this Mac runs nothing for anyone.
pub fn off() -> Error {
    Error::Forbidden("this Mac does not run work for other computers".into())
}

impl Worker {
    pub fn new(store: Store, data_dir: PathBuf, host: Arc<dyn Host>) -> Arc<Self> {
        // Seatbelt compares real paths.
        let data_dir = data_dir.canonicalize().unwrap_or(data_dir);
        Arc::new(Self {
            store,
            places: Arc::new(Places::new(&data_dir, &host.home())),
            data_dir,
            host,
            live: Mutex::default(),
            gate: tokio::sync::Mutex::default(),
            transfers: KeyedLocks::new(),
            rights: watch::Sender::new(()),
            #[cfg(test)]
            low_disk: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn root(&self) -> PathBuf {
        self.data_dir.join("remote-work/worker")
    }

    /// The folders of a repository a computer sent; they are there since.
    pub(crate) fn folders(&self, client: &str, repo: &str) -> Result<Folders> {
        self.places
            .find(client, repo)
            .ok_or_else(|| Error::NotFound("these files are not here: send them first".into()))
    }

    #[cfg(test)]
    pub(crate) fn places(&self) -> &Places {
        &self.places
    }

    fn job_dir(&self, id: &str) -> PathBuf {
        self.root().join("jobs").join(id)
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<Id, Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn check_on(&self) -> Result<()> {
        if proc::supported() && self.store.host().await.enabled {
            Ok(())
        } else {
            Err(off())
        }
    }

    /// Still allowed, looked up now: the token was checked when the request
    /// began, which may be long ago.
    async fn check_client(&self, client: &str) -> Result<()> {
        self.check_on().await?;
        if self.store.may_work(client).await? {
            Ok(())
        } else {
            Err(Error::Forbidden("this computer was removed there".into()))
        }
    }

    /// The cores a command is told to use.
    pub fn cpu_limit(set: u32) -> u32 {
        let cores = cores();
        if set == 0 {
            (cores / 2).max(1)
        } else {
            set.min(cores)
        }
    }

    // ---- asked by a paired computer ---------------------------------------

    pub async fn status(&self) -> Result<WorkerStatus> {
        self.check_on().await?;
        let host = self.store.host().await;
        let open = self.store.open_jobs().await?;
        let running = open.iter().filter(|j| j.state == "running").count();
        Ok(WorkerStatus {
            name: self.host.computer_name(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            load: self.host.load().await,
            running: running as u32,
            queued: (open.len() - running) as u32,
            max_jobs: host.max_jobs,
            cpu_limit: Self::cpu_limit(host.cpu_limit),
        })
    }

    pub async fn head(&self, client: &str, repo: &str) -> Result<Option<String>> {
        self.check_on().await?;
        check_hex(repo, &[64])?;
        match self.places.find(client, repo) {
            Some(dirs) => Ok(send::head(&dirs.git).await),
            None => Ok(None),
        }
    }

    fn check_disk(&self, floor: u64) -> Result<()> {
        // The two may lie on different disks.
        let places = self.places.root().ancestors().find(|p| p.exists());
        let free = [Some(self.data_dir.as_path()), places]
            .into_iter()
            .flatten()
            .filter_map(proc::disk_free)
            .min();
        #[cfg(test)]
        let free = if self.low_disk.load(std::sync::atomic::Ordering::Relaxed) {
            Some(1)
        } else {
            free
        };
        match free {
            Some(free) if free < floor => Err(Error::Conflict(format!(
                "{} has only {} GB of free disk space. Clean its folders in Settings > Remote \
                 computers there",
                self.host.computer_name(),
                free / 1_000_000_000
            ))),
            _ => Ok(()),
        }
    }

    /// Take a pack and make `commit` the last snapshot of the repository. A
    /// computer sends one at a time; the next one waits.
    pub async fn receive<S, E>(&self, client: &str, repo: &str, commit: &str, pack: S) -> Result<()>
    where
        S: Stream<Item = std::result::Result<axum::body::Bytes, E>> + Send,
        E: std::fmt::Display,
    {
        check_hex(repo, &[64])?;
        check_hex(commit, &[40, 64])?;
        let rights = self.rights.subscribe();
        let _one = self.transfers.lock(client).await;
        self.check_client(client).await?;
        self.check_disk(MIN_FREE)?;
        let git = self.places.make(client, repo)?.git;
        send::ensure_git_dir(&git).await?;
        drop_half_packs(&git, None).await;
        let mut name = None;
        let taken = self
            .take_pack(client, &git, commit, pack, rights, &mut name)
            .await;
        if taken.is_err() {
            // Not kept for the next try: it would only fill the disk.
            drop_half_packs(&git, name.as_deref()).await;
        }
        taken
    }

    async fn take_pack<S, E>(
        &self,
        client: &str,
        git: &Path,
        commit: &str,
        pack: S,
        mut rights: watch::Receiver<()>,
        name: &mut Option<String>,
    ) -> Result<()>
    where
        S: Stream<Item = std::result::Result<axum::body::Bytes, E>> + Send,
        E: std::fmt::Display,
    {
        let mut cmd = send::private_git(git, None);
        cmd.args(["index-pack", "--stdin", "--fix-thin", "--strict"])
            .arg(format!("--max-input-size={MAX_PACK}"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Internal(format!("start git: {e}")))?;
        let Some(mut stdin) = child.stdin.take() else {
            return Err(Error::Internal("git has no input".into()));
        };
        let mut pack = std::pin::pin!(pack);
        let mut unseen = 0;
        loop {
            // Every early way out drops git, and that ends it (kill on drop).
            let chunk = tokio::select! {
                chunk = pack.next() => chunk,
                _ = rights.changed() => {
                    self.check_client(client).await?;
                    continue;
                }
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| Error::Invalid(format!("the transfer broke: {e}")))?;
            unseen += chunk.len() as u64;
            if unseen > LOOK_AT_DISK {
                unseen = 0;
                self.check_disk(STOP_FREE)?;
            }
            if stdin.write_all(&chunk).await.is_err() {
                break; // git gave up; it says why below
            }
        }
        drop(stdin);
        let out = child
            .wait_with_output()
            .await
            .map_err(|e| Error::Internal(format!("git: {e}")))?;
        if !out.status.success() {
            return Err(Error::Invalid(said(&send::git_error(&out.stderr))));
        }
        // "pack\t<hash>"
        let said = String::from_utf8_lossy(&out.stdout);
        *name = said.split_whitespace().last().map(str::to_string);
        if !send::has_commit(git, commit).await {
            return Err(Error::Invalid("the files did not arrive completely".into()));
        }
        send::unpacked_size(git, commit).await?;
        self.check_client(client).await?;
        send::set_head(git, commit).await
    }

    /// Take a command. The same id again is the same job: nothing runs twice.
    pub async fn submit(self: &Arc<Self>, client: &str, req: SubmitJob) -> Result<JobView> {
        self.check_client(client).await?;
        check_id(&req.id)?;
        check_hex(&req.repo, &[64])?;
        check_hex(&req.commit, &[40, 64])?;
        if confine::relative(&req.subdir)? != req.subdir {
            return Err(Error::Invalid("the folder is not a usable path".into()));
        }
        check_command(&req.command)?;
        let results = confine::result_names(&req.results)?;
        let row = JobRow {
            id: req.id.clone(),
            client_id: client.to_string(),
            repo_key: req.repo.clone(),
            repo_name: clean_name(&req.repo_name),
            subdir: req.subdir.clone(),
            commit_id: req.commit.clone(),
            command: req.command.clone(),
            results_json: serde_json::to_string(&results).unwrap_or_default(),
            state: "queued".into(),
            exit_code: None,
            error: None,
            output_bytes: 0,
            created_at: now(),
            started_at: None,
            finished_at: None,
        };
        if let Some(have) = self.store.job(&req.id).await? {
            return if have.client_id == client
                && have.commit_id == row.commit_id
                && have.command == row.command
                && have.repo_key == row.repo_key
                && have.subdir == row.subdir
                && have.results_json == row.results_json
            {
                self.view(have).await
            } else {
                Err(Error::Conflict(
                    "this id was used for another command".into(),
                ))
            };
        }
        let dirs = self.folders(client, &req.repo)?;
        if !send::has_commit(&dirs.git, &req.commit).await {
            return Err(Error::NotFound(
                "these files are not here: send them first".into(),
            ));
        }
        self.check_disk(MIN_FREE)?;
        let open = self.store.open_jobs().await?;
        if open.iter().filter(|j| j.client_id == client).count() >= MAX_WAITING {
            return Err(Error::Conflict(format!(
                "{MAX_WAITING} commands of yours already wait here"
            )));
        }
        let _ = tokio::fs::write(dirs.base.join("name"), &row.repo_name).await;
        if !self.store.add_job(&row).await? {
            self.check_client(client).await?;
            return Err(Error::Conflict(
                "this id was used for another command".into(),
            ));
        }
        self.kick();
        self.host.changed();
        self.view(row).await
    }

    async fn view(&self, j: JobRow) -> Result<JobView> {
        let state = RunState::parse(&j.state);
        let output_bytes = if state.ended() {
            j.output_bytes as u64
        } else {
            self.output_len(&j.id).await
        };
        Ok(JobView {
            files: if state == RunState::Done {
                self.result_list(&j.id).await
            } else {
                Vec::new()
            },
            id: j.id,
            state,
            exit_code: j.exit_code,
            error: j.error,
            output_bytes,
            started_at: j.started_at,
            finished_at: j.finished_at,
        })
    }

    async fn output_len(&self, id: &str) -> u64 {
        tokio::fs::metadata(self.job_dir(id).join("output"))
            .await
            .map(|m| m.len())
            .unwrap_or(0)
    }

    async fn result_list(&self, id: &str) -> Vec<ResultFile> {
        tokio::fs::read(self.job_dir(id).join("results.json"))
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    async fn own_job(&self, client: &str, id: &str) -> Result<JobRow> {
        self.store
            .job_of(client, id)
            .await?
            .ok_or_else(|| Error::NotFound("there is no such run here".into()))
    }

    /// The job and its output from `offset`. Waits up to `wait` for something
    /// new: more output, or another state than `known`.
    pub async fn output(
        &self,
        client: &str,
        id: &str,
        offset: u64,
        known: Option<&str>,
        wait: Duration,
    ) -> Result<JobOutput> {
        let until = tokio::time::Instant::now() + wait.min(Duration::from_secs(25));
        loop {
            // State first: an ended job's output is complete when read after.
            let job = self.view(self.own_job(client, id).await?).await?;
            let news = job.output_bytes > offset
                || job.state.ended()
                || known.is_some_and(|k| k != job.state.as_str());
            if news || tokio::time::Instant::now() >= until {
                let bytes = read_piece(&self.job_dir(id).join("output"), offset).await?;
                use base64::Engine;
                return Ok(JobOutput {
                    next: offset + bytes.len() as u64,
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                    job,
                });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// The path of a result file, by its number in the list.
    pub async fn result(&self, client: &str, id: &str, n: usize) -> Result<(PathBuf, ResultFile)> {
        self.own_job(client, id).await?;
        let file = self
            .result_list(id)
            .await
            .into_iter()
            .nth(n)
            .ok_or_else(|| Error::NotFound("there is no such result file".into()))?;
        Ok((self.job_dir(id).join("results").join(n.to_string()), file))
    }

    /// End a job of this computer. Ended already is fine.
    pub async fn cancel(&self, client: &str, id: &str) -> Result<JobView> {
        let job = self.own_job(client, id).await?;
        self.stop_job(&job, "").await?;
        self.view(self.own_job(client, id).await?).await
    }

    // ---- by the person at this Mac ----------------------------------------

    pub async fn stop(&self, id: &str) -> Result<()> {
        let job = self
            .store
            .job(id)
            .await?
            .ok_or_else(|| Error::NotFound("there is no such run here".into()))?;
        let by = format!("stopped on {}", self.host.computer_name());
        self.stop_job(&job, &by).await
    }

    async fn stop_job(&self, job: &JobRow, why: &str) -> Result<()> {
        // Not while a waiting job becomes a running one.
        let _gate = self.gate.lock().await;
        if let Some(l) = self.live().get(&job.id) {
            l.stop.send_replace(Some(why.to_string()));
            return Ok(());
        }
        let why = Some(why).filter(|w| !w.is_empty());
        self.store
            .end_job(&job.id, RunState::Cancelled, None, why, 0)
            .await?;
        self.host.changed();
        Ok(())
    }

    /// End everything, or everything of one computer. The right to it was taken
    /// before: what comes in from here on is refused.
    pub async fn stop_all(&self, client: Option<&str>, why: &str) -> Result<()> {
        self.rights.send_replace(());
        for job in self.store.open_jobs().await? {
            if client.is_none_or(|c| c == job.client_id) {
                self.stop_job(&job, why).await?;
            }
        }
        Ok(())
    }

    /// A computer was removed: end its work, then delete its folders.
    pub async fn forget_client(self: &Arc<Self>, client: &str) -> Result<()> {
        self.stop_all(Some(client), "this computer was removed there")
            .await?;
        let (me, client) = (self.clone(), client.to_string());
        spawn_boxed(async move {
            while me.live().values().any(|l| l.client == client) {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            // A transfer that went on ends by itself now.
            let _transfer = me.transfers.lock(&client).await;
            let _gate = me.gate.lock().await;
            let jobs = me.store.job_owners().await.unwrap_or_default();
            let jobs: Vec<PathBuf> = jobs
                .iter()
                .filter(|(_, c, _)| *c == client)
                .map(|(id, ..)| me.job_dir(id))
                .collect();
            let (places, of) = (me.places.clone(), client.clone());
            let gone = tokio::task::spawn_blocking(move || {
                let mut all = true;
                for p in places.all().iter().filter(|p| p.client == of) {
                    all &= places.remove(&p.base).is_ok();
                }
                for dir in &jobs {
                    all &= confine::remove_tree(dir).is_ok();
                }
                all
            })
            .await;
            if !gone.unwrap_or(false) {
                tracing::warn!(
                    client,
                    "remote work: a removed computer's folder is still there"
                );
            }
            me.host.changed();
        });
        Ok(())
    }

    /// The folders of other computers on this Mac, with their sizes (this walks
    /// them): their repositories, and per computer what its commands left.
    pub async fn disk(&self) -> Result<Vec<HostFolder>> {
        let names: HashMap<Id, String> = self
            .store
            .clients()
            .await?
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        let busy: Vec<(Id, String)> = self
            .store
            .open_jobs()
            .await?
            .into_iter()
            .map(|j| (j.client_id, j.repo_key))
            .collect();
        let owners: HashMap<Id, Id> = self
            .store
            .job_owners()
            .await?
            .into_iter()
            .map(|(id, client, _)| (id, client))
            .collect();
        let (root, places) = (self.root(), self.places.clone());
        tokio::task::spawn_blocking(move || {
            let named = |id: &str| names.get(id).cloned().unwrap_or_default();
            let mut out: Vec<HostFolder> = places
                .all()
                .into_iter()
                .map(|p| HostFolder {
                    kind: FolderKind::Repository,
                    client_name: named(&p.client),
                    repo_name: std::fs::read_to_string(p.base.join("name")).unwrap_or_default(),
                    // The job's copies of the private folder's objects share
                    // their space (see `job_git`).
                    bytes: confine::dir_bytes(&p.base)
                        .saturating_sub(confine::dir_bytes(&p.base.join("s/.git/objects"))),
                    in_use: busy.iter().any(|(c, r)| (c, r) == (&p.client, &p.repo)),
                    client_id: p.client,
                    repo_key: p.repo,
                })
                .collect();
            // One line per computer; '' = what no list knows any more.
            let mut runs: HashMap<Id, u64> = HashMap::new();
            for id in sub_folders(&root.join("jobs")) {
                let client = owners.get(&id).cloned().unwrap_or_default();
                *runs.entry(client).or_default() +=
                    confine::dir_bytes(&root.join("jobs").join(&id));
            }
            out.extend(runs.into_iter().map(|(client_id, bytes)| HostFolder {
                kind: FolderKind::Runs,
                client_name: named(&client_id),
                in_use: busy.iter().any(|(c, _)| *c == client_id),
                repo_key: String::new(),
                repo_name: String::new(),
                client_id,
                bytes,
            }));
            out
        })
        .await
        .map_err(|e| Error::Internal(format!("measure folders: {e}")))
    }

    /// Delete one folder of another computer, or every one no job uses. After a
    /// repository's, the next run sends the files again and builds from nothing.
    /// Of the runs only ended ones go.
    pub async fn clean(&self, one: Option<(FolderKind, String, String)>) -> Result<()> {
        let wants = |kind: FolderKind| one.as_ref().is_none_or(|(k, ..)| *k == kind);
        if let Some((kind, client, repo)) = &one {
            if *kind == FolderKind::Repository {
                check_id(client)?;
                check_hex(repo, &[64])?;
            }
        }
        if wants(FolderKind::Repository) {
            let folders: Vec<(String, String)> = match &one {
                Some((_, client, repo)) => vec![(client.clone(), repo.clone())],
                None => self
                    .places
                    .all()
                    .into_iter()
                    .map(|p| (p.client, p.repo))
                    .collect(),
            };
            for (client, repo) in folders {
                if !self.clean_repository(&client, &repo).await? && one.is_some() {
                    return Err(Error::Conflict(
                        "a command or a transfer uses this folder now".into(),
                    ));
                }
            }
        }
        if wants(FolderKind::Runs) {
            let whose = one.as_ref().map(|(_, client, _)| client.as_str());
            self.clean_runs(whose).await?;
        }
        Ok(())
    }

    /// `false`: it is in use.
    async fn clean_repository(&self, client: &str, repo: &str) -> Result<bool> {
        let Some(_transfer) = self.transfers.try_lock(client) else {
            return Ok(false);
        };
        let _gate = self.gate.lock().await;
        // Asked under the gate: no job starts from here on.
        let open = self.store.open_jobs().await?;
        if open
            .iter()
            .any(|j| j.client_id == client && j.repo_key == repo)
        {
            return Ok(false);
        }
        if let Some(dirs) = self.places.find(client, repo) {
            let places = self.places.clone();
            tokio::task::spawn_blocking(move || places.remove(&dirs.base))
                .await
                .map_err(|e| Error::Internal(format!("delete folder: {e}")))?
                .map_err(|e| Error::Internal(format!("delete folder: {e}")))?;
        }
        Ok(true)
    }

    async fn clean_runs(&self, client: Option<&str>) -> Result<()> {
        let jobs: HashMap<Id, (Id, bool)> = self
            .store
            .job_owners()
            .await?
            .into_iter()
            .map(|(id, client, open)| (id, (client, open)))
            .collect();
        for id in sub_folders(&self.root().join("jobs")) {
            let (owner, open) = jobs.get(&id).cloned().unwrap_or_default();
            // An ended job never goes on again, so this holds without the gate.
            if open || self.live().contains_key(&id) || client.is_some_and(|c| c != owner) {
                continue;
            }
            let why = format!("its output was deleted on {}", self.host.computer_name());
            self.store.job_files_gone(&id, &why).await?;
            remove(self.job_dir(&id)).await?;
        }
        Ok(())
    }

    pub async fn forget_jobs(&self, ids: &[Id]) {
        for id in ids {
            let dir = self.job_dir(id);
            let _ = tokio::task::spawn_blocking(move || confine::remove_tree(&dir)).await;
        }
    }

    // ---- running ------------------------------------------------------------

    /// After a start of Otto: commands that still run are watched again, ended
    /// ones are read, and what cannot be told is `lost`. Nothing runs again. What
    /// a stop between two steps left of a computer that may not work here any
    /// more ends now.
    pub async fn resume(self: &Arc<Self>) -> Result<()> {
        for job in self.store.open_jobs().await? {
            let may = self.store.may_work(&job.client_id).await?;
            if job.state == "running" {
                self.launch(job.clone(), true);
            }
            if !may {
                self.stop_job(&job, "this computer may not run work there any more")
                    .await?;
            }
        }
        self.kick();
        Ok(())
    }

    /// Start what may start now.
    pub fn kick(self: &Arc<Self>) {
        let me = self.clone();
        spawn_boxed(async move {
            if let Err(e) = me.pump().await {
                tracing::warn!(error = %e, "remote work: could not start waiting commands");
            }
        });
    }

    async fn pump(self: &Arc<Self>) -> Result<()> {
        let _gate = self.gate.lock().await;
        let host = self.store.host().await;
        if !host.enabled {
            return Ok(());
        }
        for job in self.store.open_jobs().await? {
            if job.state != "queued" {
                continue;
            }
            {
                let live = self.live();
                if live.len() >= host.max_jobs as usize {
                    break;
                }
                // One command per folder: two would write the same files.
                if live
                    .values()
                    .any(|l| l.client == job.client_id && l.repo == job.repo_key)
                {
                    continue;
                }
            }
            if self.store.claim_job(&job.id).await? {
                self.launch(job, false);
            }
        }
        Ok(())
    }

    fn launch(self: &Arc<Self>, job: JobRow, adopted: bool) {
        let (stop, rx) = watch::channel(None);
        self.live().insert(
            job.id.clone(),
            Live {
                client: job.client_id.clone(),
                repo: job.repo_key.clone(),
                stop,
            },
        );
        spawn_boxed(self.clone().run_job(job, adopted, rx));
    }

    fn run_job(
        self: Arc<Self>,
        job: JobRow,
        adopted: bool,
        mut stop: watch::Receiver<Option<String>>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.host.changed();
            let end = if adopted {
                self.follow(&job, None, &mut stop).await
            } else {
                match self.begin(&job, stop.clone()).await {
                    Ok(Some(child)) => self.follow(&job, Some(child), &mut stop).await,
                    Ok(None) => cancelled(&stop),
                    Err(e) => End::failed(said(&e)),
                }
            };
            let bytes = self.output_len(&job.id).await;
            if let Err(e) = self
                .store
                .end_job(&job.id, end.state, end.exit, end.error.as_deref(), bytes)
                .await
            {
                tracing::error!(error = %e, job = job.id, "remote work: could not record an end");
            }
            self.live().remove(&job.id);
            self.host.changed();
            self.kick();
        })
    }

    /// Put the files in place and start the command. `None`: stopped before.
    async fn begin(
        &self,
        job: &JobRow,
        mut stop: watch::Receiver<Option<String>>,
    ) -> Result<Option<Child>> {
        let io = |e: std::io::Error| Error::Internal(format!("job folder: {e}"));
        self.check_disk(MIN_FREE)?;
        let dirs = self.folders(&job.client_id, &job.repo_key)?;
        let job_dir = self.job_dir(&job.id);
        tokio::fs::create_dir_all(&job_dir).await.map_err(io)?;
        let results: Vec<String> = serde_json::from_str(&job.results_json).unwrap_or_default();
        let own = dirs.clone();
        // The command before this one wrote in these folders: nothing here
        // follows a link it may have left.
        tokio::task::spawn_blocking(move || {
            confine::remove_tree(&own.tmp).map_err(io)?;
            for d in [&own.src, &own.cache, &own.tmp] {
                confine::own_folder(d)?;
            }
            confine::forget_results(&own.src, &results)
        })
        .await
        .map_err(|e| Error::Internal(format!("job folder: {e}")))??;
        if !self.checkout(job, &dirs, &mut stop).await? {
            return Ok(None);
        }
        let (own, commit) = (dirs.clone(), job.commit_id.clone());
        tokio::task::spawn_blocking(move || crate::job_git::make(&own, &commit))
            .await
            .map_err(|e| Error::Internal(format!("job repository: {e}")))?
            .map_err(|e| Error::Internal(format!("job repository: {e}")))?;
        let src = tokio::fs::canonicalize(&dirs.src).await.map_err(io)?;
        let cwd = tokio::fs::canonicalize(dirs.src.join(&job.subdir))
            .await
            .ok()
            .filter(|p| p.starts_with(&src) && p.is_dir())
            .ok_or_else(|| {
                Error::Invalid(format!("the folder {} was not among the files", job.subdir))
            })?;
        let limit = Self::cpu_limit(self.store.host().await.cpu_limit);
        let env = proc::environment(&self.host.tool_env().await, &dirs, limit);
        proc::know_git(&env).await;
        let policy = proc::policy(
            &dirs,
            &self.data_dir,
            &self.host.home(),
            &proc::mark(&job.id),
            &self.closed_ports().await,
            Some(&job_dir.join("output")),
        );
        if stop.borrow().is_some() {
            return Ok(None);
        }
        proc::start(&policy, &job.command, &cwd, &env, &job_dir).map(Some)
    }

    /// The ports a command may not connect to: those Otto knows as its own or
    /// keeps for its services, and all that it or anything it started has open.
    async fn closed_ports(&self) -> Vec<u16> {
        let mut ports = self.host.own_ports();
        ports.extend(proc::listeners().await);
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// Make the folder's files those of `commit`. What is not part of any
    /// snapshot (build folders) stays. git runs in a sandbox too: the files it
    /// writes come from another computer. `false`: stopped before the end.
    pub(crate) async fn checkout(
        &self,
        job: &JobRow,
        dirs: &Folders,
        stop: &mut watch::Receiver<Option<String>>,
    ) -> Result<bool> {
        let commit = &job.commit_id;
        let bytes = send::unpacked_size(&dirs.git, commit).await?;
        let index = dirs.git.join("index");
        if !tokio::fs::try_exists(&index).await.unwrap_or(false) {
            // Nothing is there yet: all of it is written now.
            self.check_disk(STOP_FREE + bytes)?;
        }
        let Some(mut out) = self.write_files(commit, dirs, stop).await? else {
            return Ok(false);
        };
        if !out.status.success() {
            // The command before this one may have closed or locked a folder.
            let src = dirs.src.clone();
            let _ = tokio::task::spawn_blocking(move || confine::open_tree(&src)).await;
            match self.write_files(commit, dirs, stop).await? {
                Some(again) => out = again,
                None => return Ok(false),
            }
        }
        if !out.status.success() {
            return Err(send::git_error(&out.stderr));
        }
        // Not while files arrive: it would tidy those away, or wait for them.
        if let Some(_transfer) = self.transfers.try_lock(&job.client_id) {
            send::tidy(&dirs.git).await;
        }
        Ok(stop.borrow().is_none())
    }

    /// git writes the files of `commit`, in a sandbox. `None`: stopped before.
    async fn write_files(
        &self,
        commit: &str,
        dirs: &Folders,
        stop: &mut watch::Receiver<Option<String>>,
    ) -> Result<Option<std::process::Output>> {
        // Left by a git that was ended. One command per folder: no one's now.
        let _ = tokio::fs::remove_file(dirs.git.join("index.lock")).await;
        // For git, its own folder takes the place of the caches.
        let as_git = Folders {
            cache: dirs.git.clone(),
            ..dirs.clone()
        };
        let policy = proc::policy(
            &as_git,
            &self.data_dir,
            &self.host.home(),
            &proc::mark("checkout"),
            &self.closed_ports().await,
            None,
        );
        let plain = {
            let mut c = send::private_git(&dirs.git, Some(&dirs.src));
            c.args(["read-tree", "--reset", "-u", commit]);
            c
        };
        let git = wrapped(plain, &policy)
            .current_dir(&dirs.src)
            // The person's git set-up has no say in how these files are written.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| Error::Internal(format!("start git: {e}")))?;
        let pid = git.id();
        let mut done = std::pin::pin!(git.wait_with_output());
        let out = loop {
            let left = tokio::select! {
                out = &mut done => break out,
                _ = stop.wait_for(Option::is_some) => Ok(None),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    match self.check_disk(STOP_FREE) {
                        Ok(()) => continue,
                        Err(e) => Err(e),
                    }
                }
            };
            // Asked first: git removes what it had half written.
            proc::ask_to_end(pid);
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut done).await;
            return left;
        }
        .map_err(|e| Error::Internal(format!("git: {e}")))?;
        Ok(Some(out))
    }

    /// Watch a command to its end.
    async fn follow(
        &self,
        job: &JobRow,
        mut child: Option<Child>,
        stop: &mut watch::Receiver<Option<String>>,
    ) -> End {
        let mark = proc::mark(&job.id);
        let dir = self.job_dir(&job.id);
        let mut silent = 0;
        let mut round = 0u32;
        loop {
            if stop.borrow().is_some() {
                let group = child.as_ref().and_then(Child::id);
                let all = proc::end(&mark, group, Duration::from_secs(5)).await;
                if let Some(c) = &mut child {
                    let _ = c.wait().await;
                }
                let mut end = cancelled(stop);
                if !all {
                    end.error = Some("something the command started could not be ended".into());
                }
                return end;
            }
            if let Some(code) = proc::exit_code(&dir).await {
                // A command's end is the end of all it started.
                proc::end(&mark, None, Duration::from_secs(2)).await;
                if let Some(c) = &mut child {
                    let _ = c.wait().await;
                }
                let error = self.keep_results(job).await.err().map(|e| said(&e));
                return End {
                    state: RunState::Done,
                    exit: Some(code),
                    error,
                };
            }
            // Gone, and it wrote no exit code. Look twice: the code may be on
            // its way to the disk.
            let gone = match &mut child {
                Some(c) => matches!(c.try_wait(), Ok(Some(_))),
                None => proc::running(&mark).await.is_empty(),
            };
            silent = if gone { silent + 1 } else { 0 };
            if silent >= 4 {
                proc::end(&mark, None, Duration::from_secs(2)).await;
                return End {
                    state: RunState::Lost,
                    exit: None,
                    error: Some(format!(
                        "{} cannot tell how the command ended (it was ended from outside, or the \
                         Mac restarted). It was not run again",
                        self.host.computer_name()
                    )),
                };
            }
            round += 1;
            if round.is_multiple_of(8) {
                let too_much = if self.output_len(&job.id).await > MAX_OUTPUT {
                    Some("it wrote more than 512 MB of output".to_string())
                } else {
                    self.check_disk(STOP_FREE).err().map(|e| said(&e))
                };
                if let Some(why) = too_much {
                    let group = child.as_ref().and_then(Child::id);
                    proc::end(&mark, group, Duration::from_secs(5)).await;
                    if let Some(c) = &mut child {
                        let _ = c.wait().await;
                    }
                    return End::failed(format!("the command was ended: {why}"));
                }
            }
            tokio::select! {
                _ = stop.changed() => {}
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
            }
        }
    }

    async fn keep_results(&self, job: &JobRow) -> Result<()> {
        let names: Vec<String> = serde_json::from_str(&job.results_json).unwrap_or_default();
        if names.is_empty() {
            return Ok(());
        }
        let src = self.folders(&job.client_id, &job.repo_key)?.src;
        let dir = self.job_dir(&job.id);
        tokio::task::spawn_blocking(move || {
            let files = confine::collect(&src, &names, &dir.join("results"))?;
            let list = serde_json::to_vec(&files)
                .map_err(|e| Error::Internal(format!("result list: {e}")))?;
            std::fs::write(dir.join("results.json"), list)
                .map_err(|e| Error::Internal(format!("result list: {e}")))
        })
        .await
        .map_err(|e| Error::Internal(format!("result files: {e}")))?
    }
}

async fn remove(dir: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || confine::remove_tree(&dir))
        .await
        .map_err(|e| Error::Internal(format!("delete folder: {e}")))?
        .map_err(|e| Error::Internal(format!("delete folder: {e}")))
}

/// Delete what a transfer that did not end well left in a private git folder:
/// half written packs, and `name`, a whole one that is of no use.
async fn drop_half_packs(git: &Path, name: Option<&str>) {
    let dir = git.join("objects/pack");
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return;
    };
    while let Ok(Some(e)) = entries.next_entry().await {
        let file = e.file_name().to_string_lossy().into_owned();
        let useless = name.is_some_and(|n| file.starts_with(&format!("pack-{n}.")));
        if useless || file.starts_with("tmp_") {
            let _ = tokio::fs::remove_file(dir.join(file)).await;
        }
    }
}

fn cancelled(stop: &watch::Receiver<Option<String>>) -> End {
    End {
        state: RunState::Cancelled,
        exit: None,
        error: stop.borrow().clone().filter(|w| !w.is_empty()),
    }
}

/// The same command inside a sandbox.
fn wrapped(
    plain: tokio::process::Command,
    policy: &otto_sandbox::SandboxPolicy,
) -> tokio::process::Command {
    let plain = plain.as_std();
    let args: Vec<String> = plain
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (program, args) = policy.wrap(&plain.get_program().to_string_lossy(), &args);
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).kill_on_drop(true);
    for (k, v) in plain.get_envs() {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        };
    }
    cmd
}

#[allow(clippy::disallowed_methods)] // one short listing, or on the blocking pool
pub(crate) fn sub_folders(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    out.sort();
    out
}

/// Up to [`PIECE`] bytes of a file from `offset`. No file yet = nothing yet.
pub async fn read_piece(path: &Path, offset: u64) -> Result<Vec<u8>> {
    let io = |e: std::io::Error| Error::Internal(format!("read output: {e}"));
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(e)),
    };
    file.seek(std::io::SeekFrom::Start(offset))
        .await
        .map_err(io)?;
    let mut out = Vec::new();
    file.take(PIECE).read_to_end(&mut out).await.map_err(io)?;
    Ok(out)
}

pub fn check_command(command: &str) -> Result<()> {
    if command.trim().is_empty() {
        return Err(Error::Invalid("enter a command".into()));
    }
    if command.len() > MAX_COMMAND || command.contains('\0') {
        return Err(Error::Invalid(
            "the command is too long: put it in a script of the repository".into(),
        ));
    }
    Ok(())
}

/// A name another computer gave itself, safe to show in one line.
pub fn clean_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|c| {
            !c.is_control()
                // Characters that turn the direction of the text around them.
                && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(64)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Unnamed computer".into()
    } else {
        name.into()
    }
}

pub fn cores() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}
