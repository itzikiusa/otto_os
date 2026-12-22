//! Invented sessions with the line shapes each CLI writes (seen with Claude
//! Code 2.1.354, Codex 0.179.0, agy 1.6.2 and Grok 1.0.116).

use super::*;
use serde_json::json;
use std::io::Write;

/// A session on disk whose files get the times the test gives them.
struct Files {
    dir: tempfile::TempDir,
    /// The start of the process.
    t0: SystemTime,
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

impl Files {
    fn new() -> Self {
        let t0 = SystemTime::UNIX_EPOCH + secs(1_790_000_000);
        let dir = tempfile::tempdir().unwrap();
        Self { dir, t0 }
    }

    fn at(&self, s: u64) -> SystemTime {
        self.t0 + secs(s)
    }

    fn stamp(&self, s: u64) -> String {
        chrono::DateTime::<chrono::Utc>::from(self.at(s)).to_rfc3339()
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// Append one line at second s.
    fn line(&self, rel: &str, s: u64, v: serde_json::Value) {
        self.raw(rel, s, &format!("{v}\n"));
    }

    fn raw(&self, rel: &str, s: u64, text: &str) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.set_modified(self.at(s)).unwrap();
    }

    fn replace(&self, rel: &str, s: u64, v: serde_json::Value) {
        let _ = std::fs::remove_file(self.path(rel));
        self.line(rel, s, v);
    }
}

// ---- Claude ----

const MAIN: &str = "p/sid.jsonl";

fn kid(id: &str) -> String {
    format!("p/sid/subagents/agent-{id}.jsonl")
}

impl Files {
    fn claude(&self) -> ChildWatch {
        self.line(
            MAIN,
            0,
            json!({"type":"user","message":{"role":"user","content":"go"}}),
        );
        ChildWatch::new(ChildFamily::Claude, self.path(MAIN), self.t0, false)
    }

    fn user(&self, id: &str, s: u64, text: &str) {
        self.line(
            &kid(id),
            s,
            json!({"type":"user","isSidechain":true,"timestamp":self.stamp(s),
                "message":{"role":"user","content":text}}),
        );
    }

    fn block(&self, id: &str, s: u64, stop: &str, block: serde_json::Value) {
        self.line(
            &kid(id),
            s,
            json!({"type":"assistant","isSidechain":true,"timestamp":self.stamp(s),
                "message":{"role":"assistant","stop_reason":stop,"content":[block]}}),
        );
    }

    fn tool(&self, id: &str, s: u64) {
        self.block(
            id,
            s,
            "tool_use",
            json!({"type":"tool_use","id":"t1","name":"Bash","input":{}}),
        );
    }

    fn end(&self, id: &str, s: u64) {
        self.block(id, s, "end_turn", json!({"type":"text","text":"Finished."}));
    }

    fn stop(&self, s: u64, input: &str, result: serde_json::Value) {
        self.line(
            MAIN,
            s,
            json!({"type":"assistant","timestamp":self.stamp(s),"message":{"role":"assistant",
                "stop_reason":"tool_use","content":[{"type":"tool_use","id":"stop1",
                "name":"TaskStop","input":{"task_id":input}}]}}),
        );
        self.line(
            MAIN,
            s,
            json!({"type":"user","timestamp":self.stamp(s),"message":{"role":"user",
                "content":[{"type":"tool_result","tool_use_id":"stop1","content":"ok"}]},
                "toolUseResult":result}),
        );
    }
}

#[test]
fn a_session_without_children_has_none_working() {
    let f = Files::new();
    let mut w = f.claude();
    assert_eq!(w.poll(f.at(1)), 0);
}

#[test]
fn a_claude_child_works_from_its_prompt_to_its_closing_text() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Do it.");
    assert_eq!(w.poll(f.at(2)), 1);
    f.tool("a1", 4);
    assert_eq!(w.poll(f.at(6)), 1);
    // The thinking half of the last message comes seconds before its text.
    f.block(
        "a1",
        20,
        "end_turn",
        json!({"type":"thinking","thinking":""}),
    );
    assert_eq!(w.poll(f.at(22)), 1);
    f.end("a1", 33);
    assert_eq!(w.poll(f.at(34)), 0);
    // Bookkeeping lines after the end say nothing.
    f.line(
        &kid("a1"),
        35,
        json!({"type":"api-request","timestamp":f.stamp(35)}),
    );
    assert_eq!(w.poll(f.at(36)), 0);
}

#[test]
fn children_that_end_at_different_times_are_counted_one_by_one() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "One.");
    f.user("a2", 2, "Two.");
    assert_eq!(w.poll(f.at(3)), 2);
    f.end("a1", 50);
    f.tool("a2", 50);
    assert_eq!(w.poll(f.at(51)), 1);
    f.end("a2", 90);
    assert_eq!(w.poll(f.at(91)), 0);
}

#[test]
fn a_child_started_by_a_child_counts() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Start another one.");
    f.end("a1", 9);
    // Claude keeps children of every depth in the same folder.
    f.user("b1", 8, "Nested.");
    f.line(
        "p/sid/subagents/agent-b1.meta.json",
        8,
        json!({"parentAgentId":"a1","spawnDepth":2}),
    );
    assert_eq!(w.poll(f.at(10)), 1);
}

#[test]
fn a_child_inside_a_ten_minute_tool_call_is_working() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Run the slow suite.");
    f.tool("a1", 5);
    for s in (6..=605).step_by(60) {
        assert_eq!(w.poll(f.at(s)), 1, "second {s}");
    }
}

#[test]
fn a_child_that_crashed_is_let_go_after_the_silence_bound() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Go.");
    f.tool("a1", 5);
    assert_eq!(w.poll(f.at(5) + CHILD_SILENCE - secs(1)), 1);
    assert_eq!(w.poll(f.at(5) + CHILD_SILENCE), 0);
}

#[test]
fn a_teammate_resumed_by_a_message_works_again() {
    let f = Files::new();
    let mut w = f.claude();
    f.user(
        "at-1",
        1,
        "<teammate-message teammate_id=\"lead\">Go.</teammate-message>",
    );
    f.end("at-1", 30);
    assert_eq!(w.poll(f.at(31)), 0);
    f.user(
        "at-1",
        4_000,
        "<teammate-message teammate_id=\"lead\">More.</teammate-message>",
    );
    assert_eq!(w.poll(f.at(4_001)), 1);
    f.end("at-1", 4_100);
    assert_eq!(w.poll(f.at(4_101)), 0);
}

#[test]
fn an_interrupted_or_failed_child_has_ended() {
    for text in [
        "[Request interrupted by user]",
        "[Request interrupted by user for tool use]",
    ] {
        let f = Files::new();
        let mut w = f.claude();
        f.user("a1", 1, "Go.");
        f.tool("a1", 2);
        f.line(
            &kid("a1"),
            9,
            json!({"type":"user","isSidechain":true,"timestamp":f.stamp(9),
                "message":{"role":"user","content":[{"type":"text","text":text}]}}),
        );
        assert_eq!(w.poll(f.at(10)), 0, "{text}");
    }
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Go.");
    f.line(
        &kid("a1"),
        9,
        json!({"type":"assistant","isSidechain":true,"isApiErrorMessage":true,
            "timestamp":f.stamp(9),"message":{"role":"assistant","stop_reason":"stop_sequence",
            "content":[{"type":"text","text":"API Error"}]}}),
    );
    assert_eq!(w.poll(f.at(10)), 0);
}

#[test]
fn a_stopped_teammate_whose_file_stays_open_has_ended() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("at-1", 1, "Go.");
    f.tool("at-1", 5);
    f.line(
        "p/sid/subagents/agent-at-1.meta.json",
        1,
        json!({"name":"tester","description":"Test"}),
    );
    assert_eq!(w.poll(f.at(6)), 1);
    // The task id of a teammate is not its agent id. Its name was the input.
    f.stop(
        20,
        "tester",
        json!({"message":"Successfully stopped task: t9 (Test)","task_id":"t9",
            "task_type":"in_process_teammate","command":"Test"}),
    );
    assert_eq!(w.poll(f.at(21)), 0);
    // A line that was on its way does not bring it back. A new message does.
    f.tool("at-1", 22);
    assert_eq!(w.poll(f.at(23)), 0);
    f.user("at-1", 60, "One more thing.");
    assert_eq!(w.poll(f.at(61)), 1);
}

#[test]
fn a_stopped_background_agent_is_named_by_its_own_id() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a77", 1, "Go.");
    f.user("a78", 1, "Go.");
    f.stop(
        20,
        "a77",
        json!({"message":"Successfully stopped task: a77 (Go)","task_id":"a77",
            "task_type":"local_agent","command":"Go"}),
    );
    assert_eq!(w.poll(f.at(21)), 1);
}

#[test]
fn stopping_a_background_shell_ends_no_agent() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a77", 1, "Go.");
    f.stop(
        20,
        "bash_1",
        json!({"message":"Successfully stopped task: bash_1 (npm run dev)","task_id":"bash_1",
            "task_type":"local_bash","command":"npm run dev"}),
    );
    assert_eq!(w.poll(f.at(21)), 1);
}

#[test]
fn a_child_of_an_earlier_process_does_not_count() {
    let f = Files::new();
    f.user("a1", 1, "Go.");
    f.tool("a1", 5);
    // The Mac restarted at 60 and the session was resumed.
    let mut w = ChildWatch::new(ChildFamily::Claude, f.path(MAIN), f.at(60), false);
    assert_eq!(w.poll(f.at(61)), 0);
    // The new process wakes it: it works again.
    f.user("a1", 100, "Continue.");
    assert_eq!(w.poll(f.at(101)), 1);
}

#[test]
fn a_child_already_running_when_the_watch_starts_is_seen() {
    let f = Files::new();
    f.user("a1", 1, "Go.");
    // One result larger than the first look at the file.
    let big = "x".repeat(300_000);
    f.user("a1", 9, &big);
    f.user("a2", 1, "Go.");
    f.end("a2", 8);
    f.line(&kid("a2"), 9, json!({"type":"api-request-blob","body":big}));
    let mut w = ChildWatch::new(ChildFamily::Claude, f.path(MAIN), f.t0, true);
    assert_eq!(w.poll(f.at(10)), 1);
}

#[test]
fn a_line_still_being_written_waits_for_its_end() {
    let f = Files::new();
    let mut w = f.claude();
    f.user("a1", 1, "Go.");
    assert_eq!(w.poll(f.at(2)), 1);
    let line = json!({"type":"assistant","timestamp":f.stamp(3),"message":{"role":"assistant",
        "stop_reason":"end_turn","content":[{"type":"text","text":"Done."}]}})
    .to_string();
    let (a, b) = line.split_at(40);
    f.raw(&kid("a1"), 3, a);
    assert_eq!(w.poll(f.at(4)), 1);
    f.raw(&kid("a1"), 5, &format!("{b}\n"));
    assert_eq!(w.poll(f.at(6)), 0);
}

// ---- Codex ----

const ROOT: &str = "01a0c450-6c00-7000-8000-000000000001";
const KID: &str = "01a0c450-6c00-7000-8000-000000000002";
const NESTED: &str = "01a0c450-6c00-7000-8000-000000000003";

fn rollout(id: &str) -> String {
    format!("sessions/2026/09/21/rollout-2026-09-21T10-00-00-{id}.jsonl")
}

impl Files {
    fn event(&self, id: &str, s: u64, payload: serde_json::Value) {
        self.line(
            &rollout(id),
            s,
            json!({"timestamp":self.stamp(s),"type":"event_msg","payload":payload}),
        );
    }

    fn turn(&self, id: &str, s: u64, kind: &str) {
        self.event(id, s, json!({"type":kind,"turn_id":"t"}));
    }

    fn activity(&self, by: &str, s: u64, kind: &str, on: &str) {
        self.event(
            by,
            s,
            json!({"type":"item_completed","item":{"type":"SubAgentActivity","id":"c1",
                "kind":kind,"agent_thread_id":on,"agent_path":"/root/helper"}}),
        );
    }

    fn codex(&self, adopted: bool) -> ChildWatch {
        ChildWatch::new(
            ChildFamily::Codex,
            self.path(&rollout(ROOT)),
            self.t0,
            adopted,
        )
    }
}

#[test]
fn a_codex_child_works_while_its_own_rollout_has_an_open_turn() {
    let f = Files::new();
    f.turn(ROOT, 1, "task_started");
    let mut w = f.codex(true);
    f.activity(ROOT, 2, "started", KID);
    // Named before its file exists.
    w.poll(f.at(3));
    f.turn(KID, 3, "task_started");
    assert_eq!(w.poll(f.at(4)), 1);
    f.turn(ROOT, 5, "task_complete");
    assert_eq!(w.poll(f.at(300)), 1);
    f.turn(KID, 301, "task_complete");
    assert_eq!(w.poll(f.at(302)), 0);
    // A message starts it again; an abort ends it.
    f.activity(ROOT, 400, "interacted", KID);
    f.turn(KID, 401, "task_started");
    assert_eq!(w.poll(f.at(402)), 1);
    f.turn(KID, 403, "turn_aborted");
    assert_eq!(w.poll(f.at(404)), 0);
}

/// Seen at the start of a real child: only the last record counts.
#[test]
fn a_codex_child_that_starts_again_right_after_an_abort_is_working() {
    let f = Files::new();
    f.turn(ROOT, 1, "task_started");
    let mut w = f.codex(true);
    f.activity(ROOT, 2, "started", KID);
    f.turn(KID, 3, "task_started");
    f.turn(KID, 3, "turn_aborted");
    f.turn(KID, 3, "task_started");
    f.turn(ROOT, 5, "task_complete");
    assert_eq!(w.poll(f.at(6)), 1);
    f.turn(KID, 56, "task_complete");
    assert_eq!(w.poll(f.at(57)), 0);
}

/// Looking for a rollout lists whole day folders, so not on every poll.
#[test]
fn a_child_whose_file_is_missing_is_looked_for_less_and_less_often() {
    let f = Files::new();
    f.turn(ROOT, 1, "task_started");
    let mut w = f.codex(true);
    f.activity(ROOT, 2, "started", KID);
    // Its id says when it began: for a minute it counts without a file.
    for s in (2..=100).step_by(2) {
        assert_eq!(w.poll(f.at(s)), usize::from(s < 60), "{s} s");
    }
    f.turn(KID, 101, "task_started");
    assert_eq!(w.poll(f.at(102)), 0, "looked for a moment ago");
    assert_eq!(w.poll(f.at(104)), 0);
    w.look_again();
    assert_eq!(w.poll(f.at(106)), 1, "asked to look now");
}

#[test]
fn a_codex_child_of_a_child_counts_and_its_root_does_not() {
    let f = Files::new();
    f.turn(ROOT, 1, "task_started");
    let mut w = f.codex(true);
    f.activity(ROOT, 2, "started", KID);
    f.turn(KID, 3, "task_started");
    f.activity(KID, 4, "started", NESTED);
    f.turn(NESTED, 5, "task_started");
    // A child answers its parent with the same kind of line.
    f.activity(KID, 6, "interacted", ROOT);
    f.turn(KID, 7, "task_complete");
    assert_eq!(w.poll(f.at(8)), 1);
    f.turn(NESTED, 9, "task_complete");
    assert_eq!(w.poll(f.at(10)), 0);
}

#[test]
fn an_old_codex_child_does_not_count_after_a_resume() {
    let f = Files::new();
    f.turn(ROOT, 1, "task_started");
    f.activity(ROOT, 2, "started", KID);
    f.turn(KID, 3, "task_started");
    let since = SystemTime::now() + secs(60);
    let mut w = ChildWatch::new(ChildFamily::Codex, f.path(&rollout(ROOT)), since, false);
    assert_eq!(w.poll(since + secs(1)), 0);
}

// ---- agy ----

const CONV: &str = "brain/11111111-aaaa-4aaa-8aaa-111111111111";
const HELPER: &str = "22222222-bbbb-4bbb-8bbb-222222222222";

impl Files {
    fn agy(&self) -> ChildWatch {
        std::fs::create_dir_all(self.path(CONV)).unwrap();
        ChildWatch::new(ChildFamily::Agy, self.path(CONV), self.t0, false)
    }

    fn sidecar(&self, s: u64, state: &str) {
        self.replace(
            &format!("{CONV}/.system_generated/subagents/{HELPER}.json"),
            s,
            json!({"conversationId":HELPER,"state":state,"spawnStepIndex":2}),
        );
    }

    fn step(&self, s: u64, kind: &str, status: &str, extra: serde_json::Value) {
        let mut v = json!({"type":kind,"status":status,"created_at":self.stamp(s)});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.line(
            &format!("brain/{HELPER}/.system_generated/logs/transcript_full.jsonl"),
            s,
            v,
        );
    }
}

#[test]
fn an_agy_child_works_from_its_launch_to_its_last_answer() {
    let f = Files::new();
    let mut w = f.agy();
    assert_eq!(w.poll(f.at(1)), 0);
    f.sidecar(2, "SUBAGENT_STATE_ALIVE");
    // Its transcript appears only after its first step, a minute later.
    assert_eq!(w.poll(f.at(60)), 1);
    f.step(65, "SYSTEM_MESSAGE", "DONE", json!({"content":"task"}));
    f.step(
        66,
        "PLANNER_RESPONSE",
        "DONE",
        json!({"tool_calls":[{"name":"run_command"}]}),
    );
    f.step(70, "GENERIC", "ERROR", json!({"content":"step failed"}));
    assert_eq!(w.poll(f.at(71)), 1);
    f.step(
        80,
        "PLANNER_RESPONSE",
        "DONE",
        json!({"content":"Reported."}),
    );
    assert_eq!(w.poll(f.at(81)), 0);
    f.step(90, "SYSTEM_MESSAGE", "DONE", json!({"content":"one more"}));
    assert_eq!(w.poll(f.at(91)), 1);
}

/// What agy writes about a command or a timer that runs in the background.
impl Files {
    fn agy_starts(&self, s: u64, task: &str, what: &str) {
        let text = format!(
            "Tool is running as a background task with task id: kid/{task}\nTask Description: {what}\n"
        );
        self.step(s, "GENERIC", "RUNNING", json!({"content":text}));
    }

    fn agy_hears(&self, s: u64, task: &str, what: &str) {
        let text = format!("[Message] sender=kid/{task} priority=HIGH content={what}");
        self.step(s, "SYSTEM_MESSAGE", "DONE", json!({"content":text}));
    }

    fn agy_says(&self, s: u64) {
        let v = json!({"content":"Waiting."});
        self.step(s, "PLANNER_RESPONSE", "DONE", v);
    }
}

#[test]
fn an_agy_child_that_waits_for_its_own_command_is_working() {
    let f = Files::new();
    let mut w = f.agy();
    f.sidecar(2, "SUBAGENT_STATE_ALIVE");
    f.agy_starts(5, "task-2", "make");
    f.agy_says(7);
    assert_eq!(w.poll(f.at(8)), 1);
    // Progress is not the end of it, nor is another task's.
    f.agy_hears(20, "task-2", "still building");
    f.agy_says(21);
    assert_eq!(w.poll(f.at(22)), 1);
    f.agy_hears(
        23,
        "task-20",
        "Task id \"kid/task-20\" finished with result: 0",
    );
    f.agy_says(24);
    assert_eq!(w.poll(f.at(25)), 1);
    f.agy_hears(
        30,
        "task-2",
        "Task id \"kid/task-2\" finished with result: 0",
    );
    f.agy_says(31);
    assert_eq!(w.poll(f.at(32)), 0);
    // The same for a watch that begins while the child waits.
    f.agy_starts(40, "task-9", "make");
    f.agy_says(41);
    assert_eq!(w.poll(f.at(42)), 1);
    assert_eq!(f.agy().poll(f.at(42)), 1);
    // Never past the silence bound.
    assert_eq!(w.poll(f.at(42) + CHILD_SILENCE), 0);
}

/// The steps of a recorded child, one look after each.
#[test]
fn an_agy_child_is_working_at_every_step_until_its_last_answer() {
    let f = Files::new();
    let mut w = f.agy();
    f.sidecar(0, "SUBAGENT_STATE_ALIVE");
    let calls = |name: &str| json!({"tool_calls":[{"name":name}]});
    let steps: [(u64, &dyn Fn(u64)); 8] = [
        (1, &|s| {
            f.step(s, "SYSTEM_MESSAGE", "DONE", json!({"content":"task"}))
        }),
        (1, &|s| {
            f.step(s, "PLANNER_RESPONSE", "DONE", calls("run_command"))
        }),
        (7, &|s| f.agy_starts(s, "task-2", "sleep 45")),
        (15, &|s| f.agy_says(s)),
        (59, &|s| {
            f.agy_hears(
                s,
                "task-2",
                "Task id \"kid/task-2\" finished with result: 0",
            )
        }),
        (59, &|s| {
            f.step(s, "PLANNER_RESPONSE", "DONE", calls("send_message"))
        }),
        (63, &|s| {
            f.step(s, "GENERIC", "DONE", json!({"content":"Message sent"}))
        }),
        (64, &|s| f.agy_says(s)),
    ];
    let mut next = steps.iter().enumerate().peekable();
    for now in (0..=80).step_by(2) {
        let mut done = false;
        while let Some((i, (s, write))) = next.next_if(|(_, (s, _))| *s <= now) {
            write(*s);
            done = i == 7;
            // Every step is seen alone, also two of the same second.
            assert_eq!(w.poll(f.at(now)), usize::from(!done), "after step {i}");
        }
        done |= next.peek().is_none();
        assert_eq!(w.poll(f.at(now)), usize::from(!done), "second {now}");
    }
}

#[test]
fn an_agy_timer_is_over_when_it_fires_or_is_cancelled() {
    let f = Files::new();
    let mut w = f.agy();
    f.sidecar(2, "SUBAGENT_STATE_ALIVE");
    f.agy_starts(5, "task-1", "Timer: 60s elapsed: look again");
    f.agy_says(6);
    assert_eq!(w.poll(f.at(7)), 1);
    f.agy_hears(65, "task-1", "look again");
    f.agy_says(66);
    assert_eq!(w.poll(f.at(67)), 0);
    // One that repeats goes on.
    f.agy_starts(70, "task-2", "Cron: */5 * * * * look again");
    f.agy_hears(75, "task-2", "look again");
    f.agy_says(76);
    assert_eq!(w.poll(f.at(77)), 1);
    let gone = json!({"content":"Task kid/task-2 cancelled"});
    f.step(80, "GENERIC", "DONE", gone);
    f.agy_says(81);
    assert_eq!(w.poll(f.at(82)), 0);
}

impl Files {
    /// One step of the session itself.
    fn own(&self, s: u64, kind: &str, status: &str, extra: serde_json::Value) {
        let mut v = json!({"type":kind,"status":status,"created_at":self.stamp(s)});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let file = format!("{CONV}/.system_generated/logs/transcript.jsonl");
        self.line(&file, s, v);
    }

    fn own_starts(&self, s: u64, task: &str) {
        let text = format!("Tool is running as a background task with task id: own/{task}\n");
        self.own(s, "GENERIC", "RUNNING", json!({"content":text}));
    }

    fn own_hears(&self, s: u64, task: &str) {
        let text = format!("Task id \"own/{task}\" finished with result: 0");
        self.own(s, "SYSTEM_MESSAGE", "DONE", json!({"content":text}));
    }

    fn own_says(&self, s: u64) {
        self.own(s, "PLANNER_RESPONSE", "DONE", json!({"content":"Text."}));
    }
}

/// agy moved a command to the background by itself. The steps are a recorded
/// session's.
#[test]
fn an_agy_session_waits_for_its_own_command() {
    let f = Files::new();
    let mut w = f.agy();
    let mut look = |s: u64| {
        assert_eq!(w.poll(f.at(s)), 0, "it is no agent");
        w.own_turn(f.at(s)).map(|t| (t.open, t.waits, t.at))
    };
    assert_eq!(look(1), None);
    f.own(2, "USER_INPUT", "DONE", json!({"content":"Run it."}));
    assert_eq!(look(3), Some((true, false, f.at(2))));
    let call = json!({"tool_calls":[{"name":"run_command"}]});
    f.own(2, "PLANNER_RESPONSE", "DONE", call);
    f.own_starts(10, "task-2");
    assert_eq!(look(11), Some((true, true, f.at(10))));
    f.own_says(20);
    assert_eq!(look(21), Some((false, true, f.at(20))));
    assert_eq!(look(69), Some((false, true, f.at(20))));
    f.own_hears(70, "task-2");
    assert_eq!(look(71), Some((true, false, f.at(70))));
    f.own_says(72);
    assert_eq!(look(73), Some((false, false, f.at(72))));
    // agy sums a finished conversation up later.
    f.own(90, "CHECKPOINT", "DONE", json!({}));
    assert_eq!(look(91), Some((false, false, f.at(72))));
    // A server it leaves running.
    f.own_starts(100, "task-9");
    f.own_says(101);
    let silence = CHILD_SILENCE.as_secs();
    assert_eq!(look(100 + silence).map(|t| t.1), Some(true));
    assert_eq!(look(101 + silence).map(|t| t.1), Some(false));
}

#[test]
fn an_agy_command_of_an_earlier_process_is_gone() {
    let f = Files::new();
    f.own_starts(5, "task-2");
    f.own_says(6);
    for adopted in [false, true] {
        let family = ChildFamily::Agy;
        let mut w = ChildWatch::new(family, f.path(CONV), f.at(60), adopted);
        w.poll(f.at(61));
        assert_eq!(w.own_turn(f.at(61)), None, "an old turn");
    }
    let mut w = ChildWatch::new(ChildFamily::Agy, f.path(CONV), f.at(60), false);
    f.own(62, "USER_INPUT", "DONE", json!({"content":"Hello again."}));
    f.own_says(64);
    w.poll(f.at(65));
    let own = w.own_turn(f.at(65)).unwrap();
    assert_eq!((own.open, own.waits), (false, false));
}

#[test]
fn a_killed_agy_child_has_ended() {
    let f = Files::new();
    let mut w = f.agy();
    f.sidecar(2, "SUBAGENT_STATE_ALIVE");
    f.step(5, "GENERIC", "DONE", json!({"content":"step"}));
    assert_eq!(w.poll(f.at(6)), 1);
    f.sidecar(9, "SUBAGENT_STATE_KILLED");
    assert_eq!(w.poll(f.at(10)), 0);
}

// ---- Grok ----

const GROK: &str = "sessions/%2Fw/01a1-parent";

impl Files {
    fn grok_meta(&self, s: u64, done: bool) {
        let mut v = json!({"subagent_id":"01a1-kid","child_session_id":"01a1-kid",
            "started_at":self.stamp(1)});
        if done {
            v["status"] = json!("completed");
            v["completed_at"] = json!(self.stamp(s));
        }
        self.replace(&format!("{GROK}/subagents/01a1-kid/meta.json"), s, v);
    }

    fn grok_event(&self, s: u64, kind: &str) {
        // The child runs in another folder, so in another sessions folder.
        self.line(
            "sessions/%2Fw%2Fsub/01a1-kid/events.jsonl",
            s,
            json!({"ts":self.stamp(s),"type":kind}),
        );
    }
}

#[test]
fn a_grok_child_works_until_its_turn_ends() {
    let f = Files::new();
    std::fs::create_dir_all(f.path(GROK)).unwrap();
    let mut w = ChildWatch::new(ChildFamily::Grok, f.path(GROK), f.t0, false);
    assert_eq!(w.poll(f.at(1)), 0);
    f.grok_meta(2, false);
    assert_eq!(w.poll(f.at(3)), 1);
    f.grok_event(4, "turn_started");
    f.grok_event(5, "phase_changed");
    assert_eq!(w.poll(f.at(6)), 1);
    f.grok_event(50, "turn_ended");
    assert_eq!(w.poll(f.at(51)), 0);
}

#[test]
fn a_grok_child_its_parent_recorded_as_completed_has_ended() {
    let f = Files::new();
    std::fs::create_dir_all(f.path(GROK)).unwrap();
    let mut w = ChildWatch::new(ChildFamily::Grok, f.path(GROK), f.t0, false);
    f.grok_meta(2, false);
    f.grok_event(4, "turn_started");
    assert_eq!(w.poll(f.at(5)), 1);
    f.grok_meta(9, true);
    assert_eq!(w.poll(f.at(10)), 0);
}

#[test]
fn only_the_clis_that_leave_a_trace_are_watched() {
    for family in ["claude", "codex", "agy", "grok"] {
        assert!(ChildFamily::of(family).is_some(), "{family}");
    }
    for family in ["opencode", "muse", "pi", "shell"] {
        assert!(ChildFamily::of(family).is_none(), "{family}");
    }
}
