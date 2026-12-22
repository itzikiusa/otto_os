//! The children of an OpenCode terminal, read from an invented database with the
//! rows OpenCode 1.19.5 writes.

use super::*;
use sqlx::sqlite::SqliteJournalMode;

const CWD: &str = "/work/repo";

/// Time in the fixture: seconds after the process started.
fn at(s: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs((1_790_000_000 + s) as u64)
}

struct Db {
    dir: tempfile::TempDir,
    db: SqliteConnection,
    claims: OpencodeRoots,
    n: i64,
}

impl Db {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let opts = SqliteConnectOptions::new()
            .filename(dir.path().join("opencode.db"))
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let mut db = SqliteConnection::connect_with(&opts).await.unwrap();
        for sql in [
            "CREATE TABLE session (id text PRIMARY KEY, parent_id text, directory text NOT NULL, \
             time_created integer NOT NULL, time_updated integer NOT NULL)",
            "CREATE TABLE message (id text PRIMARY KEY, session_id text NOT NULL, \
             time_created integer NOT NULL, time_updated integer NOT NULL, data text NOT NULL)",
            "CREATE TABLE part (id text PRIMARY KEY, message_id text NOT NULL, \
             session_id text NOT NULL, time_created integer NOT NULL, \
             time_updated integer NOT NULL, data text NOT NULL)",
        ] {
            sqlx::query(sql).execute(&mut db).await.unwrap();
        }
        let claims = OpencodeRoots::default();
        Self {
            dir,
            db,
            claims,
            n: 0,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("opencode.db")
    }

    fn watch(&self, owner: &str) -> OpencodeWatch {
        self.watch_as(owner, false, None)
    }

    fn watch_as(&self, owner: &str, adopted: bool, named: Option<&str>) -> OpencodeWatch {
        let who = (Id::from(owner), Arc::clone(&self.claims));
        let named = named.map(str::to_string);
        OpencodeWatch::new(self.path(), CWD, at(0), adopted, named, who)
    }

    async fn session_in(&mut self, id: &str, parent: Option<&str>, dir: &str, s: i64) {
        sqlx::query("INSERT INTO session VALUES (?, ?, ?, ?, ?)")
            .bind(id)
            .bind(parent)
            .bind(dir)
            .bind(ms(at(s)))
            .bind(ms(at(s)))
            .execute(&mut self.db)
            .await
            .unwrap();
    }

    async fn session(&mut self, id: &str, parent: Option<&str>, s: i64) {
        self.session_in(id, parent, CWD, s).await;
    }

    async fn message(&mut self, session: &str, s: i64, data: serde_json::Value) {
        self.n += 1;
        sqlx::query("INSERT INTO message VALUES (?, ?, ?, ?, ?)")
            .bind(format!("msg_{:04}", self.n))
            .bind(session)
            .bind(ms(at(s)))
            .bind(ms(at(s)))
            .bind(data.to_string())
            .execute(&mut self.db)
            .await
            .unwrap();
    }

    async fn prompt(&mut self, session: &str, s: i64) {
        self.message(session, s, serde_json::json!({"role": "user"}))
            .await;
    }

    /// A finished reply; "tool-calls" goes on after the tools ran.
    async fn reply(&mut self, session: &str, s: i64, finish: &str) {
        let data = serde_json::json!({
            "role": "assistant", "finish": finish,
            "time": {"created": ms(at(s)), "completed": ms(at(s))}
        });
        self.message(session, s, data).await;
    }

    async fn part(&mut self, session: &str, s: i64) {
        self.n += 1;
        sqlx::query("INSERT INTO part VALUES (?, 'm', ?, ?, ?, '{}')")
            .bind(format!("prt_{:04}", self.n))
            .bind(session)
            .bind(ms(at(s)))
            .bind(ms(at(s)))
            .execute(&mut self.db)
            .await
            .unwrap();
    }

    /// Somebody sends a message from `w`'s terminal, which starts `root`.
    async fn send(&mut self, w: &mut OpencodeWatch, root: &str, s: i64) {
        w.note_input(None, at(s - 1));
        self.session(root, None, s).await;
        self.prompt(root, s).await;
        w.note_input(Some(at(s)), at(s + 1));
    }
}

#[tokio::test]
async fn a_child_works_until_its_last_reply() {
    let mut db = Db::new().await;
    let mut w = db.watch("a");
    assert_eq!(w.poll(at(1)).await, 0);
    db.send(&mut w, "root", 5).await;
    assert_eq!(w.poll(at(6)).await, 0);
    // The plugin's task tool returns at once: the parent's turn is over.
    db.session("kid", Some("root"), 8).await;
    assert_eq!(w.poll(at(9)).await, 1, "launched, wrote nothing yet");
    db.prompt("kid", 9).await;
    db.reply("root", 10, "stop").await;
    assert_eq!(w.poll(at(11)).await, 1);
    let writing = serde_json::json!({"role": "assistant", "time": {"created": ms(at(12))}});
    db.message("kid", 12, writing).await;
    assert_eq!(w.poll(at(13)).await, 1);
    db.reply("kid", 14, "tool-calls").await;
    assert_eq!(w.poll(at(15)).await, 1, "goes on after its tools");
    db.reply("kid", 60, "stop").await;
    assert_eq!(w.poll(at(61)).await, 0);
    db.prompt("kid", 70).await;
    assert_eq!(w.poll(at(71)).await, 1, "asked again");
    let error = serde_json::json!({
        "role": "assistant", "error": {"name": "MessageAbortedError"},
        "time": {"created": ms(at(72)), "completed": ms(at(72))}
    });
    db.message("kid", 72, error).await;
    assert_eq!(w.poll(at(73)).await, 0);
}

/// The probe hands the terminal's input on, also on the ticks it does not read.
#[tokio::test]
async fn the_probe_tells_the_watch_when_somebody_typed() {
    use crate::manager::child_agents::ChildProbe;
    use crate::manager::status_classify::Clock;
    let mut db = Db::new().await;
    let mut probe = ChildProbe::opencode(db.watch("a"));
    let zero = std::time::Instant::now();
    let clock = |s: i64| Clock {
        now: zero + Duration::from_secs(s as u64),
        wall: at(s),
    };
    assert_eq!(probe.working(None, true, None, clock(1)).await, 0);
    db.session("other", None, 2).await;
    db.prompt("other", 2).await;
    db.session("stranger", Some("other"), 2).await;
    assert_eq!(probe.working(None, true, None, clock(3)).await, 0);
    db.session("root", None, 20).await;
    db.prompt("root", 20).await;
    let typed = Some(clock(20).now);
    assert_eq!(probe.working(None, false, typed, clock(21)).await, 0);
    db.session("kid", Some("root"), 22).await;
    assert_eq!(probe.working(None, true, typed, clock(23)).await, 1);
}

/// A recorded run with the plugin whose task tool returns at once: the parent's
/// turn ends at 17 s, its child works on until 64 s and wakes it. Times are in
/// milliseconds after the prompt.
#[tokio::test]
async fn a_session_works_without_a_gap_while_its_agent_does() {
    use crate::manager::child_agents::ChildProbe;
    use crate::manager::status_classify::{tests::Ticks, Judge};
    use otto_core::domain::SessionStatus::{Idle, Working};
    const PROMPT: i64 = 50;
    // Session, message, when it began, when it was done, its finish.
    let user = |s, id, t| (t, s, id, t, None);
    let turns = [
        user("root", "r0", 165),
        (401, "root", "r1", 14336, Some("tool-calls")),
        user("kid", "k0", 14110),
        (14242, "kid", "k1", 62402, Some("tool-calls")),
        (14343, "root", "r2", 16989, Some("stop")),
        (62403, "kid", "k2", 64375, Some("stop")),
        user("root", "r3", 64387),
        (64399, "root", "r4", 66815, Some("tool-calls")),
        (66821, "root", "r5", 68418, Some("stop")),
    ];
    // Both phases of the 2 s tick.
    for phase in [0, 1] {
        let mut db = Db::new().await;
        let children = ChildProbe::opencode(db.watch("a"));
        let judge = Judge::new("opencode", None, Some(children));
        let mut t = Ticks::new(judge, at(0));
        let mut done = Vec::new();
        for s in (phase..140).step_by(2) {
            let now = (s - PROMPT) * 1000;
            if now >= 0 && !done.contains(&"root") {
                t.input = Some(PROMPT as u64);
                db.session("root", None, PROMPT).await;
                done.push("root");
            }
            if now >= 14004 && !done.contains(&"kid") {
                db.session("kid", Some("root"), PROMPT + 14).await;
                done.push("kid");
            }
            for (began, session, id, end, finish) in turns {
                if began > now {
                    continue;
                }
                let (over, wall) = (end <= now, |t: i64| ms(at(PROMPT)) + t);
                let mut data =
                    serde_json::json!({"role": "user", "time": {"created": wall(began)}});
                if let Some(finish) = finish {
                    data["role"] = "assistant".into();
                    if over {
                        data["finish"] = finish.into();
                        data["time"]["completed"] = wall(end).into();
                    }
                }
                sqlx::query("INSERT OR REPLACE INTO message VALUES (?, ?, ?, ?, ?)")
                    .bind(id)
                    .bind(session)
                    .bind(wall(began))
                    .bind(wall(if over { end } else { began }))
                    .bind(data.to_string())
                    .execute(&mut db.db)
                    .await
                    .unwrap();
            }
            // The screen moves while the parent's own turn runs.
            let own = (0..=17_000).contains(&now) || (64_387..=68_500).contains(&now);
            let v = t.tick(s as u64, own).await;
            if (0..=68_500).contains(&now) {
                assert_eq!(v.status, Working, "{now} ms after the prompt");
            } else if !(0..80_000).contains(&now) {
                assert_eq!(v.status, Idle, "{now} ms after the prompt");
            }
        }
    }
}

#[tokio::test]
async fn a_child_of_a_child_counts() {
    let mut db = Db::new().await;
    let mut w = db.watch("a");
    db.send(&mut w, "root", 5).await;
    db.session("kid", Some("root"), 6).await;
    db.session("grandkid", Some("kid"), 7).await;
    assert_eq!(w.poll(at(8)).await, 2);
    db.reply("kid", 9, "stop").await;
    assert_eq!(w.poll(at(10)).await, 1);
}

#[tokio::test]
async fn two_terminals_in_one_folder_are_told_apart() {
    let mut db = Db::new().await;
    let (mut a, mut b) = (db.watch("a"), db.watch("b"));
    db.send(&mut a, "root-a", 5).await;
    b.note_input(None, at(6));
    db.session("kid", Some("root-a"), 7).await;
    assert_eq!((a.poll(at(8)).await, b.poll(at(8)).await), (1, 0));
    // Both have a session now.
    db.send(&mut b, "root-b", 30).await;
    a.note_input(Some(at(5)), at(31));
    assert_eq!((a.poll(at(32)).await, b.poll(at(32)).await), (1, 0));
    db.session("kid-b", Some("root-b"), 33).await;
    db.reply("kid", 34, "stop").await;
    assert_eq!((a.poll(at(35)).await, b.poll(at(35)).await), (0, 1));
}

/// Typed something that no message follows: it may be the one that started the
/// other session, so its child counts, unless another terminal claims it.
#[tokio::test]
async fn a_terminal_otto_cannot_place_counts_the_child_nobody_claims() {
    let mut db = Db::new().await;
    let mut a = db.watch("a");
    db.session("root", None, 40).await;
    db.prompt("root", 40).await;
    db.session("kid", Some("root"), 41).await;
    assert_eq!(a.poll(at(42)).await, 0, "nobody typed here");
    a.note_input(Some(at(10)), at(43));
    assert_eq!(a.poll(at(44)).await, 1);
    let mut b = db.watch("b");
    b.note_input(None, at(39));
    b.note_input(Some(at(40)), at(41));
    assert_eq!(b.poll(at(45)).await, 1);
    assert_eq!(a.poll(at(46)).await, 0, "it is the other terminal's");
}

#[tokio::test]
async fn a_terminal_kept_through_a_daemon_restart_still_counts_its_children() {
    let mut db = Db::new().await;
    db.session("root", None, 5).await;
    db.prompt("root", 5).await;
    db.session("kid", Some("root"), 6).await;
    let mut w = db.watch_as("a", true, None);
    assert_eq!(w.poll(at(100)).await, 1);
}

#[tokio::test]
async fn a_resumed_session_counts_only_what_this_process_started() {
    let mut db = Db::new().await;
    // Cut off with the earlier process.
    db.session("root", None, -9000).await;
    db.session("old", Some("root"), -8000).await;
    db.prompt("old", -8000).await;
    let mut w = db.watch("a");
    w.note_input(None, at(3));
    db.prompt("root", 4).await;
    w.note_input(Some(at(4)), at(5));
    assert_eq!(w.poll(at(6)).await, 0);
    db.session("kid", Some("root"), 7).await;
    assert_eq!(w.poll(at(8)).await, 1);
}

#[tokio::test]
async fn a_session_named_on_the_command_line_is_the_terminals() {
    let args = |a: &[&str]| named_session(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(args(&["--auto", "-s", "ses_1"]).as_deref(), Some("ses_1"));
    assert_eq!(args(&["--session", "ses_1"]).as_deref(), Some("ses_1"));
    assert_eq!(args(&["--session=ses_1"]).as_deref(), Some("ses_1"));
    assert_eq!(args(&["--auto", "-s"]), None);
    let mut db = Db::new().await;
    db.session("ses_1", None, -9000).await;
    db.session("kid", Some("ses_1"), 5).await;
    db.session("other", None, 5).await;
    db.session("stranger", Some("other"), 6).await;
    let mut w = db.watch_as("a", false, Some("ses_1"));
    assert_eq!(w.poll(at(7)).await, 1);
}

#[tokio::test]
async fn a_session_in_another_folder_is_not_the_terminals() {
    let mut db = Db::new().await;
    let mut w = db.watch("a");
    w.note_input(Some(at(5)), at(6));
    db.session_in("root", None, "/work/other", 5).await;
    db.prompt("root", 5).await;
    db.session_in("kid", Some("root"), "/work/other", 6).await;
    assert_eq!(w.poll(at(7)).await, 0);
}

#[tokio::test]
async fn a_silent_child_is_let_go_and_an_unchanged_database_is_not_read() {
    let mut db = Db::new().await;
    let mut w = db.watch("a");
    db.send(&mut w, "root", 5).await;
    db.session("kid", Some("root"), 6).await;
    // Only its parts move while it works.
    db.part("kid", 100).await;
    let silence = CHILD_SILENCE.as_secs() as i64;
    assert_eq!(w.poll(at(101)).await, 1);
    let read = w.queries;
    assert_eq!(w.poll(at(99 + silence)).await, 1);
    assert_eq!(w.poll(at(100 + silence)).await, 0);
    assert_eq!(w.queries, read);
}

/// The CLI writes while Otto reads, and a read that fails changes nothing.
#[tokio::test]
async fn the_database_stays_the_clis() {
    let mut db = Db::new().await;
    let mut w = db.watch("a");
    db.send(&mut w, "root", 5).await;
    db.session("kid", Some("root"), 6).await;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut db.db)
        .await
        .unwrap();
    db.reply("kid", 7, "stop").await;
    assert_eq!(w.poll(at(8)).await, 1, "not committed yet");
    sqlx::query("COMMIT").execute(&mut db.db).await.unwrap();
    assert_eq!(w.poll(at(9)).await, 0);

    // No CLI runs: reading leaves nothing beside the database.
    let mut w = db.watch_as("a", true, None);
    let Db { dir, db, .. } = db;
    db.close().await.unwrap();
    assert_eq!(w.poll(at(9)).await, 0);
    assert_eq!(w.queries, 1);
    for beside in ["opencode.db-wal", "opencode.db-shm"] {
        assert!(!dir.path().join(beside).exists(), "{beside}");
    }

    let who = (Id::from("x"), OpencodeRoots::default());
    let none = dir.path().join("none.db");
    let mut w = OpencodeWatch::new(none.clone(), CWD, at(0), true, None, who);
    assert_eq!(w.poll(at(9)).await, 0);
    assert!(!none.exists());
}
