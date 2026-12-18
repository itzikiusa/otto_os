//! A GitHub Actions job's log through the Jenkins log engine
//! (`otto_jenkins::joblog`): the same outline model, detectors, reads, disk
//! cache layout and routes — only the front end is GitHub's.
//!
//! GitHub serves a job's log once the job has finished, as one plain-text
//! file. It is downloaded once (BOM dropped, CRLF made LF) into
//! `<data_dir>/gha-logs/<connection>/<fnv64(repo)>-<job id>.log` while
//! [`GhParser`] turns it into an outline: stage 0 is the job, each step a
//! stage (found by its `##[group]Run …` header and its start / end times
//! against each line's timestamp), and inside a step `##[group]` blocks
//! (`Run …` groups are `shell` blocks that keep the step's output) and
//! plain runs of lines. Every line lands in exactly one leaf block, in order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use otto_core::domain::User;
use otto_core::{Error, Id};
use otto_jenkins::http::ApiResult;
use otto_jenkins::joblog::parse::{clip, level, split_ts, strip_ansi, Level};
use otto_jenkins::joblog::routes::{LogSource, Snap};
use otto_jenkins::joblog::{
    cache, Block, BlockStatus, Kind, Outline, Pos, Stage, StageKind, StageStatus, CHECKPOINT,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::runs::{self, ms};
use crate::{conns, GhaCtx};

/// The cache's folder under the data dir.
pub const DIR: &str = "gha-logs";
/// Largest job log downloaded.
pub const MAX_LOG: u64 = 512 * 1024 * 1024;
/// Parsed jobs kept in memory.
const LIVE_MAX: usize = 8;
/// A log download's whole time (the API's 30 s is for JSON answers).
const DOWNLOAD_TIME: Duration = Duration::from_secs(300);

/// One step of the job, as the jobs API lists it.
#[derive(Debug, Clone)]
pub struct StepInfo {
    pub name: String,
    pub conclusion: Option<String>,
    /// Unix ms (GitHub gives whole seconds).
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl StepInfo {
    /// The steps that can have output, in order: started and not skipped.
    pub fn of(job: &runs::Job) -> Vec<StepInfo> {
        let mut steps: Vec<&runs::Step> = job
            .steps
            .iter()
            .filter(|s| s.started_at.is_some() && s.conclusion.as_deref() != Some("skipped"))
            .collect();
        steps.sort_by_key(|s| s.number);
        steps
            .into_iter()
            .map(|s| StepInfo {
                name: s.name.clone(),
                conclusion: s.conclusion.clone(),
                start: ms(s.started_at.as_deref()),
                end: ms(s.completed_at.as_deref()),
            })
            .collect()
    }

    /// Its log starts with a `##[group]Run …` header (an action or a
    /// script); the runner's own steps and post steps do not.
    fn has_run_header(&self) -> bool {
        !(self.name == "Set up job"
            || self.name == "Complete job"
            || self.name.starts_with("Post ")
            || self.name.ends_with(" containers"))
    }

    /// The first line the runner prints for a step without a `Run` header.
    fn opens_with(&self, t: &str) -> bool {
        (self.name.starts_with("Post ") && t.starts_with("Post job cleanup."))
            || (self.name == "Complete job" && t.starts_with("Cleaning up orphan processes"))
            || (self.name == "Initialize containers"
                && t.starts_with("##[group]Checking docker version"))
            || (self.name == "Stop containers" && t.starts_with("Stop and remove container:"))
    }
}

fn status_of(conclusion: Option<&str>) -> StageStatus {
    match conclusion {
        Some("failure" | "timed_out" | "startup_failure") => StageStatus::Failed,
        Some("cancelled") => StageStatus::Aborted,
        Some("skipped") => StageStatus::Skipped,
        _ => StageStatus::Success,
    }
}

/// The job's conclusion in the Jenkins words the outline's `result` uses.
pub fn result_of(conclusion: Option<&str>) -> Option<String> {
    Some(
        match conclusion? {
            "success" | "neutral" => "SUCCESS",
            "cancelled" => "ABORTED",
            "skipped" => "NOT_BUILT",
            _ => "FAILURE",
        }
        .into(),
    )
}

/// The GitHub front end: lines in, [`Outline`] out (fed line by line, so a
/// log of any size is never held whole).
pub struct GhParser {
    out: Outline,
    steps: Vec<StepInfo>,
    /// Index into `steps` of the step the lines go to.
    cur: usize,
    /// The current step printed its `Run` header.
    cur_run: bool,
    /// The outline stage of each step (made at its first line).
    stage_of: Vec<Option<u32>>,
    /// The open block, and whether it is a `##[group]` (closed by `##[endgroup]`).
    block: Option<u32>,
    group: bool,
}

fn sec(ms: i64) -> i64 {
    ms.div_euclid(1000)
}

impl GhParser {
    pub fn new(steps: Vec<StepInfo>) -> Self {
        let root = Stage {
            id: 0,
            parent: None,
            depth: 0,
            name: String::new(),
            kind: StageKind::Root,
            status: StageStatus::Running,
            lines: [0, 0],
            bytes: [0, 0],
            start_ms: None,
            end_ms: None,
            blocks: 0,
            errors: 0,
            warnings: 0,
            first_error: None,
        };
        GhParser {
            out: Outline {
                stages: vec![root],
                ..Outline::default()
            },
            stage_of: vec![None; steps.len()],
            steps,
            cur: 0,
            cur_run: false,
            block: None,
            group: false,
        }
    }

    /// Move to the step this line belongs to: the current one ended before
    /// the line's second (and the next had started), or the line opens the
    /// next one (its `Run` header, or the runner's first line of a post step).
    fn advance(&mut self, ts: Option<i64>, t: &str) {
        let run_hdr = t.starts_with("##[group]Run ");
        // A line opens one step at most: post steps in the same second all
        // start with "Post job cleanup.".
        let mut opened = false;
        while self.cur + 1 < self.steps.len() {
            let (cur, next) = (&self.steps[self.cur], &self.steps[self.cur + 1]);
            let next_started = match (ts, next.start) {
                (Some(t), Some(s)) => sec(t) >= sec(s),
                (None, _) => true,
                (Some(_), None) => false,
            };
            let cur_over = matches!((ts, cur.end), (Some(t), Some(e)) if sec(t) > sec(e));
            let opens = !opened
                && ((run_hdr && (self.cur_run || !cur.has_run_header()) && next.has_run_header())
                    || next.opens_with(t));
            if !(next_started && (cur_over || opens)) {
                break;
            }
            opened |= opens;
            self.cur += 1;
            self.cur_run = false;
            self.block = None;
            self.group = false;
        }
        if run_hdr {
            self.cur_run = true;
        }
    }

    /// The outline stage the current step's lines go to (0 without steps).
    fn stage(&mut self, n: u32, start: u64) -> u32 {
        if self.steps.is_empty() {
            return 0;
        }
        if let Some(id) = self.stage_of[self.cur] {
            return id;
        }
        let st = &self.steps[self.cur];
        let id = self.out.stages.len() as u32;
        self.out.stages.push(Stage {
            id,
            parent: Some(0),
            depth: 1,
            name: st.name.clone(),
            kind: StageKind::Stage,
            status: status_of(st.conclusion.as_deref()),
            lines: [n, n],
            bytes: [start, start],
            start_ms: st.start,
            end_ms: st.end,
            blocks: 0,
            errors: 0,
            warnings: 0,
            first_error: None,
        });
        self.stage_of[self.cur] = Some(id);
        id
    }

    fn start_block(
        &mut self,
        stage: u32,
        kind: Kind,
        title: &str,
        n: u32,
        start: u64,
        ts: Option<i64>,
    ) -> u32 {
        let id = self.out.blocks.len() as u32;
        let mut fields = std::collections::BTreeMap::new();
        if kind == Kind::Shell {
            fields.insert("command".to_string(), Value::String(clip(title)));
        }
        self.out.blocks.push(Block {
            id,
            stage,
            kind,
            title: clip(if title.is_empty() { "Output" } else { title }),
            summary: None,
            status: BlockStatus::Ok,
            lines: [n, n],
            bytes: [start, start],
            errors: 0,
            warnings: 0,
            start_ms: ts,
            duration_ms: None,
            fields,
            parent: None,
            oversize: false,
        });
        self.out.stages[stage as usize].blocks += 1;
        self.block = Some(id);
        id
    }

    /// The next line of the (LF-normalised) log, without its newline.
    pub fn line(&mut self, raw: &[u8], newline: bool) {
        let n = self.out.lines;
        let start = self.out.bytes;
        if n.is_multiple_of(CHECKPOINT) {
            self.out.checkpoints.push(start);
        }
        let end = start + raw.len() as u64 + u64::from(newline);
        self.out.lines += 1;
        self.out.bytes = end;
        let text = String::from_utf8_lossy(raw);
        let (ts, body) = split_ts(&text);
        let plain = strip_ansi(body);
        let t = plain.trim_start();
        if let Some(root) = self.out.stages.first_mut() {
            if ts.is_some() {
                if root.start_ms.is_none() {
                    root.start_ms = ts;
                }
                root.end_ms = ts;
            }
        }
        self.advance(ts, t);
        let stage = self.stage(n, start);
        let id = if let Some(title) = t.strip_prefix("##[group]") {
            let (kind, title) = match title.strip_prefix("Run ") {
                Some(cmd) => (Kind::Shell, cmd),
                None => (Kind::Group, title),
            };
            let id = self.start_block(stage, kind, title.trim(), n, start, ts);
            self.group = true;
            id
        } else {
            match self.block {
                Some(id) => id,
                None => self.start_block(stage, Kind::Plain, t.trim(), n, start, ts),
            }
        };
        let ended_group = self.group && t.starts_with("##[endgroup]");
        // Extend the block and its stage over this line.
        {
            let b = &mut self.out.blocks[id as usize];
            b.lines[1] = n + 1;
            b.bytes[1] = end;
            if let (Some(t0), Some(t1)) = (b.start_ms, ts) {
                b.duration_ms = Some(t1 - t0);
            } else if b.start_ms.is_none() {
                b.start_ms = ts;
            }
        }
        let s = &mut self.out.stages[stage as usize];
        s.lines[1] = n + 1;
        s.bytes[1] = end;
        // Error and warning lines.
        let lvl = level(body);
        if lvl != Level::None {
            let b = &mut self.out.blocks[id as usize];
            if lvl == Level::Error {
                b.errors += 1;
                self.out.errors += 1;
                if t.starts_with("##[error]") {
                    b.status = BlockStatus::Failed;
                    if let Some(code) = gh_exit(t).filter(|&c| c != 0) {
                        b.fields.insert("exit_code".into(), code.into());
                        b.summary = Some(format!("exit {code}"));
                    }
                }
            } else {
                b.warnings += 1;
                self.out.warnings += 1;
                if b.status == BlockStatus::Ok && t.starts_with("##[warning]") {
                    b.status = BlockStatus::Warning;
                }
            }
            for sid in [0, stage] {
                let s = &mut self.out.stages[sid as usize];
                if lvl == Level::Error {
                    s.errors += 1;
                    s.first_error.get_or_insert(n);
                } else {
                    s.warnings += 1;
                }
                if stage == 0 {
                    break;
                }
            }
            if lvl == Level::Error && self.out.first_error.is_none() {
                self.out.first_error = Some(Pos {
                    line: n,
                    stage,
                    block: id,
                });
            }
        }
        if ended_group {
            self.group = false;
            // A `Run` group's output follows it in the same block.
            if self.out.blocks[id as usize].kind != Kind::Shell {
                self.block = None;
            }
        }
    }

    /// The log is complete: settle the root, the result and the statuses.
    pub fn finish(mut self, conclusion: Option<&str>) -> Outline {
        let o = &mut self.out;
        o.result = result_of(conclusion);
        if let Some(root) = o.stages.first_mut() {
            root.lines = [0, o.lines];
            root.bytes = [0, o.bytes];
            root.status = status_of(conclusion);
        }
        // In a failed step, a block with error lines failed.
        for b in &mut o.blocks {
            if b.errors > 0
                && o.stages
                    .get(b.stage as usize)
                    .is_some_and(|st| st.status == StageStatus::Failed)
            {
                b.status = BlockStatus::Failed;
            }
        }
        o.finished = true;
        self.out
    }
}

/// The runner's `##[error]Process completed with exit code N.`
fn gh_exit(t: &str) -> Option<i64> {
    let rest = &t[t.find("exit code ")? + "exit code ".len()..];
    rest[..rest.bytes().take_while(u8::is_ascii_digit).count()]
        .parse()
        .ok()
}

/// Parse a whole log at once (tests, and a cache file read again).
pub fn parse_all(text: &[u8], steps: Vec<StepInfo>, conclusion: Option<&str>) -> Outline {
    let mut p = GhParser::new(steps);
    let mut rest = text;
    while let Some(i) = rest.iter().position(|&b| b == b'\n') {
        p.line(&rest[..i], true);
        rest = &rest[i + 1..];
    }
    if !rest.is_empty() {
        p.line(rest, false);
    }
    p.finish(conclusion)
}

/// GitHub's bytes made what the cache keeps: the BOM dropped, CRLF made LF.
/// Whole lines of `buf` are handed to `each`; the unfinished rest stays.
fn take_lines(buf: &mut Vec<u8>, first: &mut bool, mut each: impl FnMut(&[u8], bool)) {
    if *first && !buf.is_empty() {
        const BOM: &[u8] = b"\xEF\xBB\xBF";
        if buf.len() >= BOM.len() {
            if buf.starts_with(BOM) {
                buf.drain(..BOM.len());
            }
            *first = false;
        } else if !BOM.starts_with(buf) {
            // Short leading bytes like "\n" or "x\n" cannot be a BOM prefix;
            // clear `first` now so a BOM on a later line is never stripped.
            *first = false;
        }
    }
    let mut used = 0;
    while let Some(i) = buf[used..].iter().position(|&b| b == b'\n') {
        let line = &buf[used..used + i];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        each(line, true);
        used += i + 1;
    }
    buf.drain(..used);
}

#[derive(Serialize, Deserialize)]
struct Saved {
    fetched: u64,
    outline: Outline,
}

type Live = HashMap<PathBuf, (Arc<Outline>, Instant)>;
static LIVE: LazyLock<Mutex<Live>> = LazyLock::new(Mutex::default);
/// One download at a time (they are rare: a job's log is fetched once).
static FETCH: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

fn live() -> std::sync::MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner())
}

fn with_ext(stem: &Path, ext: &str) -> PathBuf {
    let mut s = stem.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

fn io(e: std::io::Error) -> Error {
    Error::Internal(format!("GitHub Actions log cache: {e}"))
}

/// The job's outline from memory or disk (its log file still the size it
/// was parsed at; a file removed by Settings ▸ Storage is forgotten).
#[allow(clippy::disallowed_methods)]
fn cached(stem: &Path) -> Option<Arc<Outline>> {
    let log = with_ext(stem, ".log");
    let len = std::fs::metadata(&log).ok().map(|m| m.len());
    {
        let mut map = live();
        if let Some((o, used)) = map.get_mut(stem) {
            if len == Some(o.bytes) {
                *used = Instant::now();
                return Some(o.clone());
            }
            map.remove(stem);
        }
    }
    let saved: Saved =
        serde_json::from_slice(&std::fs::read(with_ext(stem, ".outline.json")).ok()?).ok()?;
    (saved.outline.finished && Some(saved.outline.bytes) == len)
        .then(|| remember(stem, saved.outline))
}

fn remember(stem: &Path, o: Outline) -> Arc<Outline> {
    let o = Arc::new(o);
    let mut map = live();
    while map.len() >= LIVE_MAX {
        let Some(old) = map
            .iter()
            .min_by_key(|(_, (_, used))| *used)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        map.remove(&old);
    }
    map.insert(stem.to_path_buf(), (o.clone(), Instant::now()));
    o
}

/// Download and parse a finished job's log into the cache.
async fn fetch(
    gh: &crate::client::Gh,
    repo: &str,
    job: &runs::Job,
    stem: &Path,
    root: &Path,
) -> Result<Arc<Outline>, Error> {
    let log = with_ext(stem, ".log");
    if let Some(dir) = log.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await;
        }
    }
    let mut resp = tokio::time::timeout(
        DOWNLOAD_TIME,
        gh.download(&format!("repos/{repo}/actions/jobs/{}/logs", job.id)),
    )
    .await
    .map_err(|_| Error::Upstream("GitHub took too long to start sending the log.".into()))??;
    let file = tokio::fs::File::create(&log).await.map_err(io)?;
    let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);
    let mut p = GhParser::new(StepInfo::of(job));
    let (mut buf, mut out, mut first, mut total) = (Vec::new(), Vec::new(), true, 0u64);
    let started = Instant::now();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| Error::Upstream(format!("Reading the log from GitHub failed ({e}).")))?;
        let last = chunk.is_none();
        if let Some(c) = chunk {
            total += c.len() as u64;
            if total > MAX_LOG {
                drop(writer);
                let _ = tokio::fs::remove_file(&log).await;
                return Err(Error::PayloadTooLarge(format!(
                    "This job's log is over {} MiB: open it on GitHub.",
                    MAX_LOG >> 20
                )));
            }
            buf.extend_from_slice(&c);
        }
        if started.elapsed() > DOWNLOAD_TIME {
            drop(writer);
            let _ = tokio::fs::remove_file(&log).await;
            return Err(Error::Upstream(
                "Downloading the log from GitHub took too long: try again.".into(),
            ));
        }
        out.clear();
        take_lines(&mut buf, &mut first, |line, nl| {
            out.extend_from_slice(line);
            out.push(b'\n');
            p.line(line, nl);
        });
        if last && !buf.is_empty() {
            let mut rest = std::mem::take(&mut buf);
            if first && rest.starts_with(b"\xEF\xBB\xBF") {
                rest.drain(..3);
            }
            if rest.last() == Some(&b'\r') {
                rest.pop();
            }
            out.extend_from_slice(&rest);
            p.line(&rest, false);
        }
        if !out.is_empty() {
            writer.write_all(&out).await.map_err(io)?;
        }
        if last {
            break;
        }
    }
    writer.flush().await.map_err(io)?;
    drop(writer);
    let outline = p.finish(job.conclusion.as_deref());
    let saved = Saved {
        fetched: outline.bytes,
        outline,
    };
    let (stem_c, root_c) = (stem.to_path_buf(), root.to_path_buf());
    let outline = tokio::task::spawn_blocking(move || {
        let path = with_ext(&stem_c, ".outline.json");
        if let Ok(bytes) = serde_json::to_vec(&saved) {
            let tmp = with_ext(&stem_c, ".tmp");
            #[allow(clippy::disallowed_methods)]
            if let Err(e) = std::fs::write(&tmp, bytes) {
                tracing::warn!(path = %tmp.display(), error = %e, "failed to stage GitHub Actions log outline");
                let _ = std::fs::remove_file(&tmp);
            } else if let Err(e) = std::fs::rename(&tmp, &path) {
                tracing::warn!(path = %path.display(), error = %e, "failed to commit GitHub Actions log outline");
                let _ = std::fs::remove_file(&tmp);
            }
        }
        cache::evict(&root_c, cache::CAP_BYTES, &with_ext(&stem_c, ".log"));
        saved.outline
    })
    .await
    .map_err(|e| Error::Internal(format!("GitHub Actions log cache: {e}")))?;
    Ok(remember(stem, outline))
}

fn ready(o: Arc<Outline>, log: PathBuf) -> Snap {
    Snap {
        fetched: o.bytes,
        total: Some(o.bytes),
        more: false,
        complete: true,
        pending: false,
        poll_after_ms: None,
        o,
        log,
    }
}

/// `job` = the repository (`owner/name`), `number` = the job id.
impl LogSource for dyn GhaCtx {
    async fn snap(
        &self,
        user: Option<&User>,
        id: &Id,
        job: &str,
        number: u64,
        _step: bool,
    ) -> ApiResult<Snap> {
        let user =
            user.ok_or_else(|| Error::Forbidden("Sign in to read GitHub Actions logs.".into()))?;
        let (c, gh) = conns::open(self, &user.id, id).await?;
        let repo = conns::repo_of(&c, job)?;
        let root = self.data_dir().join(DIR);
        let stem = cache::stem(&root, id, &repo.to_lowercase(), number)
            .ok_or_else(|| Error::Invalid("Invalid connection id.".into()))?;
        let log = with_ext(&stem, ".log");
        let probe = stem.clone();
        let hit = tokio::task::spawn_blocking(move || cached(&probe))
            .await
            .ok()
            .flatten();
        if let Some(o) = hit {
            return Ok(ready(o, log));
        }
        let _one = FETCH.lock().await;
        if let Some(o) = live().get(&stem).map(|(o, _)| o.clone()) {
            return Ok(ready(o, log));
        }
        let j = runs::job(
            &gh.get(&format!("repos/{repo}/actions/jobs/{number}"), &[])
                .await?,
        );
        // GitHub releases a job's log when the job ends (a running job's log
        // address answers 404, and so does a just-finished one for about a
        // second): until then an empty outline over an empty file — every view
        // answers "nothing yet", nothing is cached, the page asks again.
        let pending = || Snap {
            o: Arc::new(GhParser::new(Vec::new()).out),
            log: PathBuf::from("/dev/null"),
            fetched: 0,
            total: None,
            more: true,
            complete: false,
            pending: true,
            poll_after_ms: None,
        };
        if j.status != "completed" {
            return Ok(pending());
        }
        match fetch(&gh, repo, &j, &stem, &root).await {
            Ok(o) => Ok(ready(o, log)),
            Err(Error::Conflict(m)) if m == crate::client::NOT_RELEASED => Ok(pending()),
            Err(e) => Err(e.into()),
        }
    }

    async fn uncached(
        &self,
        _user: Option<&User>,
        _id: &Id,
        _job: &str,
        _number: u64,
    ) -> ApiResult<Option<Body>> {
        // A finished job's log is downloaded whole into the cache first.
        Ok(None)
    }

    fn cache_root(&self) -> Option<PathBuf> {
        Some(self.data_dir().join(DIR))
    }

    fn save_dir(&self) -> Option<PathBuf> {
        self.downloads_dir()
    }
}

#[cfg(test)]
mod tests;
