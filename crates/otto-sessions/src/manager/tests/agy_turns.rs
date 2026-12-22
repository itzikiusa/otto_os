//! agy's own turn, from its transcript: a recorded session in which agy moved
//! `sleep 60` to the background by itself, tick by tick.

use std::io::Write;
use std::time::SystemTime;

use super::*;
use crate::manager::child_agents::ChildProbe;
use crate::manager::status_classify::tests::{probe, Ticks};
use crate::manager::status_classify::Judge;
use otto_transcript::children::{ChildFamily, ChildWatch, CHILD_SILENCE};
use SessionStatus::{Idle, Working};

struct Agy {
    dir: tempfile::TempDir,
    t: Ticks,
}

fn at(s: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000 + s)
}

impl Agy {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let conversation = dir.path().join("brain/conv");
        let watch = ChildWatch::new(ChildFamily::Agy, conversation, at(0), false);
        let row = probe("agy", dir.path()).await;
        let children = ChildProbe::of_agy(watch, row.session.clone(), row.repo.clone());
        let mut t = Ticks::new(Judge::new("agy", None, Some(children)), at(0));
        t.screen.turn_runs = Some(false);
        Self { dir, t }
    }

    /// A step that began at `began` and is written at `s`.
    fn step(&self, began: u64, s: u64, kind: &str, status: &str, extra: serde_json::Value) {
        let mut v = serde_json::json!({"type": kind, "status": status});
        v["created_at"] = chrono::DateTime::<chrono::Utc>::from(at(began))
            .to_rfc3339()
            .into();
        let extra = extra.as_object().unwrap().clone();
        v.as_object_mut().unwrap().extend(extra);
        let path = "brain/conv/.system_generated/logs/transcript.jsonl";
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{v}").unwrap();
        f.set_modified(at(s)).unwrap();
    }

    fn prompt(&mut self, s: u64) {
        self.t.input = Some(s);
        self.step(s, s, "USER_INPUT", "DONE", serde_json::json!({}));
    }

    fn says(&self, began: u64, s: u64) {
        let text = serde_json::json!({"content": "Text."});
        self.step(began, s, "PLANNER_RESPONSE", "DONE", text);
    }

    fn starts_command(&self, s: u64) {
        let call = serde_json::json!({"tool_calls": [{"name": "run_command"}]});
        self.step(s, s, "PLANNER_RESPONSE", "DONE", call);
        let text = "Tool is running as a background task with task id: conv/task-2\n";
        let text = serde_json::json!({"content": text});
        self.step(s, s, "GENERIC", "RUNNING", text);
    }

    fn command_ends(&self, began: u64, s: u64) {
        let text = "Task id \"conv/task-2\" finished with result: 0";
        let text = serde_json::json!({"content": text});
        self.step(began, s, "SYSTEM_MESSAGE", "DONE", text);
    }

    /// Ticks up to second `to` while agy's turn runs, or rests.
    async fn all(&mut self, to: u64, runs: bool, status: SessionStatus) {
        self.t.screen.turn_runs = Some(runs);
        while self.t.secs + 2 <= to {
            let v = self.t.tick(self.t.secs + 2, runs).await;
            assert_eq!(v.status, status, "{} s", self.t.secs);
            assert_eq!(v.agents.shown, 0, "a command is no agent");
            let waits = status == Working && !runs;
            assert_eq!(v.agents.command, waits, "{} s", self.t.secs);
        }
    }
}

#[tokio::test]
async fn agy_works_until_the_command_it_waits_for_is_over() {
    let mut a = Agy::new().await;
    a.all(10, false, Idle).await;
    a.prompt(10);
    a.all(18, true, Working).await;
    a.starts_command(18);
    a.all(27, true, Working).await;
    a.says(27, 27);
    // "Waiting for sleep 60 to complete.": the screen stands still.
    a.all(78, false, Working).await;
    a.command_ends(78, 78);
    a.all(82, true, Working).await;
    a.says(78, 82);
    // The end is seen at once, not when the screen has been quiet for a while.
    a.all(120, false, Idle).await;
}

/// Longer than any rule about a quiet screen, and with the last two steps
/// written together.
#[tokio::test]
async fn agy_waits_ten_minutes_for_a_build() {
    let mut a = Agy::new().await;
    a.prompt(1);
    a.starts_command(3);
    a.all(6, true, Working).await;
    a.says(6, 6);
    a.all(600, false, Working).await;
    a.all(610, true, Working).await;
    a.command_ends(600, 610);
    a.says(600, 610);
    a.t.screen.turn_runs = Some(false);
    while a.t.secs < 616 {
        a.t.tick(a.t.secs + 2, false).await;
    }
    a.all(640, false, Idle).await;
}

#[tokio::test]
async fn an_approval_wins_and_a_server_is_let_go() {
    let mut a = Agy::new().await;
    a.prompt(1);
    a.starts_command(3);
    a.says(5, 5);
    a.all(20, false, Working).await;
    a.t.screen.awaiting_approval = true;
    a.all(30, false, Idle).await;
    let v = a.t.tick(32, false).await;
    assert_eq!(v.agents.working, 1, "and yet it must not be stopped");
    a.t.screen.awaiting_approval = false;
    let silence = CHILD_SILENCE.as_secs();
    a.all(silence, false, Working).await;
    while a.t.secs < silence + 20 {
        a.t.tick(a.t.secs + 2, false).await;
    }
    a.all(silence + 40, false, Idle).await;
}

/// The transcript of an interrupted turn just stops, and one of a turn that
/// nobody typed for starts late. The footer tells.
#[tokio::test]
async fn agys_footer_overrules_a_transcript_that_lags() {
    let mut a = Agy::new().await;
    a.prompt(1);
    a.all(20, true, Working).await;
    // Esc.
    a.t.screen.turn_runs = Some(false);
    while a.t.secs < 28 {
        a.t.tick(a.t.secs + 2, false).await;
    }
    a.all(60, false, Idle).await;
    a.prompt(61);
    a.says(61, 63);
    a.all(80, false, Idle).await;
    // An agent's answer wakes it; the first step is not written yet.
    a.all(90, true, Working).await;
    a.says(80, 91);
    a.all(100, false, Idle).await;
}
