//! The child agents of an OpenCode terminal. OpenCode keeps them only in its
//! database: a child is a `session` row whose `parent_id` is the session that
//! started it (1.19.5). Its `task` tool normally waits for the child, so the
//! terminal's own turn covers it; with a plugin that returns at once the turn
//! ends while the child works.
//!
//! Which root session a terminal runs is recorded nowhere: OpenCode mints the
//! id, and every process of the user writes to the one database. A root in the
//! terminal's folder that was active since its process started is a candidate.
//! It is this terminal's when one of its messages was sent as somebody typed
//! here, or when the command line names it ([`OpencodeWatch::roots`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dashmap::DashMap;
use otto_core::Id;
use otto_transcript::children::CHILD_SILENCE;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};

/// Root sessions and the Otto session whose input started a turn in them.
pub(super) type OpencodeRoots = Arc<DashMap<String, Id>>;

/// OpenCode writes a message down at once; a plugin may look at it first.
const SENT_WITHIN_MS: i64 = 5_000;
/// Input with gaps shorter than this is one span of typing.
const TYPING_GAP_MS: i64 = 3_000;
const MAX_SPANS: usize = 64;
/// The database is the CLI's: give up rather than wait for it.
const BUSY: Duration = Duration::from_millis(200);
const QUERY_LIMIT: Duration = Duration::from_secs(1);

type Stamp = [Option<(u64, SystemTime)>; 2];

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
    /// Children of the candidates whose turn is open.
    open: Vec<Child>,
}

pub(super) struct OpencodeWatch {
    db: PathBuf,
    cwd: String,
    real_cwd: Option<String>,
    since: i64,
    /// The process ran before this watch began: what was typed is not known.
    adopted: bool,
    owner: Id,
    claims: OpencodeRoots,
    /// Spans of input to this terminal: the first moment it can have begun, and
    /// its last.
    typed: Vec<(i64, i64)>,
    noted_at: i64,
    own: BTreeSet<String>,
    stamp: Option<Stamp>,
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
        (owner, claims): (Id, OpencodeRoots),
    ) -> Self {
        if let Some(id) = &named {
            claims.insert(id.clone(), owner.clone());
        }
        Self {
            db,
            cwd: cwd.trim_end_matches('/').to_string(),
            real_cwd: None,
            since: ms(since),
            adopted,
            owner,
            claims,
            typed: Vec::new(),
            noted_at: ms(since),
            own: named.into_iter().collect(),
            stamp: None,
            seen: Seen::default(),
            #[cfg(test)]
            queries: 0,
        }
    }

    /// Fold the time of the terminal's last input, on every tick.
    pub fn note_input(&mut self, last_input: Option<SystemTime>, now: SystemTime) {
        let before = std::mem::replace(&mut self.noted_at, ms(now));
        let Some(at) = last_input.map(ms) else { return };
        match self.typed.last_mut() {
            Some((_, end)) if at <= *end => {}
            Some((_, end)) if at - *end < TYPING_GAP_MS => *end = at,
            _ => self.typed.push((before.min(at), at)),
        }
        if self.typed.len() > MAX_SPANS {
            self.typed.remove(0);
        }
    }

    /// How many agents this terminal's sessions started are working.
    pub async fn poll(&mut self, now: SystemTime) -> usize {
        let stamp = stamp(&self.db).await;
        if stamp[0].is_some() && self.stamp != Some(stamp) {
            let read = tokio::time::timeout(QUERY_LIMIT, self.read(stamp[1].is_none())).await;
            // Unreadable just now: the last answer stands, ask again.
            if let Ok(Ok(seen)) = read {
                self.seen = seen;
                self.stamp = Some(stamp);
            }
        }
        let roots = self.roots();
        let silent = ms(now) - CHILD_SILENCE.as_millis() as i64;
        let oldest = silent.max(self.since - 1);
        let working = |c: &&Child| c.touched > oldest && roots.contains(c.root.as_str());
        self.seen.open.iter().filter(working).count()
    }

    /// The candidates that count as this terminal's. Once one is known to be,
    /// the others are not: this watch saw all input since the process started.
    /// A process adopted from an earlier daemon may have others, so every one
    /// that no other terminal claims counts: a wrong Working ends with the
    /// child, a wrong Idle hides work. Without any input there is none.
    fn roots(&self) -> BTreeSet<&str> {
        let mut roots: BTreeSet<&str> = self.own.iter().map(String::as_str).collect();
        let unsure = self.adopted || (roots.is_empty() && !self.typed.is_empty());
        if unsure {
            let free = |id: &&String| self.claims.get(*id).is_none_or(|o| *o == self.owner);
            roots.extend(self.seen.candidates.iter().filter(free).map(String::as_str));
        }
        roots
    }

    /// `idle`: no write-ahead log, so no CLI has the database open.
    async fn read(&mut self, idle: bool) -> sqlx::Result<Seen> {
        #[cfg(test)]
        {
            self.queries += 1;
        }
        if self.real_cwd.is_none() {
            let real = tokio::fs::canonicalize(&self.cwd).await.ok();
            self.real_cwd = real.map(|p| p.to_string_lossy().into_owned());
        }
        let opts = SqliteConnectOptions::new()
            .filename(&self.db)
            .read_only(true)
            .create_if_missing(false)
            // Otherwise SQLite creates the log's files beside it.
            .immutable(idle)
            .busy_timeout(BUSY);
        let mut db = SqliteConnection::connect_with(&opts).await?;
        let seen = self.read_with(&mut db).await;
        let _ = db.close().await;
        seen
    }

    async fn read_with(&mut self, db: &mut SqliteConnection) -> sqlx::Result<Seen> {
        let candidates: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM session s WHERE parent_id IS NULL AND directory IN (?1, ?2) \
             AND (time_created >= ?3 OR EXISTS (SELECT 1 FROM message m \
             WHERE m.session_id = s.id AND m.time_created >= ?3))",
        )
        .bind(&self.cwd)
        .bind(self.real_cwd.as_ref().unwrap_or(&self.cwd))
        .bind(self.since)
        .fetch_all(&mut *db)
        .await?;
        for root in &candidates {
            if self.own.contains(root) || self.typed.is_empty() {
                continue;
            }
            let sent: Vec<i64> = sqlx::query_scalar(
                "SELECT time_created FROM message WHERE session_id = ? AND time_created >= ? \
                 AND json_extract(data, '$.role') = 'user'",
            )
            .bind(root)
            .bind(self.typed[0].0)
            .fetch_all(&mut *db)
            .await?;
            let here = |at: &i64| {
                let mut spans = self.typed.iter();
                spans.any(|(from, to)| from <= at && *at <= to + SENT_WITHIN_MS)
            };
            if sent.iter().any(here) {
                self.own.insert(root.clone());
                self.claims.insert(root.clone(), self.owner.clone());
            }
        }
        let mut open = Vec::new();
        let named = self.own.iter().filter(|id| !candidates.contains(id));
        for root in candidates.iter().chain(named) {
            open.extend(open_children(db, root).await?);
        }
        Ok(Seen { candidates, open })
    }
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
