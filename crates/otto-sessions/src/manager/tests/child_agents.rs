//! A session is Working while an agent it started is working.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use super::*;
use crate::manager::child_agents::{AgentsRunning, ChildProbe, Settle, CHILD_SETTLE};
use crate::manager::status_classify::tests::probe;
use crate::manager::status_classify::{Clock, HookMarks, Judge, Reading, ScreenTracker, Verdict};
use SessionStatus::{Idle, Working};

/// The files of an invented Claude session and the classifier that reads them,
/// on a clock the test moves tick by tick.
struct Replay {
    dir: tempfile::TempDir,
    judge: Judge,
    screen: ScreenTracker,
    status: SessionStatus,
    start: Clock,
    secs: u64,
}

impl Replay {
    async fn new() -> Self {
        Self::started_at(0).await
    }

    /// The process started `secs` into the replay.
    async fn started_at(secs: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("sid.jsonl");
        std::fs::write(&parent, "").unwrap();
        // Whole seconds: the lines carry no fractions.
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000);
        let start = Clock {
            now: Instant::now(),
            wall,
        };
        let transcript = probe("claude", &parent).await;
        let since = wall + Duration::from_secs(secs);
        let session = transcript.session.clone();
        let repo = transcript.repo.clone();
        let children = ChildProbe::new("claude", session, repo, since, false);
        Self {
            judge: Judge::new("claude", Some(transcript), children),
            screen: ScreenTracker::default(),
            status: SessionStatus::Running,
            dir,
            start,
            secs: 0,
        }
    }

    fn append(&self, path: PathBuf, line: serde_json::Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let wall = self.start.wall + Duration::from_secs(self.secs);
        let mut line = line;
        line["timestamp"] = chrono::DateTime::<chrono::Utc>::from(wall)
            .to_rfc3339()
            .into();
        let mut f = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
        f.set_modified(wall).unwrap();
    }

    fn say(&self, path: PathBuf, role: &str, block: serde_json::Value, stop: Option<&str>) {
        let message = serde_json::json!({"role": role, "content": [block], "stop_reason": stop});
        self.append(path, serde_json::json!({"type": role, "message": message}));
    }

    fn parent(&self) -> PathBuf {
        self.dir.path().join("sid.jsonl")
    }

    fn child(&self, id: &str) -> PathBuf {
        let name = format!("agent-{id}.jsonl");
        self.dir.path().join("sid/subagents").join(name)
    }

    fn prompt(&self, path: PathBuf) {
        self.say(path, "user", text("go"), None);
    }

    fn tool(&self, path: PathBuf) {
        let call = serde_json::json!({"type": "tool_use", "id": "t", "name": "Bash", "input": {}});
        self.say(path, "assistant", call, Some("tool_use"));
    }

    fn reply(&self, path: PathBuf, words: &str) {
        self.say(path, "assistant", text(words), Some("end_turn"));
    }

    /// One 2 s status tick.
    async fn tick(&mut self) -> Verdict {
        self.secs += 2;
        let gone = Duration::from_secs(self.secs);
        let clock = Clock {
            now: self.start.now + gone,
            wall: self.start.wall + gone,
        };
        let reading = Reading {
            current: self.status,
            moved: true,
            last_input: None,
            last_enter: None,
            quiet_for: Duration::ZERO,
            burst: false,
            touched: true,
        };
        let hooks = HookMarks::default();
        let v = self
            .judge
            .decide(&reading, &self.screen, &hooks, clock)
            .await;
        self.status = v.status;
        v
    }

    /// Every tick of the next `secs` seconds reads `status` with `shown`
    /// agents as its reason.
    async fn all(&mut self, secs: u64, status: SessionStatus, shown: usize) {
        for _ in 0..secs / 2 {
            let v = self.tick().await;
            assert_eq!(
                (v.status, v.agents.shown),
                (status, shown),
                "{} s",
                self.secs
            );
        }
    }

    fn question(&self) -> Option<&str> {
        let q = self.judge.transcript.as_ref()?.question.as_ref();
        q.map(|(q, _)| q.as_str())
    }
}

fn text(t: &str) -> serde_json::Value {
    serde_json::json!({"type": "text", "text": t})
}

#[tokio::test]
async fn a_closed_turn_stays_working_until_its_last_agent_ends() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.all(4, Working, 0).await;
    r.prompt(r.child("a1"));
    r.prompt(r.child("a2"));
    r.all(4, Working, 0).await;
    r.reply(r.parent(), "Two agents are on it.");
    r.all(60, Working, 2).await;
    r.reply(r.child("a1"), "Done.");
    r.all(60, Working, 1).await;
    r.reply(r.child("a2"), "Done.");
    // The parent may still take the answer up.
    r.all(4, Working, 0).await;
    r.all(20, Idle, 0).await;
}

#[tokio::test]
async fn an_agents_answer_that_wakes_the_parent_never_reads_idle() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.reply(r.parent(), "Started.");
    r.all(10, Working, 1).await;
    r.reply(r.child("a1"), "Done.");
    r.all(2, Working, 0).await;
    r.prompt(r.parent());
    r.all(30, Working, 0).await;
    r.reply(r.parent(), "All done.");
    // The parent's own end needs no wait.
    r.all(20, Idle, 0).await;
}

#[tokio::test]
async fn an_agent_inside_a_ten_minute_tool_call_keeps_the_session_working() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.tool(r.child("a1"));
    r.reply(r.parent(), "Started.");
    r.all(600, Working, 1).await;
    r.reply(r.child("a1"), "Done.");
    r.all(4, Working, 0).await;
    r.all(10, Idle, 0).await;
}

#[tokio::test]
async fn a_teammate_resumed_by_a_message_makes_the_session_work_again() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("amate"));
    r.reply(r.parent(), "Started.");
    r.reply(r.child("amate"), "Done.");
    r.all(20, Idle, 0).await;
    r.prompt(r.child("amate"));
    r.all(20, Working, 1).await;
    r.reply(r.child("amate"), "Done again.");
    r.all(4, Working, 0).await;
    r.all(20, Idle, 0).await;
}

#[tokio::test]
async fn a_killed_agent_lets_the_session_go_after_the_silence_bound() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.reply(r.parent(), "Started.");
    let bound = otto_transcript::children::CHILD_SILENCE.as_secs();
    r.all(bound - 2, Working, 1).await;
    r.all(4, Working, 0).await;
    r.all(10, Idle, 0).await;
}

#[tokio::test]
async fn an_open_agent_of_an_earlier_process_does_not_count() {
    let mut r = Replay::started_at(60).await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.reply(r.parent(), "Started.");
    r.secs = 60;
    r.all(20, Idle, 0).await;
}

#[tokio::test]
async fn a_background_command_alone_does_not_keep_the_session_working() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.tool(r.parent());
    let tasks = r.dir.path().join("sid/tool-results");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("b1.txt"), "listening on :5173\n").unwrap();
    r.all(4, Working, 0).await;
    r.reply(r.parent(), "The dev server runs.");
    r.all(20, Idle, 0).await;
}

#[tokio::test]
async fn an_approval_dialog_wins_over_working_agents() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.reply(r.parent(), "Started.");
    r.all(4, Working, 1).await;
    r.screen.awaiting_approval = true;
    for _ in 0..5 {
        let v = r.tick().await;
        assert_eq!(v.status, Idle, "the raw status of a session that waits");
        // Nothing may stop the session meanwhile.
        assert_eq!(
            v.agents,
            AgentsRunning {
                working: 1,
                shown: 0,
                command: false,
            }
        );
    }
    r.screen.awaiting_approval = false;
    r.all(4, Working, 1).await;
}

#[tokio::test]
async fn a_question_stays_open_while_agents_work() {
    let mut r = Replay::new().await;
    r.prompt(r.parent());
    r.prompt(r.child("a1"));
    r.reply(r.parent(), "Started. Red or blue?");
    for _ in 0..5 {
        let v = r.tick().await;
        assert_eq!((v.status, v.own), (Working, Idle));
        assert_eq!(r.question(), Some("Started. Red or blue?"));
    }
}

#[test]
fn the_session_waits_for_its_parent_only_after_an_agent_ended() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut s = Settle::of("claude");
    assert!(!s.observe(0, false, at(0)), "there was no agent");
    assert!(!s.observe(1, false, at(2000)));
    assert!(s.observe(0, false, at(4000)));
    assert!(s.observe(0, false, at(6000)));
    assert!(!s.observe(0, false, at(4000) + CHILD_SETTLE));
    assert!(!s.observe(1, false, at(10_000)));
    assert!(s.observe(0, false, at(12_000)));
    // The parent took the answer up: its own turn end needs no wait.
    assert!(!s.observe(0, true, at(13_000)));
    assert!(!s.observe(0, false, at(14_000)));
    // Codex shows the answer and starts no turn.
    let mut s = Settle::of("codex");
    assert!(!s.observe(1, false, at(0)));
    assert!(!s.observe(0, false, at(2000)));
}

/// The next status or agents event of a session.
async fn next_change(events: &mut broadcast::Receiver<Event>) -> String {
    let next = async {
        loop {
            match events.recv().await.unwrap() {
                Event::SessionStatus { status, .. } => break format!("{status:?}"),
                Event::SessionAgents { working_agents, .. } => {
                    break format!("agents {working_agents}")
                }
                Event::SessionAttention { reason, .. } => break reason,
                _ => {}
            }
        }
    };
    let next = tokio::time::timeout(Duration::from_secs(20), next).await;
    next.expect("a change")
}

fn write_child(dir: &Path, sid: &str, lines: &str) {
    let path = dir.join(sid).join("subagents/agent-a1.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, lines).unwrap();
}

/// The whole path: files, status task, row, events and what holds the session.
#[tokio::test]
async fn the_status_task_reports_working_agents() {
    let (mgr, repo, ws, user) = test_manager().await;
    let id = seed_session(&repo, &ws, &user, Some("sid-kids")).await;
    let row = repo.get(&id).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut events = mgr.events.subscribe();
    let script = "echo ready; read -r _end";
    let turn = claude_turn("Done.");
    let handle = start_after_reply(&mgr, &repo, &row, dir.path(), "Red or blue?", script).await;
    let open = turn.lines().next().unwrap().to_string() + "\n";
    // After the process started, so it is one of its own.
    write_child(dir.path(), "sid-kids", &open);

    // The question was open before a tick saw the agent, or with it.
    let mut seen = Vec::new();
    while !seen.contains(&"agents 1".to_string()) {
        seen.push(next_change(&mut events).await);
    }
    while seen.last().unwrap() != "question_open" {
        seen.push(next_change(&mut events).await);
    }
    assert!(seen.contains(&"Working".to_string()), "{seen:?}");
    assert_eq!(repo.get(&id).await.unwrap().status, Working);
    assert_eq!(mgr.working_agents(&id), 1);
    assert!(mgr.waiting(&id).is_some(), "still asks its owner");

    write_child(dir.path(), "sid-kids", &turn);
    assert_eq!(next_change(&mut events).await, "agents 0");
    assert_eq!(next_change(&mut events).await, "Idle");
    assert_eq!(mgr.working_agents(&id), 0);
    handle.write(b"\r").unwrap();
    wait_child_exit_and_settle(&handle).await;
    assert!(mgr.agents.get(&id).is_none(), "gone with the process");
}

/// The idle sweep, the reap of a session that cannot be resumed, the live cap
/// and the restart after a CLI update.
#[tokio::test]
async fn nothing_stops_a_session_whose_agents_work() {
    let (mgr0, repo, ws, user) = test_manager().await;
    let settings = otto_state::SettingsRepo::new(repo.pool());
    for (key, value) in [
        ("max_live_agent_sessions", 1),
        ("idle_suspend_grace_secs", 0),
    ] {
        settings.put(key, &serde_json::json!(value)).await.unwrap();
    }
    let mgr = Arc::try_unwrap(mgr0).ok().expect("sole owner");
    let mgr = Arc::new(mgr.with_settings_repo(settings));
    let spec = CommandSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "exec sleep 30".into()],
        cwd: None,
        env: vec![],
    };
    let mut ids = Vec::new();
    for psid in ["one", "two"] {
        let id = seed_session(&repo, &ws, &user, Some(psid)).await;
        repo.update_status(&id, Idle).await.unwrap();
        mgr.live
            .insert(id.clone(), Arc::new(PtyHandle::spawn(&spec).unwrap()));
        ids.push(id);
    }
    // Also while the session shows an approval dialog.
    let running = AgentsRunning {
        working: 1,
        shown: 0,
        command: false,
    };
    mgr.agents.insert(ids[0].clone(), running);

    assert!(mgr.engine_or_agents_busy(&ids[0]), "defers a restart too");
    assert!(!mgr.engine_or_agents_busy(&ids[1]));
    assert!(!mgr.idle_guards_hold(&ids[0], Duration::ZERO));
    assert!(mgr.idle_guards_hold(&ids[1], Duration::ZERO));
    mgr.suspend_idle_unattached().await;
    mgr.suspend_idle_unattached().await;
    assert!(mgr.is_live(&ids[0]), "its agents work");
    for id in &ids {
        if let Some((_, h)) = mgr.live.remove(id) {
            let _ = h.kill();
        }
    }
}

/// One appended line of a recorded session: when, to which file, its bytes.
struct Written {
    at: SystemTime,
    file: usize,
    line: String,
}

/// Every line of `path` in file order. A line without a time of its own was
/// written with the one before it.
fn written(path: &Path, file: usize, out: &mut Vec<Written>) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut at = SystemTime::UNIX_EPOCH;
    let mut early = Vec::new();
    for line in text.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
        let time = v["timestamp"].as_str();
        if let Some(t) = time.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()) {
            at = at.max(t.into());
        }
        let line = format!("{line}\n");
        early.push(Written { at, file, line });
    }
    let first = early
        .iter()
        .map(|w| w.at)
        .find(|t| *t > SystemTime::UNIX_EPOCH);
    for mut w in early {
        w.at = w.at.max(first.unwrap_or(w.at));
        out.push(w);
    }
}

/// Replays a real Claude session through the classifier, a tick every 2 s, and
/// writes what it says per tick. Reads the session only; it grows in a
/// temporary copy. `OTTO_REPLAY_PARENT`: its transcript. `OTTO_REPLAY_OUT`:
/// the result, lines of `<epoch s> <status> <own turn> <shown> <working>`.
/// `OTTO_REPLAY_STARTS`: comma-separated times (RFC 3339) its CLI started again.
#[tokio::test]
#[ignore = "needs a recorded session"]
#[allow(clippy::disallowed_methods)] // a test of its own
async fn replay_a_recorded_session() {
    let parent = PathBuf::from(std::env::var("OTTO_REPLAY_PARENT").unwrap());
    let mut out = std::fs::File::create(std::env::var("OTTO_REPLAY_OUT").unwrap()).unwrap();
    let starts = std::env::var("OTTO_REPLAY_STARTS").unwrap_or_default();
    let mut starts: Vec<SystemTime> = starts
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| chrono::DateTime::parse_from_rfc3339(s).unwrap().into())
        .collect();

    let copy = tempfile::tempdir().unwrap();
    let kids = PathBuf::from("sid/subagents");
    std::fs::create_dir_all(copy.path().join(&kids)).unwrap();
    let mut files = vec![copy.path().join("sid.jsonl")];
    let mut lines = Vec::new();
    written(&parent, 0, &mut lines);
    for entry in std::fs::read_dir(parent.with_extension("").join("subagents")).unwrap() {
        let path = entry.unwrap().path();
        let to = copy.path().join(&kids).join(path.file_name().unwrap());
        if path.extension().is_some_and(|e| e == "jsonl") {
            files.push(to);
            written(&path, files.len() - 1, &mut lines);
        } else if path.is_file() {
            std::fs::copy(&path, &to).unwrap();
        }
    }
    std::fs::write(&files[0], "").unwrap();
    lines.sort_by_key(|w| w.at);

    let begin = lines[0].at;
    let end = lines.last().unwrap().at + Duration::from_secs(60);
    let zero = Instant::now();
    starts.insert(0, begin);
    starts.reverse();
    let mut judge = None;
    let mut status = SessionStatus::Running;
    let screen = ScreenTracker::default();
    let mut lines = lines.into_iter().peekable();
    let mut wall = begin;
    while wall < end {
        let mut last = std::collections::HashMap::new();
        while let Some(w) = lines.next_if(|w| w.at <= wall) {
            let f = std::fs::File::options()
                .create(true)
                .append(true)
                .open(&files[w.file]);
            f.unwrap().write_all(w.line.as_bytes()).unwrap();
            last.insert(w.file, w.at);
        }
        for (file, at) in last {
            let f = std::fs::File::options()
                .append(true)
                .open(&files[file])
                .unwrap();
            f.set_modified(at).unwrap();
        }
        if let Some(since) = starts.pop_if(|s| *s <= wall) {
            let transcript = probe("claude", &files[0]).await;
            let (session, repo) = (transcript.session.clone(), transcript.repo.clone());
            let children = ChildProbe::new("claude", session, repo, since, false);
            judge = Some(Judge::new("claude", Some(transcript), children));
            status = SessionStatus::Running;
        }
        let reading = Reading {
            current: status,
            moved: true,
            last_input: None,
            last_enter: None,
            quiet_for: Duration::ZERO,
            burst: false,
            touched: true,
        };
        let clock = Clock {
            now: zero + wall.duration_since(begin).unwrap(),
            wall,
        };
        let judge = judge.as_mut().unwrap();
        let v = judge
            .decide(&reading, &screen, &HookMarks::default(), clock)
            .await;
        status = v.status;
        let secs = wall
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let AgentsRunning { working, shown, .. } = v.agents;
        writeln!(out, "{secs} {:?} {:?} {shown} {working}", v.status, v.own).unwrap();
        wall += Duration::from_secs(2);
    }
}
