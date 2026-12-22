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
    shared: OpencodeRoots,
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
        let shared = OpencodeRoots::default();
        Self {
            dir,
            db,
            shared,
            n: 0,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("opencode.db")
    }

    fn watch(&self) -> OpencodeWatch {
        self.watch_as(false, None)
    }

    fn watch_as(&self, adopted: bool, named: Option<&str>) -> OpencodeWatch {
        let shared = Arc::clone(&self.shared);
        let named = named.map(str::to_string);
        OpencodeWatch::new(self.path(), CWD, at(0), adopted, named, shared)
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

    /// A person's message.
    async fn prompt(&mut self, session: &str, s: i64) {
        let text = serde_json::json!({"type": "text", "text": "Go."});
        self.user(session, s, text).await;
    }

    async fn user(&mut self, session: &str, s: i64, part: serde_json::Value) {
        self.message(session, s, serde_json::json!({"role": "user"}))
            .await;
        let message = format!("msg_{:04}", self.n);
        self.part_of(&message, session, s, part).await;
    }

    /// What wakes the parent when its agent is done: OpenCode's own form, and
    /// that of the plugin whose task tool returns at once.
    async fn machine_message(&mut self, session: &str, s: i64, form: usize) {
        let part = [
            serde_json::json!({"type": "text", "synthetic": true, "text": "Done."}),
            serde_json::json!({"type": "text", "text":
                "<system-reminder>\nDone.\n</system-reminder>\n<!-- OMO_INTERNAL_INITIATOR -->"}),
            serde_json::json!({"type": "compaction", "auto": true}),
        ];
        self.user(session, s, part[form].clone()).await;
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
        self.part_of("m", session, s, serde_json::json!({})).await;
    }

    async fn part_of(&mut self, message: &str, session: &str, s: i64, data: serde_json::Value) {
        self.n += 1;
        sqlx::query("INSERT INTO part VALUES (?, ?, ?, ?, ?, ?)")
            .bind(format!("prt_{:04}", self.n))
            .bind(message)
            .bind(session)
            .bind(ms(at(s)))
            .bind(ms(at(s)))
            .bind(data.to_string())
            .execute(&mut self.db)
            .await
            .unwrap();
    }

    /// Somebody sends a message from `w`'s terminal, which starts `root`.
    async fn send(&mut self, w: &mut OpencodeWatch, root: &str, s: i64) {
        w.note_input(None, None, at(s - 1));
        self.session(root, None, s).await;
        self.prompt(root, s).await;
        enters(w, s, s + 1);
    }
}

/// The tick at second `s`: nobody ever typed.
fn rests(w: &mut OpencodeWatch, s: i64) {
    w.note_input(None, None, at(s));
}

/// The tick at second `s`: Enter was pressed at second `enter`.
fn enters(w: &mut OpencodeWatch, enter: i64, s: i64) {
    w.note_input(Some(at(enter)), Some(at(enter)), at(s));
}

#[tokio::test]
async fn a_child_works_until_its_last_reply() {
    let mut db = Db::new().await;
    let mut w = db.watch();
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
    use crate::manager::status_classify::{Clock, Reading};
    let mut db = Db::new().await;
    let mut probe = ChildProbe::opencode(db.watch());
    let zero = std::time::Instant::now();
    let clock = |s: i64| Clock {
        now: zero + Duration::from_secs(s as u64),
        wall: at(s),
    };
    let reading = |moved, enter| Reading {
        current: otto_core::domain::SessionStatus::Idle,
        moved,
        last_input: enter,
        last_enter: enter,
        quiet_for: Duration::ZERO,
        burst: false,
        touched: true,
    };
    assert_eq!(probe.working(None, &reading(true, None), clock(1)).await, 0);
    db.session("other", None, 2).await;
    db.prompt("other", 2).await;
    db.session("stranger", Some("other"), 2).await;
    assert_eq!(probe.working(None, &reading(true, None), clock(3)).await, 0);
    db.session("root", None, 20).await;
    db.prompt("root", 20).await;
    let typed = Some(clock(20).now);
    assert_eq!(
        probe.working(None, &reading(true, None), clock(19)).await,
        0
    );
    let r = reading(false, typed);
    assert_eq!(probe.working(None, &r, clock(21)).await, 0, "not read");
    db.session("kid", Some("root"), 22).await;
    let r = reading(true, typed);
    assert_eq!(
        probe.working(None, &r, clock(25)).await,
        1,
        "not other's too"
    );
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
        let children = ChildProbe::opencode(db.watch());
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
    let mut w = db.watch();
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
    let (mut a, mut b) = (db.watch(), db.watch());
    db.send(&mut a, "root-a", 5).await;
    rests(&mut b, 6);
    db.session("kid", Some("root-a"), 7).await;
    assert_eq!((a.poll(at(8)).await, b.poll(at(8)).await), (1, 0));
    // Both have a session now.
    db.send(&mut b, "root-b", 30).await;
    enters(&mut a, 5, 31);
    assert_eq!((a.poll(at(32)).await, b.poll(at(32)).await), (1, 0));
    db.session("kid-b", Some("root-b"), 33).await;
    db.reply("kid", 34, "stop").await;
    assert_eq!((a.poll(at(35)).await, b.poll(at(35)).await), (0, 1));
}

/// Somebody types in one terminal for a minute. Meanwhile an agent of the other
/// one ends, and a message no person wrote wakes its parent.
#[tokio::test]
async fn typing_here_does_not_take_another_terminals_session() {
    for form in 0..3 {
        let mut db = Db::new().await;
        let (mut a, mut b) = (db.watch(), db.watch());
        db.send(&mut a, "root-a", 5).await;
        db.send(&mut b, "root-b", 20).await;
        db.session("kid-b", Some("root-b"), 22).await;
        for s in (28..160).step_by(2) {
            // A letter every tick, and Enter right before that message.
            let typed = (40..=100).contains(&s).then(|| at(s));
            let enter = [5, 40, 68][usize::from(s >= 40) + usize::from(s >= 68)];
            a.note_input(typed, Some(at(enter)), at(s));
            enters(&mut b, 20, s);
            if s == 70 {
                db.machine_message("root-b", 69, form).await;
            }
            let counts = (a.poll(at(s)).await, b.poll(at(s)).await);
            assert_eq!(counts, (0, 1), "form {form}, {s} s");
        }
    }
}

/// The same right after a daemon restart, before anyone types in the other
/// terminal: it must not read idle while its agent works.
#[tokio::test]
async fn a_kept_terminal_does_not_lose_its_agents_to_typing_elsewhere() {
    for form in 0..3 {
        let mut db = Db::new().await;
        for root in ["root-a", "root-b"] {
            db.session(root, None, 5).await;
            db.prompt(root, 5).await;
        }
        db.session("kid-b", Some("root-b"), 6).await;
        let mut a = db.watch_as(true, None);
        let mut b = db.watch_as(true, None);
        for s in (28..160).step_by(2) {
            let typed = (40..=100).contains(&s).then(|| at(s));
            a.note_input(typed, typed, at(s));
            rests(&mut b, s);
            if s == 70 {
                db.machine_message("root-b", 69, form).await;
            }
            a.poll(at(s)).await;
            assert_eq!(b.poll(at(s)).await, 1, "form {form}, {s} s");
        }
    }
}

/// Two terminals of one folder, `cwds`, get their prompts in turn: Enter in A
/// at 5000 ms and in B at `enter_b`. The `messages` of both come some time
/// after. `told`: it is clear which terminal sent which.
async fn two_prompts(cwds: [&str; 2], enter_b: i64, messages: [i64; 2], told: bool) {
    let ms_at = |t: i64| at(0) + Duration::from_millis(t as u64);
    let mut db = Db::new().await;
    let [mut a, mut b] = cwds.map(|cwd| {
        let shared = Arc::clone(&db.shared);
        OpencodeWatch::new(db.path(), cwd, at(0), false, None, shared)
    });
    // Both tick from the start, long before the first Enter.
    assert_eq!((a.poll(at(1)).await, b.poll(at(1)).await), (0, 0));
    for (root, t) in [("root-a", messages[0]), ("root-b", messages[1])] {
        db.session_in(root, None, cwds[1], 5).await;
        db.prompt(root, 5).await;
        sqlx::query("UPDATE message SET time_created = ? WHERE session_id = ?")
            .bind(ms(ms_at(t)))
            .bind(root)
            .execute(&mut db.db)
            .await
            .unwrap();
    }
    for (w, enter) in [(&mut a, 5_000), (&mut b, enter_b)] {
        rests(w, 4);
        w.note_input(Some(ms_at(enter)), Some(ms_at(enter)), at(8));
    }
    db.session_in("kid-b", Some("root-b"), cwds[1], 9).await;
    for s in (10..40).step_by(2) {
        let what = format!("Enter {enter_b}, messages {messages:?}, {s} s");
        assert_eq!(b.poll(at(s)).await, 1, "{what}");
        let counted = a.poll(at(s)).await;
        if s >= 14 {
            assert_eq!(counted, usize::from(!told), "{what}");
        }
    }
    // The next message settles it.
    db.prompt("root-b", 50).await;
    enters(&mut b, 50, 51);
    enters(&mut a, 5, 51);
    assert_eq!(b.poll(at(56)).await, 1);
    assert_eq!(a.poll(at(56)).await, 0);
}

#[tokio::test]
async fn prompts_a_moment_apart_are_told_apart() {
    for (enter_b, messages) in [
        (5_300, [5_100, 5_400]),
        (5_100, [5_050, 5_200]),
        (5_700, [5_165, 5_865]),
    ] {
        two_prompts([CWD, CWD], enter_b, messages, true).await;
    }
}

/// A's message comes after B's Enter: it can be from either terminal.
#[tokio::test]
async fn a_late_message_does_not_swap_two_terminals() {
    for (enter_b, messages) in [
        (5_100, [5_400, 5_200]),
        (5_700, [5_750, 6_450]),
        (5_700, [5_800, 5_900]),
        (6_500, [7_000, 8_500]),
    ] {
        two_prompts([CWD, CWD], enter_b, messages, false).await;
    }
}

/// One folder under two names.
#[cfg(unix)]
#[tokio::test]
async fn terminals_of_a_linked_folder_know_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let real = tokio::fs::canonicalize(dir.path())
        .await
        .unwrap()
        .join("repo");
    let link = real.with_file_name("link");
    tokio::fs::create_dir(&real).await.unwrap();
    tokio::fs::symlink(&real, &link).await.unwrap();
    let cwds = [link.to_str().unwrap(), real.to_str().unwrap()];
    two_prompts(cwds, 5_700, [5_800, 6_500], false).await;
}

/// OpenCode can open the session of another terminal. One message proves
/// little, two that the other terminal did not send do.
#[tokio::test]
async fn a_terminal_that_goes_on_in_anothers_session_counts_its_agents() {
    let mut db = Db::new().await;
    let (mut a, mut b) = (db.watch(), db.watch());
    db.send(&mut a, "root-a", 5).await;
    db.send(&mut b, "root-b", 20).await;
    enters(&mut a, 5, 24);
    assert_eq!((a.poll(at(25)).await, b.poll(at(25)).await), (0, 0));
    db.session("kid", Some("root-a"), 26).await;
    for (s, seen) in [(30, 0), (50, 1)] {
        db.prompt("root-a", s).await;
        enters(&mut b, s, s + 1);
        enters(&mut a, 5, s + 1);
        assert_eq!(b.poll(at(s + 6)).await, seen, "{s} s");
    }
    assert_eq!(a.poll(at(60)).await, 1, "it may still show it");
    // A terminal that is gone claims nothing.
    drop(b);
    assert_eq!(db.shared.claims.len(), 0);
}

/// A row in Otto's own database.
async fn row() -> (SessionsRepo, Session) {
    let (_, repo, ws, user) = crate::manager::tests::test_manager().await;
    let new = otto_state::NewSession {
        workspace_id: ws.id,
        kind: otto_core::domain::SessionKind::Agent,
        provider: "opencode".into(),
        title: "t".into(),
        cwd: CWD.into(),
        provider_session_id: None,
        connection_id: None,
        created_by: user,
        meta: serde_json::json!({}),
    };
    let session = repo.create(new).await.unwrap();
    (repo, session)
}

/// A daemon restart: the process goes on, and nobody types afterwards.
#[tokio::test]
async fn a_kept_terminal_still_knows_its_session() {
    let mut db = Db::new().await;
    let ((repo_a, row_a), (repo_b, row_b)) = (row().await, row().await);
    let mut a = db.watch().kept_in(&repo_a, &row_a);
    let mut b = db.watch().kept_in(&repo_b, &row_b);
    db.send(&mut a, "root-a", 5).await;
    db.send(&mut b, "root-b", 20).await;
    enters(&mut a, 5, 22);
    db.session("kid-b", Some("root-b"), 22).await;
    assert_eq!((a.poll(at(26)).await, b.poll(at(26)).await), (0, 1));

    db.shared = OpencodeRoots::default();
    let row_a = repo_a.get(&row_a.id).await.unwrap();
    let row_b = repo_b.get(&row_b.id).await.unwrap();
    let mut a = db.watch_as(true, None).kept_in(&repo_a, &row_a);
    let mut b = db.watch_as(true, None).kept_in(&repo_b, &row_b);
    assert_eq!((a.poll(at(60)).await, b.poll(at(60)).await), (0, 1));
    // Another process of the same session starts without them.
    let new = Arc::clone(&db.shared);
    let new = OpencodeWatch::new(db.path(), CWD, at(70), false, None, new);
    assert!(new.kept_in(&repo_b, &row_b).own.is_empty());
}

/// Otto's own threads run in the same database, and in no terminal.
#[tokio::test]
async fn the_agents_of_a_structured_thread_are_not_a_terminals() {
    let mut db = Db::new().await;
    db.session("ses_thread", None, 5).await;
    db.prompt("ses_thread", 5).await;
    db.session("kid", Some("ses_thread"), 6).await;
    let (repo, row) = row().await;
    let mut w = db.watch_as(true, None).kept_in(&repo, &row);
    assert_eq!(w.poll(at(8)).await, 1);
    sqlx::query(
        "INSERT INTO agent_runtime_sessions (id, workspace_id, provider, title, cwd, \
         native_thread_id, created_by, created_at, last_active_at) \
         VALUES ('t', ?, 'opencode', 't', ?, 'ses_thread', ?, '', '')",
    )
    .bind(&row.workspace_id)
    .bind(CWD)
    .bind(&row.created_by)
    .execute(&repo.pool())
    .await
    .unwrap();
    db.reply("ses_thread", 9, "stop").await;
    assert_eq!(w.poll(at(10)).await, 0);
}

/// The terminal stands still from the last answer on, and the agent appears a
/// moment later: it is seen before the row may leave Working.
#[tokio::test]
async fn the_last_look_before_idle_is_a_fresh_one() {
    use crate::manager::child_agents::ChildProbe;
    use crate::manager::status_classify::{tests::Ticks, Judge};
    use otto_core::domain::SessionStatus::Working;
    let mut db = Db::new().await;
    let children = ChildProbe::opencode(db.watch());
    let mut t = Ticks::new(Judge::new("opencode", None, Some(children)), at(0));
    t.tick(2, false).await;
    t.input = Some(4);
    db.session("root", None, 4).await;
    db.prompt("root", 4).await;
    for s in (4..=20).step_by(2) {
        assert_eq!(t.tick(s, true).await.status, Working);
    }
    db.session("kid", Some("root"), 21).await;
    for s in (22..60).step_by(2) {
        assert_eq!(t.tick(s, false).await.status, Working, "{s} s");
    }
}

/// Typed something that no message follows: it may be the one that started the
/// other session, so its child counts, unless another terminal claims it.
#[tokio::test]
async fn a_terminal_otto_cannot_place_counts_the_child_nobody_claims() {
    let mut db = Db::new().await;
    let mut a = db.watch();
    db.session("root", None, 40).await;
    db.prompt("root", 40).await;
    db.session("kid", Some("root"), 41).await;
    assert_eq!(a.poll(at(42)).await, 0, "nobody typed here");
    enters(&mut a, 10, 43);
    assert_eq!(a.poll(at(44)).await, 1);
    let mut b = db.watch();
    rests(&mut b, 39);
    enters(&mut b, 40, 41);
    assert_eq!(b.poll(at(45)).await, 1);
    assert_eq!(a.poll(at(46)).await, 0, "it is the other terminal's");
}

#[tokio::test]
async fn a_terminal_kept_through_a_daemon_restart_still_counts_its_children() {
    let mut db = Db::new().await;
    db.session("root", None, 5).await;
    db.prompt("root", 5).await;
    db.session("kid", Some("root"), 6).await;
    let mut w = db.watch_as(true, None);
    assert_eq!(w.poll(at(100)).await, 1);
}

#[tokio::test]
async fn a_resumed_session_counts_only_what_this_process_started() {
    let mut db = Db::new().await;
    // Cut off with the earlier process.
    db.session("root", None, -9000).await;
    db.session("old", Some("root"), -8000).await;
    db.prompt("old", -8000).await;
    let mut w = db.watch();
    rests(&mut w, 3);
    db.prompt("root", 4).await;
    enters(&mut w, 4, 5);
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
    let mut w = db.watch_as(false, Some("ses_1"));
    assert_eq!(w.poll(at(7)).await, 1);
}

#[tokio::test]
async fn a_session_in_another_folder_is_not_the_terminals() {
    let mut db = Db::new().await;
    let mut w = db.watch();
    enters(&mut w, 5, 6);
    db.session_in("root", None, "/work/other", 5).await;
    db.prompt("root", 5).await;
    db.session_in("kid", Some("root"), "/work/other", 6).await;
    assert_eq!(w.poll(at(7)).await, 0);
}

#[tokio::test]
async fn a_silent_child_is_let_go_and_an_unchanged_database_is_not_read() {
    let mut db = Db::new().await;
    let mut w = db.watch();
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
    let mut w = db.watch();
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
    let mut w = db.watch_as(true, None);
    let Db { dir, db, .. } = db;
    db.close().await.unwrap();
    assert_eq!(w.poll(at(9)).await, 0);
    assert_eq!(w.queries, 1);
    for beside in ["opencode.db-wal", "opencode.db-shm"] {
        assert!(!dir.path().join(beside).exists(), "{beside}");
    }

    let none = dir.path().join("none.db");
    let mut w = OpencodeWatch::new(
        none.clone(),
        CWD,
        at(0),
        true,
        None,
        OpencodeRoots::default(),
    );
    assert_eq!(w.poll(at(9)).await, 0);
    assert!(!none.exists());
}
