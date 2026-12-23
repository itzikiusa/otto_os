//! A Codex terminal whose rollout appears after Otto first looked for it: the
//! agents it names are found before the row may leave Working, and the end of a
//! turn is seen although its start is far back. The times are those of real runs.

use std::io::Write;
use std::path::PathBuf;
use std::time::SystemTime;

use super::*;
use crate::manager::child_agents::ChildProbe;
use crate::manager::status_classify::tests::{unlocated_codex, Ticks};
use crate::manager::status_classify::Judge;
use SessionStatus::{Idle, Working};

const ROOT: &str = "01a29f68-0000-7000-8000-00000000000a";

fn at(s: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_970_000 + s)
}

/// A thread id is a UUIDv7: it begins with the time the thread began.
fn thread(s: u64) -> String {
    let ms = at(s)
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let hex = format!("{ms:012x}");
    format!("{}-{}-7000-8000-00000000000b", &hex[..8], &hex[8..])
}

struct Codex(tempfile::TempDir);

impl Codex {
    fn rollout(&self, id: &str) -> PathBuf {
        let day = chrono::DateTime::<chrono::Local>::from(at(0));
        let day = day.format("%Y/%m/%d").to_string();
        let name = format!("rollout-2026-12-22T22-19-27-{id}.jsonl");
        self.0.path().join("sessions").join(day).join(name)
    }

    fn event(&self, id: &str, s: u64, payload: serde_json::Value) {
        self.line(id, s, "event_msg", payload);
    }

    fn line(&self, id: &str, s: u64, kind: &str, payload: serde_json::Value) {
        let path = self.rollout(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let when = chrono::DateTime::<chrono::Utc>::from(at(s)).to_rfc3339();
        let line = serde_json::json!({"timestamp": when, "type": kind, "payload": payload});
        let mut f = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
        f.set_modified(at(s)).unwrap();
    }

    fn turn(&self, id: &str, s: u64, kind: &str) {
        self.event(id, s, serde_json::json!({"type": kind, "turn_id": "t"}));
    }
}

/// `late`: how long after its launch the agent's rollout appears.
async fn run(prompt: u64, phase: u64, late: u64) {
    let c = Codex(tempfile::tempdir().unwrap());
    let transcript = unlocated_codex(&c.0.path().join("sessions"), ROOT).await;
    let (session, repo) = (transcript.session.clone(), transcript.repo.clone());
    let children = ChildProbe::new("codex", session, repo, at(0), false);
    let mut t = Ticks::new(Judge::new("codex", Some(transcript), children), at(0));
    let kid = thread(prompt + 5);
    let spawn = serde_json::json!({"type": "item_completed", "item": {
        "type": "SubAgentActivity", "id": "c1", "kind": "started",
        "agent_thread_id": kid, "agent_path": "/root/helper"}});
    let mut written = 0;
    for s in (2 + phase..prompt + 100).step_by(2) {
        while written < s {
            written += 1;
            match written.checked_sub(prompt) {
                Some(0) => {
                    t.input = Some(prompt);
                    c.turn(ROOT, written, "task_started");
                }
                Some(5) => c.event(ROOT, written, spawn.clone()),
                Some(7) => c.turn(ROOT, written, "task_complete"),
                Some(61) => c.turn(&kid, written, "task_complete"),
                _ => {}
            }
            if written == prompt + 5 + late {
                c.turn(&kid, written, "task_started");
            }
        }
        // The last repaint comes some seconds after the reply.
        let v = t.tick(s, (prompt..=prompt + 10).contains(&s)).await;
        let what = format!("prompt {prompt}, late {late}, {s} s");
        if (prompt + 2..prompt + 61).contains(&s) {
            assert_eq!(v.status, Working, "{what}");
        } else if s > prompt + 63 {
            assert_eq!(v.status, Idle, "{what}");
        }
        if (prompt + 17..prompt + 61).contains(&s) {
            assert_eq!(v.agents.shown, 1, "{what}");
        }
    }
}

#[tokio::test]
async fn a_codex_agent_is_found_before_its_terminal_reads_idle() {
    for prompt in [50, 10] {
        for phase in [0, 1] {
            run(prompt, phase, 0).await;
        }
    }
}

/// Codex names the agent in the parent's rollout first.
#[tokio::test]
async fn a_codex_agent_counts_before_its_rollout_exists() {
    for phase in [0, 1] {
        run(10, phase, 12).await;
    }
}

/// A recorded run: Esc ends the turn at 25 s, and the command it left behind
/// ends at 64 s with one more line and a repaint. The instructions between the
/// start of the turn and its end are larger than what Otto reads.
async fn left_behind(end: &str, phase: u64, output: usize) {
    const PROMPT: u64 = 50;
    let c = Codex(tempfile::tempdir().unwrap());
    let transcript = unlocated_codex(&c.0.path().join("sessions"), ROOT).await;
    let (session, repo) = (transcript.session.clone(), transcript.repo.clone());
    let children = ChildProbe::new("codex", session, repo, at(0), false);
    let mut t = Ticks::new(Judge::new("codex", Some(transcript), children), at(0));
    let (mut written, mut finished) = (0, 0);
    for s in (2 + phase..PROMPT + 100).step_by(2) {
        while written < s {
            written += 1;
            match written.checked_sub(PROMPT) {
                Some(0) => {
                    t.input = Some(written);
                    c.turn(ROOT, written, "task_started");
                    for _ in 0..8 {
                        let text =
                            serde_json::json!({"type": "message", "text": "x".repeat(20_000)});
                        c.line(ROOT, written, "response_item", text);
                    }
                }
                Some(25) => c.turn(ROOT, written, end),
                // A draft, not sent.
                Some(40) => t.key = Some(written),
                Some(64) => c.event(
                    ROOT,
                    written,
                    serde_json::json!({"type": "item_completed", "turn_id": "t", "item": {
                        "type": "CommandExecution", "id": "exec-1", "output": "x".repeat(output)}}),
                ),
                Some(80) => {
                    t.input = Some(written);
                    c.turn(ROOT, written, "task_started");
                }
                Some(90) => c.turn(ROOT, written, "task_complete"),
                _ => {}
            }
        }
        let since = s.saturating_sub(PROMPT);
        let before = t.status;
        let moves = matches!(since, 1..=26 | 64..=65 | 80..=91);
        let v = t.tick(s, moves).await;
        finished += usize::from(before == Working && v.status != Working);
        let what = format!("{end}, phase {phase}, output {output}, {since} s");
        match since {
            2..=24 | 82..=89 => assert_eq!(v.status, Working, "{what}"),
            28..=79 | 92.. => assert_eq!(v.status, Idle, "{what}"),
            _ => {}
        }
    }
    assert_eq!(finished, 2, "one notice for each turn");
}

#[tokio::test]
async fn nothing_but_a_new_turn_reopens_an_ended_codex_turn() {
    for end in ["turn_aborted", "task_complete"] {
        for phase in [0, 1] {
            for output in [10, 200_000] {
                left_behind(end, phase, output).await;
            }
        }
    }
}
