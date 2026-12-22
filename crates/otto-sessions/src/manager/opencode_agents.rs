//! The child agents of an OpenCode terminal. OpenCode keeps them only in its
//! database: a child is a `session` row whose `parent_id` is the session that
//! started it (1.19.5). Its `task` tool normally waits for the child, so the
//! terminal's own turn covers it; with a plugin that returns at once the turn
//! ends while the child works.
//!
//! Which root session a terminal runs is recorded nowhere: OpenCode mints the
//! id, and every process of the user writes to the one database. A root in the
//! terminal's folder that was active since its process started is a candidate.
//! It is this terminal's when the command line names it, or when a person's
//! message in it was sent by the Enter pressed here ([`OpencodeWatch::place`]).
//! That is kept with the session for the next daemon.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use otto_core::domain::Session;
use otto_core::Id;
use otto_state::SessionsRepo;
use otto_transcript::children::CHILD_SILENCE;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};

pub(super) type OpencodeRoots = Arc<Terminals>;

/// OpenCode writes a message down at once; a plugin may look at it first.
const SENT_WITHIN_MS: i64 = 5_000;
/// By then every terminal has noted an Enter pressed before (their ticks are
/// 2 s apart).
const NOTED_WITHIN_MS: i64 = 4_000;
/// So many messages from one terminal are beyond doubt.
const SURE: usize = 2;
const MAX_ENTERS: usize = 64;
/// How long a message whose sender is open is looked at again and again.
const OPEN_FOR_MS: i64 = 30_000;
/// The session meta key with the roots of the process that started at `since`.
const KEPT: &str = "opencode_roots";
/// The database is the CLI's: give up rather than wait for it.
const BUSY: Duration = Duration::from_millis(200);
const QUERY_LIMIT: Duration = Duration::from_secs(1);

type Stamp = [Option<(u64, SystemTime)>; 2];

/// Enter was pressed after the tick at `from`, for the last time at `at`.
#[derive(Clone, Copy, Debug)]
struct Enter {
    from: i64,
    at: i64,
    /// The message it sent. It sent no other one.
    sent: Option<i64>,
}

impl Enter {
    /// How long before the message at `sent` it was pressed, when it can have
    /// sent it. An earlier one in the same tick is the weakest evidence.
    fn before(self, sent: i64) -> Option<i64> {
        if sent >= self.at {
            let free = self.sent.is_none_or(|s| s == sent);
            Some(sent - self.at).filter(|d| free && *d <= SENT_WITHIN_MS)
        } else {
            (sent >= self.from).then_some(SENT_WITHIN_MS + 1)
        }
    }
}

/// The terminal that a root is known to belong to.
#[derive(Clone, Copy, Debug)]
struct Claim {
    by: u64,
    /// Messages sent from there, and the time of the last one.
    messages: usize,
    last: i64,
}

#[derive(Debug, Default)]
struct Terminal {
    /// Its folder: the resolved path, once that is known.
    cwd: String,
    enters: Vec<Enter>,
}

/// What the watches of all live OpenCode terminals tell each other. A watch
/// takes its part back when it is dropped.
#[derive(Debug, Default)]
pub(super) struct Terminals {
    last_id: AtomicU64,
    terminals: DashMap<u64, Terminal>,
    claims: DashMap<String, Claim>,
}

impl Terminals {
    /// How long before the message at `sent` Enter was pressed in terminal
    /// `me`, and in any other one of the folder.
    fn nearest(&self, me: u64, cwd: &str, sent: i64) -> (Option<i64>, Option<i64>) {
        let (mut here, mut elsewhere) = (None, None);
        for t in self.terminals.iter().filter(|t| t.cwd == cwd) {
            let side = if *t.key() == me {
                &mut here
            } else {
                &mut elsewhere
            };
            let near = t.enters.iter().filter_map(|e| e.before(sent));
            *side = near.chain(*side).min();
        }
        (here, elsewhere)
    }

    /// The Enter that was pressed `here` ms before the message at `sent` sent it.
    fn sent(&self, me: u64, sent: i64, here: i64) {
        if let Some(mut t) = self.terminals.get_mut(&me) {
            if let Some(e) = t.enters.iter_mut().find(|e| sent - e.at == here) {
                e.sent = Some(sent);
            }
        }
    }

    /// Terminal `me` sent the messages at `sent` in `root`. It takes the root
    /// from another terminal only when that one has been silent there since.
    fn claim(&self, root: &str, me: u64, sent: &[i64]) -> bool {
        let Some(&last) = sent.iter().max() else {
            return false;
        };
        let new = |messages| Claim {
            by: me,
            messages,
            last,
        };
        match self.claims.entry(root.to_string()) {
            Entry::Vacant(v) => {
                v.insert(new(sent.len()));
            }
            Entry::Occupied(mut o) => {
                let c = o.get_mut();
                let newer = sent.iter().filter(|t| **t > c.last).count();
                if c.by == me {
                    c.messages += newer;
                    c.last = c.last.max(last);
                } else if newer >= SURE {
                    *c = new(newer);
                } else {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug)]
struct Child {
    root: String,
    /// When its rows last changed.
    touched: i64,
}

/// What the rows of the last changed database say.
#[derive(Debug, Default)]
struct Seen {
    /// Roots in this folder that were active since the process started.
    candidates: Vec<String>,
    /// Those that got a message which this terminal or another one sent.
    contested: Vec<String>,
    /// Children of the candidates whose turn is open.
    open: Vec<Child>,
}

pub(super) struct OpencodeWatch {
    db: PathBuf,
    cwd: String,
    real_cwd: Option<String>,
    since: i64,
    /// The process ran before this watch began: what was typed is not known.
    /// And which roots it ran is not known either.
    adopted: bool,
    me: u64,
    shared: OpencodeRoots,
    /// Something was typed here.
    typed: bool,
    /// The last tick; `None` before the first one of an adopted process.
    noted_at: Option<i64>,
    own: BTreeSet<String>,
    kept: Option<(SessionsRepo, Id)>,
    /// How many of `own` the session row has.
    kept_len: usize,
    stamp: Option<Stamp>,
    /// It is open who sent a message of late: read again.
    young: bool,
    seen: Seen,
    #[cfg(test)]
    pub queries: usize,
}

fn ms(t: SystemTime) -> i64 {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// The session id in `opencode -s <id>` / `--session <id>` / `--session=<id>`.
pub(super) fn named_session(args: &[String]) -> Option<String> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if let Some(id) = arg.strip_prefix("--session=") {
            return Some(id.to_string());
        }
        (arg == "-s" || arg == "--session")
            .then(|| args.get(i + 1).cloned())
            .flatten()
    })
}

impl OpencodeWatch {
    pub fn new(
        db: PathBuf,
        cwd: &str,
        since: SystemTime,
        adopted: bool,
        named: Option<String>,
        shared: OpencodeRoots,
    ) -> Self {
        let cwd = cwd.trim_end_matches('/').to_string();
        let me = shared.last_id.fetch_add(1, Ordering::Relaxed);
        let terminal = Terminal {
            cwd: cwd.clone(),
            enters: Vec::new(),
        };
        shared.terminals.insert(me, terminal);
        let mut watch = Self {
            db,
            cwd,
            real_cwd: None,
            since: ms(since),
            adopted,
            me,
            shared,
            typed: false,
            noted_at: (!adopted).then(|| ms(since)),
            own: BTreeSet::new(),
            kept: None,
            kept_len: 0,
            stamp: None,
            young: false,
            seen: Seen::default(),
            #[cfg(test)]
            queries: 0,
        };
        named.into_iter().for_each(|id| watch.know(id));
        watch
    }

    /// Keep the terminal's roots in the row of `session`, and take up those an
    /// earlier daemon kept there for this process.
    pub fn kept_in(mut self, repo: &SessionsRepo, session: &Session) -> Self {
        self.kept = Some((repo.clone(), session.id.clone()));
        let kept = &session.meta[KEPT];
        if self.adopted && kept["since"].as_i64() == Some(self.since) {
            let ids = kept["ids"].as_array().into_iter().flatten();
            for id in ids.filter_map(|id| id.as_str()) {
                self.know(id.to_string());
            }
            self.kept_len = self.own.len();
            self.adopted = false;
        }
        self
    }

    /// `root` is this terminal's beyond doubt.
    fn know(&mut self, root: String) {
        let claim = Claim {
            by: self.me,
            messages: SURE,
            last: self.since,
        };
        self.shared.claims.insert(root.clone(), claim);
        self.own.insert(root);
    }

    /// Fold the times of the terminal's last input and last Enter, on every
    /// tick.
    pub fn note_input(
        &mut self,
        last_input: Option<SystemTime>,
        last_enter: Option<SystemTime>,
        now: SystemTime,
    ) {
        let before = self.noted_at.replace(ms(now));
        self.typed |= last_input.is_some();
        let Some(at) = last_enter.map(ms) else { return };
        let Some(mut t) = self.shared.terminals.get_mut(&self.me) else {
            return;
        };
        if t.enters.last().is_none_or(|e| at > e.at) {
            let from = before.unwrap_or(at).min(at);
            t.enters.push(Enter {
                from,
                at,
                sent: None,
            });
            if t.enters.len() > MAX_ENTERS {
                t.enters.remove(0);
            }
        }
    }

    /// How many agents this terminal's sessions started are working.
    pub async fn poll(&mut self, now: SystemTime) -> usize {
        if self.real_cwd.is_none() {
            let real = tokio::fs::canonicalize(&self.cwd).await.ok();
            self.real_cwd = real.map(|p| p.to_string_lossy().into_owned());
            if let (Some(real), Some(mut t)) =
                (&self.real_cwd, self.shared.terminals.get_mut(&self.me))
            {
                t.cwd.clone_from(real);
            }
        }
        let stamp = stamp(&self.db).await;
        if stamp[0].is_some() && (self.young || self.stamp != Some(stamp)) {
            let read = self.read(stamp[1].is_none(), ms(now));
            let read = tokio::time::timeout(QUERY_LIMIT, read).await;
            // Unreadable just now: the last answer stands, ask again.
            if let Ok(Ok(seen)) = read {
                self.seen = seen;
                self.stamp = Some(stamp);
            }
            self.keep().await;
        }
        let roots = self.roots();
        let silent = ms(now) - CHILD_SILENCE.as_millis() as i64;
        let oldest = silent.max(self.since - 1);
        let working = |c: &&Child| c.touched > oldest && roots.contains(c.root.as_str());
        self.seen.open.iter().filter(working).count()
    }

    /// The candidates that count as this terminal's. Once one is known to be,
    /// the others are not: this watch saw all input since the process started.
    /// A process adopted without a record of its roots may have others, so every
    /// one that no other terminal claims counts, and one that another claims
    /// for a single message: a wrong Working ends with the child, a wrong Idle
    /// hides work. Without any input there is none.
    fn roots(&self) -> BTreeSet<&str> {
        let mut roots: BTreeSet<&str> = self.own.iter().map(String::as_str).collect();
        let unsure = self.adopted || (roots.is_empty() && self.typed);
        let maybe = if unsure {
            &self.seen.candidates
        } else {
            &self.seen.contested
        };
        let free = |id: &&String| {
            let claim = self.shared.claims.get(*id);
            claim.is_none_or(|c| c.by == self.me || (self.adopted && c.messages < SURE))
        };
        roots.extend(maybe.iter().filter(free).map(String::as_str));
        roots
    }

    /// Whose are a person's messages in `root`, sent at `sent`? The terminal's
    /// whose Enter alone can have sent it. Returns whether that is open: a busy
    /// CLI can be late, so the last Enter before a message proves nothing while
    /// another terminal has one that sent no message yet.
    fn place(&mut self, root: &str, sent: &[i64], now: i64) -> bool {
        let (mut ours, mut open) = (Vec::new(), false);
        for &at in sent {
            let cwd = self.real_cwd.as_ref().unwrap_or(&self.cwd);
            let (here, elsewhere) = self.shared.nearest(self.me, cwd, at);
            let Some(here) = here else { continue };
            let before = |d: i64| d <= SENT_WITHIN_MS;
            let either = elsewhere.is_some_and(|e| before(e) == before(here));
            if now - at < NOTED_WITHIN_MS || either {
                self.young |= now - at < OPEN_FOR_MS;
                open = true;
            } else if before(here) || elsewhere.is_none() {
                self.shared.sent(self.me, at, here);
                ours.push(at);
            }
        }
        if self.shared.claim(root, self.me, &ours) {
            self.own.insert(root.to_string());
        }
        open
    }

    async fn keep(&mut self) {
        if self.kept_len == self.own.len() {
            return;
        }
        let Some((repo, id)) = &self.kept else { return };
        let patch = serde_json::json!({KEPT: {"since": self.since, "ids": self.own}});
        match repo.merge_meta(id, &patch).await {
            Ok(()) => self.kept_len = self.own.len(),
            Err(e) => tracing::warn!(session = %id, "keep the OpenCode sessions: {e}"),
        }
    }

    /// `idle`: no write-ahead log, so no CLI has the database open.
    async fn read(&mut self, idle: bool, now: i64) -> sqlx::Result<Seen> {
        #[cfg(test)]
        {
            self.queries += 1;
        }
        let opts = SqliteConnectOptions::new()
            .filename(&self.db)
            .read_only(true)
            .create_if_missing(false)
            // Otherwise SQLite creates the log's files beside it.
            .immutable(idle)
            .busy_timeout(BUSY);
        let mut db = SqliteConnection::connect_with(&opts).await?;
        let seen = self.read_with(&mut db, now).await;
        let _ = db.close().await;
        seen
    }

    async fn read_with(&mut self, db: &mut SqliteConnection, now: i64) -> sqlx::Result<Seen> {
        let mut candidates: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM session s WHERE parent_id IS NULL AND directory IN (?1, ?2) \
             AND (time_created >= ?3 OR EXISTS (SELECT 1 FROM message m \
             WHERE m.session_id = s.id AND m.time_created >= ?3))",
        )
        .bind(&self.cwd)
        .bind(self.real_cwd.as_ref().unwrap_or(&self.cwd))
        .bind(self.since)
        .fetch_all(&mut *db)
        .await?;
        // Otto's structured threads run in the same database, in no terminal.
        if let Some((repo, _)) = &self.kept {
            let threads = repo.native_threads(&candidates).await.unwrap_or_default();
            candidates.retain(|id| !threads.contains(id));
        }
        let terminals = &self.shared.terminals;
        let first = terminals
            .get(&self.me)
            .and_then(|t| t.enters.first().copied());
        let mut contested = Vec::new();
        self.young = false;
        for root in candidates.iter().filter(|_| first.is_some()) {
            let sent = sent_by_a_person(db, root, first.map_or(0, |e| e.from)).await?;
            if self.place(root, &sent, now) {
                contested.push(root.clone());
            }
        }
        let mut open = Vec::new();
        let named = self.own.iter().filter(|id| !candidates.contains(id));
        for root in candidates.iter().chain(named) {
            open.extend(open_children(db, root).await?);
        }
        Ok(Seen {
            candidates,
            contested,
            open,
        })
    }
}

impl Drop for OpencodeWatch {
    fn drop(&mut self) {
        self.shared.terminals.remove(&self.me);
        self.shared.claims.retain(|_, c| c.by != self.me);
    }
}

/// When a person's messages in `root` were sent, from `since` on. OpenCode and
/// its plugins write `user` messages too: with text parts marked `synthetic`,
/// with a `compaction` part, or, to wake the parent of a finished agent, with
/// the mark of oh-my-openagent.
async fn sent_by_a_person(
    db: &mut SqliteConnection,
    root: &str,
    since: i64,
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "SELECT m.time_created FROM message m WHERE m.session_id = ? AND m.time_created >= ? \
         AND json_extract(m.data, '$.role') = 'user' AND EXISTS ( \
           SELECT 1 FROM part p WHERE p.message_id = m.id \
           AND json_extract(p.data, '$.type') = 'text' \
           AND json_extract(p.data, '$.synthetic') IS NOT 1 \
           AND instr(json_extract(p.data, '$.text'), '<!-- OMO_INTERNAL_INITIATOR -->') = 0)",
    )
    .bind(root)
    .bind(since)
    .fetch_all(db)
    .await
}

/// The agents `root` started, at any depth, whose turn is open: they wrote no
/// reply yet, or their last message is a prompt, a reply still being written or
/// one that called a tool. An error ends a turn too.
async fn open_children(db: &mut SqliteConnection, root: &str) -> sqlx::Result<Vec<Child>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "WITH RECURSIVE kids(id, made) AS ( \
           SELECT id, time_created FROM session WHERE parent_id = ? \
           UNION SELECT s.id, s.time_created FROM session s JOIN kids ON s.parent_id = kids.id) \
         SELECT kids.id, kids.made FROM kids LEFT JOIN message m ON m.id = ( \
           SELECT id FROM message WHERE session_id = kids.id \
           ORDER BY time_created DESC, id DESC LIMIT 1) \
         WHERE m.id IS NULL OR json_extract(m.data, '$.role') = 'user' \
            OR (json_extract(m.data, '$.error') IS NULL \
                AND (json_extract(m.data, '$.time.completed') IS NULL \
                     OR json_extract(m.data, '$.finish') = 'tool-calls'))",
    )
    .bind(root)
    .fetch_all(&mut *db)
    .await?;
    let mut open = Vec::new();
    for (id, made) in rows {
        // `session.time_updated` stands still while a child works.
        let touched: Option<i64> = sqlx::query_scalar(
            "SELECT max(t) FROM (SELECT max(time_updated) t FROM message WHERE session_id = ?1 \
             UNION ALL SELECT max(time_updated) FROM part WHERE session_id = ?1)",
        )
        .bind(&id)
        .fetch_one(&mut *db)
        .await?;
        open.push(Child {
            root: root.to_string(),
            touched: made.max(touched.unwrap_or(0)),
        });
    }
    Ok(open)
}

/// Length and time of the database and its write-ahead log.
async fn stamp(db: &Path) -> Stamp {
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let mut out = [None; 2];
    for (at, path) in out.iter_mut().zip([db, Path::new(&wal)]) {
        let meta = tokio::fs::metadata(path).await.ok();
        *at = meta.and_then(|m| Some((m.len(), m.modified().ok()?)));
    }
    out
}

#[cfg(test)]
#[path = "tests/opencode_agents.rs"]
mod tests;
