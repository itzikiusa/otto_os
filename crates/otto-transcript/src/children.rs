//! Which child agents of a session are working: background agents, teammates
//! and the agents those started, read from the files the CLIs write.
//!
//! The evidence is each child's OWN transcript, folded with the turn rule of
//! its CLI. The parent's launch and end records are not used for it: a launch
//! can lie far behind the end of the file, a teammate writes no end record
//! when a message wakes it, and a restart loses both. What names the children:
//!
//! - **Claude**: <sid>/subagents/agent-<id>.jsonl, one flat folder for
//!   every depth. A TaskStop in the parent's transcript ends a child whose
//!   own file stops in the middle of a turn.
//! - **Codex**: SubAgentActivity items in the rollout of the thread that
//!   started the child, whose own rollout is a normal one.
//! - **agy**: .system_generated/subagents/<id>.json beside the parent's
//!   transcript, which also says when a child was killed.
//! - **Grok**: subagents/<id>/meta.json in the parent's session folder,
//!   which also says when a child completed.
//!
//! A background shell command is in none of these places.
//!
//! Blocking file reads: call [`ChildWatch::poll`] off the runtime. A session
//! without children costs one `stat` per poll (Codex: the parent's new lines).

mod lines;

use std::collections::{BTreeMap, HashMap};
use std::fs::Metadata;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use lines::{agy_tasks, claude_stop, codex_agent, said, Said, StopLine, Task};

/// A child whose files have not moved for this long is not counted, whatever
/// its last line says: it crashed, or it was cut off without a trace. The
/// longest legitimate silence is one tool call (Claude's shell tool stops at
/// 10 minutes) plus the wait for the model's next reply.
pub const CHILD_SILENCE: Duration = Duration::from_secs(15 * 60);

/// Lines a child still writes this soon after it was stopped were already on
/// their way. A later one means that a message woke it.
const STOP_GRACE: Duration = Duration::from_secs(15);

/// The first look at a child that already runs reads this much of the end of
/// its file, and more while that says nothing about the turn.
const FIRST_LOOK: u64 = 64 * 1024;
const FIRST_LOOK_MAX: u64 = 4 * 1024 * 1024;

/// How far back the first poll looks for a TaskStop in the parent's file.
const STOP_LOOK: u64 = 256 * 1024;

/// The CLIs that leave a trace of their children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildFamily {
    Claude,
    Codex,
    Agy,
    Grok,
}

impl ChildFamily {
    pub fn of(family: &str) -> Option<Self> {
        match family {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            "grok" => Some(Self::Grok),
            _ => None,
        }
    }
}

/// The longest pause between two searches for a child's missing transcript, and
/// how long a Codex child without one counts.
const LOOK_MAX: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
struct Child {
    /// Its transcript, once it exists.
    path: Option<PathBuf>,
    /// While it does not: when to look again, and the pause after that.
    look: Option<(SystemTime, Duration)>,
    /// Length and time of the transcript at the last read.
    seen: Option<(u64, SystemTime)>,
    /// Complete lines read so far, in bytes.
    offset: u64,
    /// Its turn is open. A child that was launched and wrote nothing yet is
    /// working.
    closed: bool,
    /// agy: its own background commands and timers, which wake it when they
    /// are over ([`agy_tasks`]).
    tasks: BTreeMap<String, Task>,
    /// The time of the last line that said something about the turn, and of the
    /// file when it was read. A step carries the time it began.
    said_at: Option<SystemTime>,
    heard_at: Option<SystemTime>,
    stopped_at: Option<SystemTime>,
    /// The parent's record of it, and the time of that file when it was read.
    record: Option<(PathBuf, Option<SystemTime>)>,
    /// That record says it is over.
    recorded_end: bool,
    /// When any of its files last moved.
    touched: Option<SystemTime>,
}

impl Child {
    /// Its turn is closed and nothing of its own will wake it.
    fn rests(&self) -> bool {
        self.closed && self.tasks.is_empty()
    }

    fn working(&self, oldest: SystemTime) -> bool {
        !self.rests()
            && !self.recorded_end
            && self.stopped_at.is_none()
            && self.touched.is_some_and(|t| t > oldest)
    }

    fn hear(&mut self, s: Said) {
        if let Some(stop) = self.stopped_at.filter(|_| s.open) {
            if s.at.is_none_or(|at| at <= stop + STOP_GRACE) {
                return;
            }
            self.stopped_at = None;
        }
        self.closed = !s.open;
        self.said_at = s.at.or(self.said_at);
    }

    fn stop(&mut self, at: Option<SystemTime>) {
        let Some(at) = at else { return };
        if self.said_at.is_none_or(|t| t <= at + STOP_GRACE) {
            self.stopped_at = Some(at);
        }
    }

    /// Read what the transcript gained. `whole`: from its first line, also on
    /// the first look (a Codex child names its own children anywhere, and an
    /// agy child its tasks). `since`: the start of the process.
    fn read(
        &mut self,
        family: ChildFamily,
        meta: &Metadata,
        since: SystemTime,
        whole: bool,
        found: &mut Vec<String>,
    ) {
        let (Some(path), Ok(mtime)) = (self.path.clone(), meta.modified()) else {
            return;
        };
        let len = meta.len();
        if self.seen == Some((len, mtime)) {
            return;
        }
        if self.seen.is_none() || len < self.offset {
            self.offset = 0;
            let mut last = None;
            let mut span = if whole { len } else { FIRST_LOOK };
            loop {
                let from = len.saturating_sub(span);
                self.tasks.clear();
                let tasks = &mut self.tasks;
                let Ok(next) = each_line(&path, from, |line| {
                    last = said(family, line).or(last);
                    found.extend(codex_child(family, line));
                    if family == ChildFamily::Agy {
                        agy_tasks(line, since, tasks);
                    }
                }) else {
                    return;
                };
                self.offset = next;
                if last.is_some() || from == 0 || span >= FIRST_LOOK_MAX {
                    break;
                }
                span *= 8;
            }
            // No turn boundary that close to the end: in the middle of a turn.
            let none = Said {
                open: true,
                at: None,
            };
            self.hear(last.unwrap_or(none));
            self.heard_at = Some(mtime);
        } else {
            let mut heard = Vec::new();
            let tasks = &mut self.tasks;
            let Ok(next) = each_line(&path, self.offset, |line| {
                heard.extend(said(family, line));
                found.extend(codex_child(family, line));
                if family == ChildFamily::Agy {
                    agy_tasks(line, since, tasks);
                }
            }) else {
                return;
            };
            self.offset = next;
            if !heard.is_empty() {
                self.heard_at = Some(mtime);
            }
            heard.into_iter().for_each(|s| self.hear(s));
        }
        self.seen = Some((len, mtime));
    }
}

fn codex_child(family: ChildFamily, line: &[u8]) -> Option<String> {
    (family == ChildFamily::Codex).then(|| codex_agent(line))?
}

/// The session's own turn, as its transcript tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnTurn {
    pub open: bool,
    /// Open: when its files last moved. Closed: when that was written.
    pub at: SystemTime,
    /// It handed a command to the background and is woken when that is over.
    pub waits: bool,
    /// A timer or a cron is among what it waits for.
    pub timer: bool,
}

/// The children of one session's process, followed incrementally.
pub struct ChildWatch {
    family: ChildFamily,
    /// Claude: the transcript. Codex: the rollout. agy: the conversation's
    /// folder under `brain`. Grok: the session folder.
    parent: PathBuf,
    /// The start of the process. A child file that has not moved since belongs
    /// to an earlier one, which took its children with it.
    since: SystemTime,
    /// The process ran before this watch began.
    adopted: bool,
    children: BTreeMap<String, Child>,
    /// The folders that list children, and their time at the last listing.
    listed: HashMap<PathBuf, SystemTime>,
    parent_offset: Option<u64>,
    /// Claude: open TaskStop calls, by tool id.
    stop_calls: HashMap<String, String>,
    /// agy: the session itself, read like a child of it.
    own: Child,
}

impl ChildWatch {
    pub fn new(family: ChildFamily, parent: PathBuf, since: SystemTime, adopted: bool) -> Self {
        Self {
            family,
            parent,
            since,
            adopted,
            children: BTreeMap::new(),
            listed: HashMap::new(),
            parent_offset: None,
            stop_calls: HashMap::new(),
            own: Child::default(),
        }
    }

    pub fn parent(&self) -> &Path {
        &self.parent
    }

    /// The next [`Self::poll`] looks for every missing transcript, also one it
    /// has just looked for.
    pub fn look_again(&mut self) {
        self.children.values_mut().for_each(|c| c.look = None);
    }

    /// How many children are working at `now`. Blocking.
    pub fn poll(&mut self, now: SystemTime) -> usize {
        match self.family {
            ChildFamily::Claude => {
                let dir = crate::subagents::subagents_dir(&self.parent);
                if let Some(dir) = dir {
                    self.list(&dir);
                }
                if !self.children.is_empty() {
                    self.read_stops();
                }
            }
            ChildFamily::Codex => self.read_rollout(),
            ChildFamily::Agy | ChildFamily::Grok => self.list_records(),
        }
        let silent = now.checked_sub(CHILD_SILENCE);
        // A file that moved exactly at the start belongs to this process.
        let start = self.since.checked_sub(Duration::from_nanos(1));
        let oldest = silent.max(start).unwrap_or(self.since);
        if self.family == ChildFamily::Agy {
            self.read_own();
        }
        // A Codex child names its own children while it is read.
        let mut turn: Vec<String> = self.children.keys().cloned().collect();
        while !turn.is_empty() {
            let mut found = Vec::new();
            for id in turn {
                self.refresh(&id, now, oldest, &mut found);
            }
            turn = self.add(found);
        }
        self.children.values().filter(|c| c.working(oldest)).count()
    }

    /// agy: the session's own turn, as of the last [`Self::poll`]. `None` while
    /// this process has written nothing about it. agy moves a long command to
    /// the background by itself, ends its reply ("Waiting for the build") and
    /// goes on when the command is over.
    pub fn own_turn(&self, now: SystemTime) -> Option<OwnTurn> {
        let own = &self.own;
        if !lines::written_since(own.said_at?, self.since) {
            return None;
        }
        let silent = now.checked_sub(CHILD_SILENCE);
        Some(OwnTurn {
            open: !own.closed,
            at: if own.closed {
                own.heard_at
            } else {
                own.touched
            }?,
            waits: !own.tasks.is_empty() && own.touched > silent,
            timer: own.tasks.values().any(|t| *t != Task::Command),
        })
    }

    fn read_own(&mut self) {
        let brain = self.parent.parent();
        let id = self.parent.file_name().and_then(|n| n.to_str());
        let (Some(brain), Some(id)) = (brain, id) else {
            return;
        };
        let own = &mut self.own;
        if own.path.is_none() {
            own.path = crate::roots::agy_transcript_path_under(brain, id);
        }
        let Some(path) = own.path.as_deref() else {
            return;
        };
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        own.touched = own.touched.max(meta.modified().ok());
        for beside in written_beside(self.family, &self.parent, id, path) {
            own.touched = own.touched.max(modified(&beside));
        }
        // An old conversation in a process Otto adopts: it may have started a
        // command anywhere.
        let whole = self.adopted || born_since(&meta, self.since);
        own.read(self.family, &meta, self.since, whole, &mut Vec::new());
    }

    /// Add the children not known yet, and return them.
    fn add(&mut self, ids: Vec<String>) -> Vec<String> {
        let own = self.parent.file_stem().and_then(|s| s.to_str());
        let own = own.unwrap_or_default().to_string();
        let mut new = Vec::new();
        for id in ids {
            if otto_core::paths::safe_component(&id).is_some()
                && !own.ends_with(&id)
                && !self.children.contains_key(&id)
            {
                self.children.insert(id.clone(), Child::default());
                new.push(id);
            }
        }
        new
    }

    /// Catch up with one child's files.
    fn refresh(&mut self, id: &str, now: SystemTime, oldest: SystemTime, found: &mut Vec<String>) {
        let (family, since) = (self.family, self.since);
        let Some(child) = self.children.get_mut(id) else {
            return;
        };
        if let Some((record, seen)) = child.record.as_mut() {
            let mtime = modified(record);
            if mtime.is_some() && mtime != *seen {
                *seen = mtime;
                child.recorded_end = record_says_ended(family, record);
            }
            child.touched = child.touched.max(mtime);
        }
        if child.path.is_none() {
            // Codex names a child a moment before that writes anything, and
            // keeps no record of it: the time in its id stands in.
            if family == ChildFamily::Codex {
                let began = thread_began(id).map(SystemTime::from);
                child.touched = began.filter(|t| now < *t + LOOK_MAX);
            }
            // Codex and Grok: the search lists whole folders.
            if matches!(family, ChildFamily::Codex | ChildFamily::Grok) {
                let (at, wait) = child.look.unwrap_or((now, Duration::from_secs(1)));
                if now < at {
                    return;
                }
                child.look = Some((now + wait, LOOK_MAX.min(wait * 2)));
            }
            child.path = match family {
                ChildFamily::Claude => crate::subagents::subagent_path(&self.parent, id),
                ChildFamily::Codex => find_rollout(&self.parent, id),
                ChildFamily::Agy => self
                    .parent
                    .parent()
                    .and_then(|brain| crate::roots::agy_transcript_path_under(brain, id)),
                ChildFamily::Grok => find_grok_session(&self.parent, id),
            };
        }
        let Some(path) = child.path.as_deref() else {
            return;
        };
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        child.touched = child.touched.max(meta.modified().ok());
        if !child.rests() {
            for beside in written_beside(family, &self.parent, id, path) {
                child.touched = child.touched.max(modified(&beside));
            }
        }
        // Not read until it moves again.
        if child.touched.is_none_or(|t| t <= oldest) {
            return;
        }
        let whole = matches!(family, ChildFamily::Codex | ChildFamily::Agy);
        let whole = whole && born_since(&meta, since);
        child.read(family, &meta, since, whole, found);
    }

    /// Claude: the child files in `dir`.
    fn list(&mut self, dir: &Path) {
        let names = self.changed_names(dir);
        let ids = names.iter().filter_map(|n| {
            n.strip_prefix("agent-")?
                .strip_suffix(".jsonl")
                .map(str::to_string)
        });
        self.add(ids.collect());
    }

    /// agy and Grok: the parent's records of its children, and the records
    /// those children keep of theirs (each is a conversation of its own).
    fn list_records(&mut self) {
        let mut folders = vec![self.parent.clone()];
        folders.extend(
            self.children
                .iter()
                .filter_map(|(id, c)| match self.family {
                    ChildFamily::Agy => Some(self.parent.with_file_name(id)),
                    _ => c.path.as_deref()?.parent().map(Path::to_path_buf),
                }),
        );
        for folder in folders {
            let dir = match self.family {
                ChildFamily::Agy => folder.join(".system_generated").join("subagents"),
                _ => folder.join("subagents"),
            };
            for name in self.changed_names(&dir) {
                let (id, record) = match self.family {
                    ChildFamily::Agy => match name.strip_suffix(".json") {
                        Some(id) => (id, dir.join(&name)),
                        None => continue,
                    },
                    _ => (name.as_str(), dir.join(&name).join("meta.json")),
                };
                for id in self.add(vec![id.to_string()]) {
                    if let Some(child) = self.children.get_mut(&id) {
                        child.record = Some((record.clone(), None));
                    }
                }
            }
        }
    }

    /// The entries of `dir` when it changed since the last call.
    #[allow(clippy::disallowed_methods)] // blocking by contract: see the module docs
    fn changed_names(&mut self, dir: &Path) -> Vec<String> {
        let Some(mtime) = modified(dir) else {
            return Vec::new();
        };
        if self.listed.get(dir) == Some(&mtime) {
            return Vec::new();
        }
        self.listed.insert(dir.to_path_buf(), mtime);
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }

    /// Codex: the children the parent's rollout names. A resumed process
    /// starts after the old lines; one that ran before the watch may have
    /// named a child anywhere.
    fn read_rollout(&mut self) {
        let Ok(meta) = std::fs::metadata(&self.parent) else {
            return;
        };
        let from = self.parent_offset.unwrap_or_else(|| {
            let all = self.adopted || born_since(&meta, self.since);
            if all {
                0
            } else {
                meta.len()
            }
        });
        let from = from.min(meta.len());
        let mut found = Vec::new();
        if from < meta.len() {
            let next = each_line(&self.parent, from, |line| found.extend(codex_agent(line)));
            self.parent_offset = Some(next.unwrap_or(from));
        } else {
            self.parent_offset = Some(from);
        }
        self.add(found);
    }

    /// Claude: the children the parent stopped.
    fn read_stops(&mut self) {
        let Ok(meta) = std::fs::metadata(&self.parent) else {
            return;
        };
        let len = meta.len();
        let from = self.parent_offset.unwrap_or(len.saturating_sub(STOP_LOOK));
        if from >= len {
            self.parent_offset = Some(len);
            return;
        }
        let mut stops = Vec::new();
        let Ok(next) = each_line(&self.parent, from, |line| stops.extend(claude_stop(line))) else {
            return;
        };
        self.parent_offset = Some(next);
        for stop in stops {
            match stop {
                StopLine::Call(id, task) => {
                    self.stop_calls.insert(id, task);
                }
                StopLine::Done { call, task, at } => {
                    let named = call.and_then(|c| self.stop_calls.remove(&c));
                    for (id, child) in &mut self.children {
                        // An agent goes by its id. A teammate has another task
                        // id, and is stopped by its name.
                        let own = *id == task || named.as_ref() == Some(id);
                        if own || named.is_some() && teammate_name(&self.parent, id) == named {
                            child.stop(at);
                        }
                    }
                }
            }
        }
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn born_since(meta: &Metadata, since: SystemTime) -> bool {
    meta.created().is_ok_and(|t| t >= since)
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Every complete line from byte `from` on. Returns the offset after the last
/// one, so a line still being written is read whole the next time.
fn each_line(path: &Path, from: u64, mut f: impl FnMut(&[u8])) -> std::io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let (mut line, mut offset) = (Vec::new(), from);
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok(offset);
        }
        offset += n as u64;
        f(&line);
    }
}

/// Whether the parent's record of a child says that it is over.
fn record_says_ended(family: ChildFamily, record: &Path) -> bool {
    read_json(record).is_some_and(|v| match family {
        ChildFamily::Agy => v["state"] == "SUBAGENT_STATE_KILLED",
        _ => v["completed_at"].is_string(),
    })
}

/// Files that also move while a child works, more often than its transcript.
fn written_beside(family: ChildFamily, parent: &Path, id: &str, path: &Path) -> Vec<PathBuf> {
    match family {
        // agy writes a step to its transcript when the step is over.
        ChildFamily::Agy => parent
            .ancestors()
            .nth(2)
            .map(|root| root.join("conversations"))
            .map(|dir| {
                ["db", "db-wal"]
                    .map(|ext| dir.join(format!("{id}.{ext}")))
                    .to_vec()
            })
            .unwrap_or_default(),
        ChildFamily::Grok => vec![path.with_file_name("updates.jsonl")],
        ChildFamily::Claude | ChildFamily::Codex => Vec::new(),
    }
}

/// The name a teammate was started with.
fn teammate_name(parent: &Path, id: &str) -> Option<String> {
    let path = crate::subagents::subagent_path(parent, id)?.with_extension("meta.json");
    read_json(&path)?["name"].as_str().map(str::to_string)
}

/// A Codex thread id is a UUIDv7: its first 48 bits are the time it began.
fn thread_began(id: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let hex: String = id.chars().filter(|c| *c != '-').take(12).collect();
    chrono::DateTime::from_timestamp_millis(i64::from_str_radix(&hex, 16).ok()?)
}

/// <sessions>/YYYY/MM/DD/rollout-<time>-<id>.jsonl. The folder is the day the
/// thread began, in local time.
#[allow(clippy::disallowed_methods)] // blocking by contract: see the module docs
fn find_rollout(parent: &Path, id: &str) -> Option<PathBuf> {
    let sessions = parent.ancestors().nth(4)?;
    let began = thread_began(id)?.with_timezone(&chrono::Local);
    let suffix = format!("-{id}.jsonl");
    [0, -1, 1].into_iter().find_map(|day| {
        let day = began + chrono::Duration::days(day);
        let dir = sessions.join(day.format("%Y/%m/%d").to_string());
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with(&suffix))
            .map(|e| e.path())
    })
}

/// <sessions>/<encoded cwd>/<id>/events.jsonl: the child's folder is the
/// parent's, unless it was started in another one.
#[allow(clippy::disallowed_methods)] // blocking by contract: see the module docs
fn find_grok_session(parent: &Path, id: &str) -> Option<PathBuf> {
    let events = |cwd: &Path| Some(cwd.join(id).join("events.jsonl")).filter(|p| p.is_file());
    let cwd = parent.parent()?;
    events(cwd).or_else(|| {
        std::fs::read_dir(cwd.parent()?)
            .ok()?
            .flatten()
            .find_map(|e| events(&e.path()))
    })
}

#[cfg(test)]
mod tests;
