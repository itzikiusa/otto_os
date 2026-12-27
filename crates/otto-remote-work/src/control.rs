//! Runs on other computers, from the Mac that sends them.
//!
//! One rule decides everything here: a command is handed over at most once.
//! `submitted` is written before the request leaves. From then on Otto only
//! asks how the run is doing; when that cannot be known, the run is `lost`, and
//! a person decides whether to run it again.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use otto_core::auth::BoxFuture;
use otto_core::secrets::{get_async, SecretStore};
use otto_core::supervise::spawn_boxed;
use otto_core::{new_id, Error, Id, Result};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::confine;
use crate::ident::merge_addresses;
use crate::remote::{Answer, Fail, Remote};
use crate::screen::path_to;
use crate::send;
use crate::store::{now, ComputerRow, RunRow, Store};
use crate::types::{
    Computer, ComputerState, FolderKind, HostFolder, NetPath, Outline, OutputPiece, ResultFile,
    Run, RunState, SendPreview, StartRun, StatusAnswer, SubmitJob, WorkerStatus,
};
use crate::worker::{check_command, read_piece, sub_folders, MAX_OUTPUT};
use crate::{said, Host};

/// The files on their way, in the folder of their run.
const PACK: &str = "pack";
/// Names shown in a preview.
const PREVIEW_FILES: usize = 500;
const PREVIEW_SKIPPED: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wish {
    Go,
    Cancel,
    /// Stop waiting for a computer that does not answer.
    GiveUp,
}

/// A run that goes on.
struct Live {
    wish: watch::Sender<Wish>,
    since: Option<String>,
    /// Output that arrived here; the row learns it when the state changes.
    output: u64,
}

pub struct Control {
    store: Store,
    data_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    host: Arc<dyn Host>,
    live: Mutex<HashMap<Id, Live>>,
    /// One snapshot at a time: two would write one index.
    pub(crate) snapshots: tokio::sync::Mutex<()>,
    /// Snapshot folders a run reads now; they are not deleted.
    reading: Mutex<Vec<String>>,
}

/// Keeps a snapshot folder while it lives.
struct Reading<'a>(&'a Control, String);

impl<'a> Reading<'a> {
    fn new(control: &'a Control, repo: &str) -> Self {
        control.reading().push(repo.to_string());
        Self(control, repo.to_string())
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut all = self.0.reading();
        if let Some(at) = all.iter().position(|r| *r == self.1) {
            all.swap_remove(at);
        }
    }
}

/// The name of a snapshot, in its folder: where the repository is.
const SOURCE: &str = "otto-source";

/// Why a run ended without an exit code.
struct Stop(RunState, String);

fn failed(e: Error) -> Stop {
    Stop(RunState::Failed, said(&e))
}

/// How full a computer is: waiting and running commands first, then its load.
fn fullness(s: &WorkerStatus) -> f64 {
    let slots = f64::from(s.running + s.queued) / f64::from(s.max_jobs.max(1));
    let load = s.load.load1.unwrap_or(0.0) / f64::from(s.load.cores.max(1));
    slots + load
}

impl Control {
    pub fn new(
        store: Store,
        data_dir: PathBuf,
        secrets: Arc<dyn SecretStore>,
        host: Arc<dyn Host>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            data_dir,
            secrets,
            host,
            live: Mutex::default(),
            snapshots: tokio::sync::Mutex::default(),
            reading: Mutex::default(),
        })
    }

    fn reading(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.reading.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot_root(&self) -> PathBuf {
        self.data_dir.join("remote-work/snapshots")
    }

    // ---- disk ---------------------------------------------------------------

    /// The snapshots of this Mac's own repositories, with their sizes.
    pub async fn disk(&self) -> Result<Vec<HostFolder>> {
        let (root, reading) = (self.snapshot_root(), self.reading().clone());
        tokio::task::spawn_blocking(move || {
            sub_folders(&root)
                .into_iter()
                .map(|repo_key| {
                    let dir = root.join(&repo_key);
                    let source = std::fs::read_to_string(dir.join(SOURCE)).unwrap_or_default();
                    HostFolder {
                        kind: FolderKind::Snapshot,
                        client_id: String::new(),
                        client_name: String::new(),
                        repo_name: source.rsplit('/').next().unwrap_or_default().into(),
                        bytes: confine::dir_bytes(&dir),
                        in_use: reading.contains(&repo_key),
                        repo_key,
                    }
                })
                .collect()
        })
        .await
        .map_err(|e| Error::Internal(format!("measure folders: {e}")))
    }

    /// Delete one snapshot, or all no run reads. The next run sends all files.
    pub async fn clean(&self, one: Option<&str>) -> Result<()> {
        if let Some(repo) = one {
            confine::check_hex(repo, &[64])?;
        }
        // No run starts to read one while this is held.
        let _none = self.snapshots.lock().await;
        for repo in sub_folders(&self.snapshot_root()) {
            if one.is_some_and(|o| o != repo) {
                continue;
            }
            if self.reading().contains(&repo) {
                if one.is_some() {
                    return Err(Error::Conflict("a run sends from this folder now".into()));
                }
                continue;
            }
            let dir = self.snapshot_root().join(&repo);
            tokio::task::spawn_blocking(move || confine::remove_tree(&dir))
                .await
                .map_err(|e| Error::Internal(format!("delete folder: {e}")))?
                .map_err(|e| Error::Internal(format!("delete folder: {e}")))?;
        }
        Ok(())
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<Id, Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run_dir(&self, id: &str) -> PathBuf {
        self.data_dir.join("remote-work/runs").join(id)
    }

    // ---- computers ----------------------------------------------------------

    pub async fn remote(&self, c: &ComputerRow) -> Result<Remote> {
        let token = get_async(&self.secrets, &c.token_ref)
            .await?
            .ok_or_else(|| {
                Error::Conflict(format!(
                    "the key for {} is not in the Keychain: remove it and pair it again",
                    c.name
                ))
            })?;
        Remote::of(c, &self.store, token)
    }

    async fn ask_status(&self, c: &ComputerRow) -> Answer<(StatusAnswer, Option<NetPath>)> {
        let remote = self
            .remote(c)
            .await
            .map_err(|e| Fail::Said(401, said(&e)))?;
        let (status, from) = remote.status().await?;
        self.store.computer_seen(&c.id).await;
        if let Some(told) = &status.addresses {
            self.keep_addresses(&c.id, told).await;
        }
        let path = match from {
            Some(at) => path_to(self.host.as_ref(), at.ip()).await,
            None => None,
        };
        Ok((status, path))
    }

    /// It moves, and this Mac does too: know all its addresses before that.
    async fn keep_addresses(&self, id: &str, told: &[String]) {
        // Read again: the answer took a while, and used one of them.
        let Ok(Some(c)) = self.store.computer(id).await else {
            return;
        };
        let had = c.others();
        let next = merge_addresses(&c.address, c.last_address.as_deref(), &had, told);
        if next != had {
            if let Err(e) = self.store.set_addresses(id, &next).await {
                tracing::warn!(error = %e, "remote work: could not keep the addresses");
            }
        }
    }

    /// The paired computers, each asked now.
    pub async fn computers(&self) -> Result<Vec<Computer>> {
        let rows = self.store.computers().await?;
        let asked = futures_util::future::join_all(rows.iter().map(|c| self.ask_status(c))).await;
        let mut out: Vec<Computer> = rows
            .into_iter()
            .zip(asked)
            .map(|(c, answer)| {
                let detail = answer.as_ref().err().map(|f| f.text(&c.name));
                let state = match &answer {
                    Ok(_) => ComputerState::Online,
                    Err(Fail::Identity) => ComputerState::IdentityChanged,
                    Err(f) if f.refused() => ComputerState::Refused,
                    Err(_) => ComputerState::Offline,
                };
                let (status, path) = answer.ok().unzip();
                let (work, control) = status.map(|s| (s.work, s.control)).unzip();
                let mut addresses = c.others();
                addresses.insert(0, c.address.clone());
                Computer {
                    addresses,
                    id: c.id,
                    name: c.name,
                    address: c.address,
                    fingerprint: c.cert_pin,
                    created_at: c.created_at,
                    last_seen_at: c.last_seen_at,
                    state,
                    detail,
                    status: work,
                    least_busy: false,
                    control: control.flatten(),
                    path: path.flatten(),
                }
            })
            .collect();
        let best = out
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.status.as_ref().map(|s| (i, s)))
            // This Mac may control it, not run commands there.
            .filter(|(_, s)| s.max_jobs > 0)
            .map(|(i, s)| (i, fullness(s)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        if let Some(i) = best {
            out[i].least_busy = true;
        }
        Ok(out)
    }

    async fn least_busy(&self) -> Result<ComputerRow> {
        let all = self.computers().await?;
        if all.is_empty() {
            return Err(Error::Conflict(
                "no other Mac is paired: add one in Settings > Remote computers".into(),
            ));
        }
        let why: Vec<String> = all.iter().filter_map(|c| c.detail.clone()).collect();
        let id = all
            .into_iter()
            .find(|c| c.least_busy)
            .map(|c| c.id)
            .ok_or_else(|| {
                Error::Upstream(if why.is_empty() {
                    "none of your other Macs lets this one run commands: allow it there, in \
                     Settings > Remote computers"
                        .into()
                } else {
                    why.join("; ")
                })
            })?;
        self.store
            .computer(&id)
            .await?
            .ok_or_else(|| Error::NotFound("the computer was removed".into()))
    }

    // ---- what is sent ---------------------------------------------------------

    /// Folders that are never sent: Otto's own data.
    async fn select(&self, folder: &str) -> Result<send::Selection> {
        let folder = expand(folder, &self.host.home())?;
        let sel = send::select(&folder).await?;
        let data = self
            .data_dir
            .canonicalize()
            .unwrap_or(self.data_dir.clone());
        if sel.root.starts_with(&data) || data.starts_with(&sel.root) {
            return Err(Error::Invalid(
                "this folder holds Otto's own data and is not sent".into(),
            ));
        }
        Ok(sel)
    }

    pub async fn preview(&self, folder: &str) -> Result<SendPreview> {
        let mut sel = self.select(folder).await?;
        let (file_count, skipped_count) = (sel.files.len() as u64, sel.skipped.len() as u64);
        sel.files.truncate(PREVIEW_FILES);
        sel.skipped.truncate(PREVIEW_SKIPPED);
        Ok(SendPreview {
            repo_name: sel.repo_name(),
            root: sel.root.to_string_lossy().into_owned(),
            subdir: sel.subdir,
            file_count,
            total_bytes: sel.bytes,
            files: sel.files,
            skipped: sel.skipped,
            skipped_count,
        })
    }

    pub async fn outline(&self, folder: &str) -> Result<Outline> {
        let sel = self.select(folder).await?;
        Ok(Outline {
            root: sel.root.to_string_lossy().into_owned(),
            file_count: sel.files.len() as u64,
            total_bytes: sel.bytes,
            subdir: sel.subdir,
        })
    }

    // ---- runs -------------------------------------------------------------------

    pub async fn start(self: &Arc<Self>, user: &str, req: StartRun) -> Result<Run> {
        check_command(&req.command)?;
        let results = confine::result_names(&req.results)?;
        let folder = expand(&req.folder, &self.host.home())?;
        if !tokio::fs::metadata(&folder).await.is_ok_and(|m| m.is_dir()) {
            return Err(Error::Invalid(format!(
                "{} is not a folder",
                folder.display()
            )));
        }
        let computers = self.store.computers().await?;
        if computers.is_empty() {
            return Err(Error::Conflict(
                "no other Mac is paired: add one in Settings > Remote computers".into(),
            ));
        }
        let chosen = match req
            .computer
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            None => None,
            Some(want) => {
                let named: Vec<&ComputerRow> = computers
                    .iter()
                    .filter(|c| c.id == want || c.name.eq_ignore_ascii_case(want))
                    .collect();
                match named[..] {
                    [one] => Some(one.clone()),
                    [] => {
                        return Err(Error::NotFound(format!(
                            "no paired computer is named '{want}'"
                        )))
                    }
                    _ => {
                        return Err(Error::Invalid(format!(
                            "several computers are named '{want}': use its id"
                        )))
                    }
                }
            }
        };
        let row = RunRow {
            id: new_id(),
            user_id: user.to_string(),
            by_agent: req.by_agent,
            computer_id: chosen.as_ref().map(|c| c.id.clone()),
            computer_name: chosen.map(|c| c.name).unwrap_or_default(),
            repo_name: folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folder: folder.to_string_lossy().into_owned(),
            command: req.command,
            results_json: serde_json::to_string(&results).unwrap_or_default(),
            state: RunState::Preparing.as_str().into(),
            submitted: false,
            exit_code: None,
            error: None,
            sent_files: 0,
            sent_bytes: 0,
            transfer_bytes: 0,
            output_bytes: 0,
            files_json: "[]".into(),
            created_at: now(),
            started_at: None,
            finished_at: None,
        };
        self.store.add_run(&row).await?;
        self.launch(row.clone(), req.repository);
        Ok(self.view(row))
    }

    fn view(&self, r: RunRow) -> Run {
        let live = self.live();
        let l = live.get(&r.id);
        Run {
            reconnecting_since: l.and_then(|l| l.since.clone()),
            cancelling: l.is_some_and(|l| *l.wish.borrow() != Wish::Go),
            id: r.id,
            by_agent: r.by_agent,
            computer_id: r.computer_id,
            computer_name: r.computer_name,
            folder: r.folder,
            repo_name: r.repo_name,
            command: r.command,
            results: serde_json::from_str(&r.results_json).unwrap_or_default(),
            state: RunState::parse(&r.state),
            exit_code: r.exit_code,
            error: r.error,
            sent_files: r.sent_files as u64,
            sent_bytes: r.sent_bytes as u64,
            transfer_bytes: r.transfer_bytes as u64,
            output_bytes: l.map_or(0, |l| l.output).max(r.output_bytes as u64),
            files: serde_json::from_str(&r.files_json).unwrap_or_default(),
            created_at: r.created_at,
            started_at: r.started_at,
            finished_at: r.finished_at,
        }
    }

    pub async fn runs(&self, limit: u32) -> Result<Vec<Run>> {
        let rows = self.store.runs(limit).await?;
        Ok(rows.into_iter().map(|r| self.view(r)).collect())
    }

    async fn row(&self, id: &str) -> Result<RunRow> {
        self.store
            .run(id)
            .await?
            .ok_or_else(|| Error::NotFound("there is no such run".into()))
    }

    pub async fn run(&self, id: &str) -> Result<Run> {
        Ok(self.view(self.row(id).await?))
    }

    pub async fn output(
        &self,
        id: &str,
        offset: u64,
        known: Option<&str>,
        wait: Duration,
    ) -> Result<OutputPiece> {
        let until = tokio::time::Instant::now() + wait.min(Duration::from_secs(25));
        let path = self.run_dir(id).join("output");
        loop {
            let run = self.run(id).await?;
            let bytes = read_piece(&path, offset).await?;
            let total = tokio::fs::metadata(&path).await.map_or(0, |m| m.len());
            let last = run.state.ended() && offset + bytes.len() as u64 >= total;
            let end = whole_text(&bytes, last);
            let news =
                end > 0 || run.state.ended() || known.is_some_and(|k| k != run.state.as_str());
            if news || tokio::time::Instant::now() >= until {
                return Ok(OutputPiece {
                    offset,
                    next: offset + end as u64,
                    total,
                    data: String::from_utf8_lossy(&bytes[..end]).into_owned(),
                    run,
                });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// The path and the name of a file a run brought back.
    pub async fn result(&self, id: &str, n: usize) -> Result<(PathBuf, ResultFile)> {
        let run = self.run(id).await?;
        let file = run
            .files
            .into_iter()
            .nth(n)
            .ok_or_else(|| Error::NotFound("there is no such result file".into()))?;
        Ok((self.run_dir(id).join("results").join(n.to_string()), file))
    }

    pub async fn cancel(&self, id: &str, give_up: bool) -> Result<Run> {
        let row = self.row(id).await?;
        if let Some(l) = self.live().get(id) {
            // Giving up is for a computer that does not answer.
            let wish = if give_up && l.since.is_some() {
                Wish::GiveUp
            } else {
                Wish::Cancel
            };
            l.wish.send_if_modified(|w| {
                let change = *w != Wish::GiveUp && *w != wish;
                if change {
                    *w = wish;
                }
                change
            });
        }
        self.host.changed();
        Ok(self.view(row))
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        let row = self.row(id).await?;
        if !RunState::parse(&row.state).ended() {
            return Err(Error::Conflict("this run goes on: cancel it first".into()));
        }
        self.store.remove_run(id).await?;
        self.forget(&[id.to_string()]).await;
        self.host.changed();
        Ok(())
    }

    pub async fn forget(&self, ids: &[Id]) {
        for id in ids {
            let _ = tokio::fs::remove_dir_all(self.run_dir(id)).await;
        }
    }

    /// Runs of one computer that go on (it cannot be removed under them).
    pub async fn open_on(&self, computer: &str) -> Result<usize> {
        Ok(self
            .store
            .open_runs()
            .await?
            .iter()
            .filter(|r| r.computer_id.as_deref() == Some(computer))
            .count())
    }

    /// After a start of Otto: runs that were handed over are followed again;
    /// the others never started, and are not started now.
    pub async fn resume(self: &Arc<Self>) -> Result<()> {
        for mut row in self.store.open_runs().await? {
            // As large as the project, and of no use to anyone now.
            let _ = tokio::fs::remove_file(self.run_dir(&row.id).join(PACK)).await;
            if row.submitted {
                self.launch(row, None);
            } else {
                row.state = RunState::Failed.as_str().into();
                row.error =
                    Some("Otto was restarted before the command was sent. It did not run".into());
                row.finished_at = Some(now());
                self.store.save_run(&row).await?;
            }
        }
        Ok(())
    }

    /// `root`: the only repository this run may send, when one was named.
    fn launch(self: &Arc<Self>, row: RunRow, root: Option<String>) {
        let (wish, rx) = watch::channel(Wish::Go);
        self.live().insert(
            row.id.clone(),
            Live {
                wish,
                since: None,
                output: 0,
            },
        );
        spawn_boxed(self.clone().drive(row, root, rx));
    }

    fn drive(
        self: Arc<Self>,
        mut row: RunRow,
        root: Option<String>,
        wish: watch::Receiver<Wish>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.host.changed();
            let end = Drive {
                control: &self,
                row: &mut row,
                root,
                wish,
            }
            .go()
            .await;
            if let Err(Stop(state, why)) = end {
                row.state = state.as_str().into();
                row.error = Some(why).filter(|w| !w.is_empty());
            }
            if row.finished_at.is_none() {
                row.finished_at = Some(now());
            }
            if let Err(e) = self.store.save_run(&row).await {
                tracing::error!(error = %e, run = row.id, "remote work: could not record an end");
            }
            self.live().remove(&row.id);
            self.host.changed();
        })
    }

    fn set_output(&self, id: &str, bytes: u64) {
        if let Some(l) = self.live().get_mut(id) {
            l.output = bytes;
        }
    }

    fn set_since(&self, id: &str, since: Option<String>) {
        let changed = self.live().get_mut(id).is_some_and(|l| {
            let changed = l.since.is_some() != since.is_some();
            if changed {
                l.since = since;
            }
            changed
        });
        if changed {
            self.host.changed();
        }
    }
}

/// One run on its way.
struct Drive<'a> {
    control: &'a Arc<Control>,
    row: &'a mut RunRow,
    /// The only repository this run may send, when one was named.
    root: Option<String>,
    wish: watch::Receiver<Wish>,
}

impl Drive<'_> {
    async fn save(&mut self, state: RunState) -> std::result::Result<(), Stop> {
        self.row.state = state.as_str().into();
        self.control
            .store
            .save_run(self.row)
            .await
            .map_err(failed)?;
        self.control.host.changed();
        Ok(())
    }

    fn check_wish(&self) -> std::result::Result<(), Stop> {
        if *self.wish.borrow() == Wish::Go {
            Ok(())
        } else {
            Err(Stop(RunState::Cancelled, String::new()))
        }
    }

    /// `work`, unless the person cancels first: git, started by it, ends too.
    async fn unless_cancelled<T>(
        &self,
        work: impl Future<Output = Result<T>>,
    ) -> std::result::Result<T, Stop> {
        let mut wish = self.wish.clone();
        tokio::select! {
            r = work => r.map_err(failed),
            _ = wish.wait_for(|w| *w != Wish::Go) => {
                Err(Stop(RunState::Cancelled, String::new()))
            }
        }
    }

    async fn go(&mut self) -> std::result::Result<(), Stop> {
        let dir = self.control.run_dir(&self.row.id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| failed(Error::Internal(format!("run folder: {e}"))))?;
        let (computer, remote) = if self.row.submitted {
            let id = self.row.computer_id.clone().unwrap_or_default();
            let found = self.control.store.computer(&id).await.map_err(failed)?;
            let Some(c) = found else {
                return Err(Stop(
                    RunState::Lost,
                    format!(
                        "{} was removed while the command ran there",
                        self.row.computer_name
                    ),
                ));
            };
            let remote = self.control.remote(&c).await.map_err(failed)?;
            (c, remote)
        } else {
            self.hand_over(&dir).await?
        };
        self.follow(&dir, &computer, &remote).await
    }

    /// Snapshot, choose, send, submit: up to the moment the other Mac has it.
    async fn hand_over(&mut self, dir: &Path) -> std::result::Result<(ComputerRow, Remote), Stop> {
        let control = self.control.clone();
        let sel = self
            .unless_cancelled(control.select(&self.row.folder))
            .await?;
        // An agent can make a repository of a folder above between a person's
        // yes and now: this is the list that is sent, so it is checked here.
        if let Some(root) = self.root.as_ref().filter(|r| Path::new(r) != sel.root) {
            return Err(failed(Error::Conflict(format!(
                "this folder belongs to {} now, not to {root}. Nothing was sent",
                sel.root.display()
            ))));
        }
        self.row.repo_name = sel.repo_name();
        self.row.sent_files = sel.files.len() as i64;
        self.row.sent_bytes = sel.bytes as i64;
        let repo = confine::repo_key(&sel.root);
        let git = control.snapshot_root().join(&repo);
        let (commit, _reading) = self
            .unless_cancelled(async {
                let _one = control.snapshots.lock().await;
                let reading = Reading::new(&control, &repo);
                let commit = send::snapshot(&git, &sel).await?;
                let name = sel.root.to_string_lossy();
                let _ = tokio::fs::write(git.join(SOURCE), name.as_bytes()).await;
                Ok((commit, reading))
            })
            .await?;

        let chosen = match &self.row.computer_id {
            Some(id) => control
                .store
                .computer(id)
                .await
                .map_err(failed)?
                .ok_or_else(|| failed(Error::NotFound("the computer was removed".into())))?,
            None => control.least_busy().await.map_err(failed)?,
        };
        self.row.computer_id = Some(chosen.id.clone());
        self.row.computer_name = chosen.name.clone();
        self.save(RunState::Sending).await?;
        let remote = control.remote(&chosen).await.map_err(failed)?;
        let say = |f: Fail| failed(f.error(&chosen.name));

        let have = remote.head(&repo).await.map_err(say)?;
        if have.as_deref() != Some(commit.as_str()) {
            self.send(&remote, &git, &repo, &commit, have.as_deref(), dir)
                .await
                .map_err(|e| e.unwrap_or_else(say))?;
        }
        let job = SubmitJob {
            id: self.row.id.clone(),
            repo: repo.clone(),
            repo_name: self.row.repo_name.clone(),
            subdir: sel.subdir.clone(),
            commit: commit.clone(),
            command: self.row.command.clone(),
            results: serde_json::from_str(&self.row.results_json).unwrap_or_default(),
        };
        self.check_wish()?;
        // On the disk before the request leaves: after a crash here, Otto asks
        // about the run, and does not send it again.
        self.row.submitted = true;
        self.save(RunState::Queued).await?;
        let mut answer = remote.submit(&job).await;
        if matches!(answer, Err(Fail::Said(404, _))) {
            // An answer, and it says no job was made: the files were cleaned
            // there meanwhile. All of them again, and the same id.
            self.send(&remote, &git, &repo, &commit, None, dir)
                .await
                .map_err(|e| e.unwrap_or_else(say))?;
            answer = remote.submit(&job).await;
        }
        match answer {
            // A broken connection says nothing: `follow` asks by the id.
            Ok(_) | Err(Fail::Broken(_)) => Ok((chosen, remote)),
            Err(f) => {
                self.row.submitted = false;
                Err(failed(f.error(&chosen.name)))
            }
        }
    }

    /// Pack and send. A cancel ends the transfer.
    async fn send(
        &mut self,
        remote: &Remote,
        git: &Path,
        repo: &str,
        commit: &str,
        have: Option<&str>,
        dir: &Path,
    ) -> std::result::Result<(), SendStop> {
        let file = dir.join(PACK);
        let sent = self.send_file(remote, git, repo, commit, have, &file).await;
        // However it ended: it is as large as the project.
        let _ = tokio::fs::remove_file(&file).await;
        sent
    }

    async fn send_file(
        &mut self,
        remote: &Remote,
        git: &Path,
        repo: &str,
        commit: &str,
        have: Option<&str>,
        file: &Path,
    ) -> std::result::Result<(), SendStop> {
        let bytes = self
            .unless_cancelled(send::pack(git, commit, have, file))
            .await
            .map_err(SendStop::Stop)?;
        self.row.transfer_bytes += bytes as i64;
        let mut wish = self.wish.clone();
        tokio::select! {
            r = remote.send_pack(repo, commit, file) => r.map_err(SendStop::Fail),
            _ = wish.wait_for(|w| *w != Wish::Go) => {
                Err(SendStop::Stop(Stop(RunState::Cancelled, String::new())))
            }
        }
    }

    /// Read the run until it has ended, however long the way there takes.
    async fn follow(
        &mut self,
        dir: &Path,
        computer: &ComputerRow,
        remote: &Remote,
    ) -> std::result::Result<(), Stop> {
        let name = &computer.name;
        let disk = |e: std::io::Error| failed(Error::Internal(format!("write output: {e}")));
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("output"))
            .await
            .map_err(disk)?;
        let mut offset = out.metadata().await.map_err(disk)?.len();
        let mut known = String::new();
        let mut seen = false;
        let mut told_cancel = false;
        let mut pause = Duration::from_secs(1);
        let end = loop {
            let want = *self.wish.borrow();
            if want == Wish::GiveUp {
                return Err(Stop(
                    RunState::Lost,
                    format!("Otto stopped waiting for {name}. The command may still run there"),
                ));
            }
            let id = self.row.id.clone();
            let answer = if want == Wish::Cancel && !told_cancel {
                let r = remote.cancel(&id).await;
                told_cancel = r.is_ok();
                match r {
                    Ok(_) => remote.output(&id, offset, &known).await,
                    Err(f) => Err(f),
                }
            } else {
                let mut wish = self.wish.clone();
                tokio::select! {
                    r = remote.output(&id, offset, &known) => r,
                    // A new wish does not wait for the long question.
                    _ = wish.wait_for(|w| *w != want) => continue,
                }
            };
            match answer {
                Ok(piece) => {
                    self.control.set_since(&id, None);
                    seen = true;
                    pause = Duration::from_secs(1);
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(&piece.data)
                        .map_err(|_| {
                            failed(Error::Upstream(format!("{name}: unreadable output")))
                        })?;
                    offset += bytes.len() as u64;
                    if offset > MAX_OUTPUT + 1024 * 1024 {
                        return Err(Stop(
                            RunState::Failed,
                            format!("{name} sent more output than a run may have"),
                        ));
                    }
                    out.write_all(&bytes).await.map_err(disk)?;
                    out.flush().await.map_err(disk)?;
                    let state = piece.job.state;
                    if state.ended() && offset >= piece.job.output_bytes {
                        break piece.job;
                    }
                    if state.ended() && bytes.is_empty() {
                        // It says there is more and has nothing: deleted there.
                        let mut job = piece.job;
                        job.error = job
                            .error
                            .or_else(|| Some(format!("the rest of the output is not on {name}")));
                        break job;
                    }
                    self.row.output_bytes = offset as i64;
                    self.control.set_output(&id, offset);
                    if known != state.as_str() {
                        known = state.as_str().into();
                        if !state.ended() {
                            self.row.started_at = piece.job.started_at.clone();
                            self.save(state).await?;
                        }
                    }
                }
                Err(Fail::Said(404, _)) => {
                    let why = if seen || self.row.started_at.is_some() {
                        format!("{name} has no record of this run any more. It was not run again")
                    } else {
                        format!(
                            "the connection broke while the command was sent, and {name} has no \
                             record of it. It was not sent again"
                        )
                    };
                    return Err(Stop(RunState::Lost, why));
                }
                Err(f) if f.refused() => {
                    return Err(Stop(
                        RunState::Lost,
                        format!("{}. How the command ended is not known", f.text(name)),
                    ));
                }
                Err(_) => {
                    // Sleep, another network, a restart there: the run goes on
                    // without this Mac. Ask again, for as long as it takes.
                    self.control.set_since(&id, Some(now()));
                    let mut wish = self.wish.clone();
                    tokio::select! {
                        _ = tokio::time::sleep(pause) => {}
                        _ = wish.wait_for(|w| *w != want) => {}
                    }
                    pause = (pause * 2).min(Duration::from_secs(30));
                }
            }
        };
        self.row.output_bytes = offset as i64;
        self.row.started_at = end.started_at.clone();
        self.row.finished_at = end.finished_at.clone();
        self.row.exit_code = end.exit_code;
        self.row.error = end.error.clone();
        if end.state == RunState::Done && !end.files.is_empty() {
            self.save(RunState::Collecting).await?;
            if let Err(why) = self.bring_back(dir, computer, remote, &end.files).await {
                self.row.error = Some(why);
            }
        }
        self.row.state = end.state.as_str().into();
        Ok(())
    }

    /// The named result files, each checked against its hash. They stay in
    /// Otto's folder: the repository here is not written.
    async fn bring_back(
        &mut self,
        dir: &Path,
        computer: &ComputerRow,
        remote: &Remote,
        files: &[ResultFile],
    ) -> std::result::Result<(), String> {
        let name = &computer.name;
        // The numbers are the other side's: a sum that does not fit is too much.
        let total = files.iter().try_fold(0u64, |n, f| n.checked_add(f.bytes));
        if files.len() > confine::MAX_RESULT_FILES
            || total.is_none_or(|t| t > confine::MAX_RESULT_BYTES)
        {
            return Err(format!(
                "{name} announced more result files than a run may bring back"
            ));
        }
        let dest = dir.join("results");
        tokio::fs::create_dir_all(&dest)
            .await
            .map_err(|e| format!("result folder: {e}"))?;
        let mut kept = Vec::new();
        for (n, f) in files.iter().enumerate() {
            let path = confine::relative(&f.path).map_err(|e| said(&e))?;
            let to = dest.join(n.to_string());
            let mut pause = Duration::from_secs(1);
            let mut wish = self.wish.clone();
            loop {
                // A file can be 2 GB on a slow line: a cancel does not wait.
                let answer = tokio::select! {
                    r = remote.result(&self.row.id, n, f.bytes, &to) => Some(r),
                    _ = wish.wait_for(|w| *w != Wish::Go) => None,
                };
                match answer {
                    Some(Ok(())) => break,
                    Some(Err(Fail::Broken(_))) => {
                        self.control.set_since(&self.row.id, Some(now()));
                        tokio::select! {
                            _ = tokio::time::sleep(pause) => {}
                            _ = wish.wait_for(|w| *w != Wish::Go) => {}
                        }
                        pause = (pause * 2).min(Duration::from_secs(30));
                    }
                    Some(Err(e)) => {
                        return Err(format!("{path} did not come back: {}", e.text(name)))
                    }
                    None => {
                        let _ = tokio::fs::remove_file(&to).await;
                        return Err(format!("{path} did not come back: you cancelled"));
                    }
                }
            }
            self.control.set_since(&self.row.id, None);
            let check = to.clone();
            let hash = tokio::task::spawn_blocking(move || confine::hash_file(&check))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
            if hash != f.sha256 {
                let _ = tokio::fs::remove_file(&to).await;
                return Err(format!("{path} arrived damaged"));
            }
            kept.push(ResultFile { path, ..f.clone() });
            self.row.files_json = serde_json::to_string(&kept).unwrap_or_default();
        }
        Ok(())
    }
}

enum SendStop {
    Stop(Stop),
    Fail(Fail),
}

impl SendStop {
    fn unwrap_or_else(self, say: impl FnOnce(Fail) -> Stop) -> Stop {
        match self {
            Self::Stop(s) => s,
            Self::Fail(f) => say(f),
        }
    }
}

/// `~/x` and absolute paths.
fn expand(raw: &str, home: &Path) -> Result<PathBuf> {
    let raw = raw.trim();
    let path = match raw.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if raw == "~" => home.to_path_buf(),
        None => PathBuf::from(raw),
    };
    if path.is_absolute() && !raw.contains('\0') {
        Ok(path)
    } else {
        Err(Error::Invalid("choose a folder by its full path".into()))
    }
}

/// How many bytes to give out so that no character is cut in two. At the very
/// end everything goes.
fn whole_text(bytes: &[u8], last: bool) -> usize {
    if last {
        return bytes.len();
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        // Bytes that are no text at all are shown as they are.
        Err(e) if e.error_len().is_some() => bytes.len(),
        Err(e) => e.valid_up_to(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Load;

    fn status(running: u32, queued: u32, max: u32, load: f64) -> WorkerStatus {
        WorkerStatus {
            running,
            queued,
            max_jobs: max,
            load: Load {
                cores: 10,
                load1: Some(load),
                ..Load::default()
            },
            ..WorkerStatus::default()
        }
    }

    #[test]
    fn a_free_computer_is_less_busy_than_a_loaded_or_full_one() {
        assert!(fullness(&status(0, 0, 1, 2.0)) < fullness(&status(0, 0, 1, 9.0)));
        assert!(fullness(&status(0, 0, 1, 9.0)) < fullness(&status(1, 0, 1, 0.5)));
        assert!(fullness(&status(1, 0, 4, 1.0)) < fullness(&status(1, 0, 1, 1.0)));
    }

    #[test]
    fn output_is_cut_between_characters() {
        let text = "aé".as_bytes();
        assert_eq!(whole_text(text, false), 3);
        assert_eq!(whole_text(&text[..2], false), 1);
        assert_eq!(whole_text(&text[..2], true), 2);
        assert_eq!(whole_text(&[b'a', 0xff, b'b'], false), 3);
    }

    #[test]
    fn folders_are_full_paths() {
        let home = Path::new("/Users/x");
        assert_eq!(expand("~/a", home).unwrap(), Path::new("/Users/x/a"));
        assert_eq!(expand(" /b ", home).unwrap(), Path::new("/b"));
        assert!(expand("c", home).is_err());
        assert!(expand("", home).is_err());
    }
}
