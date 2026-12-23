//! The "is the agent's turn still open?" folds over Claude transcripts and
//! Codex rollouts (architecture-6-02) — moved here from
//! `otto-agent-run::turn_oracle` so the turn oracle (workflow steps, review
//! engine) and the session manager's idle sweep read ONE rule. The oracle
//! keeps its clocks and verdicts; the sweep asks [`tail_open`].
//!
//! Pure folds over transcript lines plus the byte-offset tails that feed them
//! incrementally ([`ClaudeTail`], [`CodexTail`]; blocking IO — call off the
//! runtime).
//!
//! Notification rule (one, shared): a `<task-notification>` is parsed
//! structurally (`<task-id>` + `<status>`, [`find_task_notifications`]); it
//! clears the task and re-opens the parent's turn — except a `queue-operation`
//! `remove` (never delivered) and an `attachment` line (claude staples a late
//! notification onto the user's NEXT prompt instead of waking the parent, so
//! an attachment tail is the normal end state of a finished session).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

/// What kind of harness task a pending id refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    /// `Agent` tool launch (`toolUseResult.status == "async_launched"`) or a
    /// `SendMessage` resume (`toolUseResult.resumedAgentId`).
    Agent,
    /// `Bash` with `run_in_background` (`toolUseResult.backgroundTaskId`).
    Bash,
}

/// A task the parent launched/resumed that has not reported back yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTask {
    pub id: String,
    pub kind: TaskKind,
    pub description: String,
    /// 0-based transcript line the launch was seen on.
    pub since_line: usize,
}

/// One pass over a claude session JSONL.
#[derive(Debug, Clone, Default)]
pub struct ClaudeScan {
    /// `completed_turn_count` semantics, skipping `isSidechain:true` lines.
    pub completed_turns: usize,
    pub last_turn_text: Option<String>,
    /// `timestamp` of the last MESSAGE-bearing line (idle-confirm clock).
    pub last_message_at: Option<SystemTime>,
    /// The last message line is an assistant `end_turn` and nothing after it
    /// is a message line or carries a `<task-notification>`.
    pub tail_is_assistant_end_turn: bool,
    /// The only post-end_turn lines are `queue-operation` lines.
    pub tail_evidence_is_queue_only: bool,
    /// Launched/resumed ids with no notification yet.
    pub pending: Vec<PendingTask>,
    /// id → last `<status>` seen (`completed|failed|killed|stopped`).
    pub notified: BTreeMap<String, String>,
    /// `transcript_api_error` verbatim.
    pub api_error: Option<String>,
    /// `timestamp` of the line that carried each id's notification — what gives
    /// the Agents tab a sub-agent's duration. Ids whose notification line had no
    /// parseable timestamp are absent.
    pub notified_at: BTreeMap<String, SystemTime>,
    /// The latest typed parent user prompt (sidechains excluded) — what the
    /// submit-confirm loop matches its prompt slice against.
    pub last_user_text: Option<String>,
    /// Number of parent user prompts, used to confirm a newly submitted turn.
    pub user_turns: usize,
    /// Completed assistant turns before the latest parent prompt (not its reply).
    pub completed_before_last_user: usize,
}

/// One pass over a codex rollout, limited to lines past the submit baseline.
#[derive(Debug, Clone, Default)]
pub struct CodexScan {
    /// `turn_id` of the LATEST `task_started`; `None` after its `turn_aborted`.
    pub latest_turn: Option<String>,
    pub turn_complete: bool,
    pub aborted_at: Option<SystemTime>,
    /// `task_complete.last_agent_message` — the reply text.
    pub last_agent_message: Option<String>,
    /// Highest `ordinal` seen on an `event_msg` line (the idle-confirm clock).
    pub last_event_ordinal: u64,
    /// A turn ended whose `task_started` is not among the lines read.
    ended_unseen: bool,
}

impl CodexScan {
    /// Is the latest turn still running? `Some(true)` = a `task_started` with
    /// no `task_complete` / `turn_aborted` of the SAME turn yet (a stale
    /// turn's completion never closes the live one); `None` = no turn seen.
    /// The first turn's instructions alone can outgrow a window, so an end
    /// without a start counts until a turn starts.
    pub fn tail_open(&self) -> Option<bool> {
        if self.latest_turn.is_some() {
            Some(!self.turn_complete)
        } else {
            (self.aborted_at.is_some() || self.ended_unseen).then_some(false)
        }
    }
}

/// The idle sweep's question over a transcript text window: is `provider`'s
/// turn open at the window's end? `None` for a provider without a rule, or a
/// window that holds no parent message (claude) / no turn (codex). Partial
/// lines (the window edge, a mid-append) fold as nothing.
pub fn tail_open(provider: &str, text: &str) -> Option<bool> {
    match provider {
        "claude" => {
            let mut st = ClaudeScanState::default();
            for line in text.lines() {
                st.feed_line(line);
            }
            st.tail_open()
        }
        "codex" => {
            let mut scan = CodexScan::default();
            for line in text.lines() {
                feed_codex_line(&mut scan, line, None);
            }
            scan.tail_open()
        }
        _ => None,
    }
}

/// Longest question [`tail_question`] returns, in characters.
const QUESTION_MAX_CHARS: usize = 160;

/// The question `provider`'s last turn ended with, over the same window as
/// [`tail_open`]: the reply's closing line when it asks something, or the title
/// of a multiple-choice question the user has not answered yet (Codex).
/// `None` while the turn runs, and for a provider without a rule.
pub fn tail_question(provider: &str, text: &str) -> Option<String> {
    match provider {
        "claude" => {
            let mut st = ClaudeScanState::default();
            for line in text.lines() {
                st.feed_line(line);
            }
            if !st.tail_end_turn {
                return None;
            }
            closing_question(st.scan.last_turn_text.as_deref()?)
        }
        "codex" => codex_tail_question(text),
        _ => None,
    }
}

/// [`tail_question`] for a rollout. Unlike [`feed_codex_line`], a completion
/// whose `task_started` lies before the window counts: a long turn outgrows it.
fn codex_tail_question(text: &str) -> Option<String> {
    const MARKS: [&str; 6] = [
        "task_started",
        "task_complete",
        "turn_aborted",
        "user_message",
        "UserMessage",
        ASK_CALL,
    ];
    /// The multiple-choice tool: it returns at once and the turn then ends.
    const ASK_CALL: &str = "request_user_input_async";
    // The turn a completion must name, once the window has shown one.
    let mut turn: Option<Option<String>> = None;
    let (mut closed, mut asked, mut reply) = (false, None, None);
    for line in text.lines() {
        let has = |m: &&str| memchr::memmem::find(line.as_bytes(), m.as_bytes()).is_some();
        if !MARKS.iter().any(has) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let p = &v["payload"];
        let id = p["turn_id"].as_str();
        let current = turn
            .as_ref()
            .is_none_or(|t| id.is_some() && t.as_deref() == id);
        match (v["type"].as_str(), p["type"].as_str()) {
            (Some("event_msg"), Some("task_started")) => {
                turn = Some(id.map(str::to_string));
                (closed, asked, reply) = (false, None, None);
            }
            (Some("event_msg"), Some("turn_aborted")) if current => {
                turn = Some(None);
                (closed, asked, reply) = (false, None, None);
            }
            (Some("event_msg"), Some("task_complete")) if current => {
                closed = true;
                reply = p["last_agent_message"].as_str().and_then(closing_question);
            }
            (Some("event_msg"), Some(kind))
                if kind == "user_message"
                    || (kind == "item_completed" && p["item"]["type"] == "UserMessage") =>
            {
                (asked, reply) = (None, None);
            }
            (Some("response_item"), Some("function_call")) if p["name"] == ASK_CALL => {
                asked = p["arguments"]
                    .as_str()
                    .and_then(|a| serde_json::from_str::<serde_json::Value>(a).ok())
                    .and_then(|a| {
                        let title = a["questions"][0]["title"].as_str()?.trim();
                        (!title.is_empty()).then(|| shorten_question(title))
                    });
            }
            _ => {}
        }
    }
    asked.or(reply).filter(|_| closed)
}

/// The last line of `reply` outside code fences, when it asks something.
fn closing_question(reply: &str) -> Option<String> {
    let mut fence: Option<&str> = None;
    let mut last = "";
    for line in reply.lines().map(str::trim) {
        let marker = fence_marker(line);
        match fence {
            Some(open) => {
                if marker.is_some_and(|m| m == line && m.starts_with(open)) {
                    fence = None;
                }
            }
            None if marker.is_some() => fence = marker,
            None if !line.is_empty() => last = line,
            None => {}
        }
    }
    question_line(last)
}

/// The run of backticks or tildes that makes `line` a code fence. With another
/// backtick after the run it is a code span (```` ```cargo test``` ````).
fn fence_marker(line: &str) -> Option<&str> {
    ['`', '~'].into_iter().find_map(|c| {
        let rest = line.trim_start_matches(c);
        let run = &line[..line.len() - rest.len()];
        (run.len() >= 3 && !(c == '`' && rest.contains(c))).then_some(run)
    })
}

/// `line` as a question of at most 160 characters without its markdown marks,
/// or `None` when it does not end with a question mark. A closing backtick is
/// not skipped: `grep foo?` in a code span asks nothing.
pub fn question_line(line: &str) -> Option<String> {
    const EMPHASIS: [char; 3] = ['*', '_', '~'];
    let line = line.trim();
    let body = line.trim_end_matches(EMPHASIS).trim_end();
    if !body.ends_with('?') || !body.contains(char::is_alphanumeric) {
        return None;
    }
    let mut text = body.trim_start_matches(['#', '>', ' ']);
    text = text
        .strip_prefix("- ")
        .or_else(|| text.strip_prefix("* "))
        .unwrap_or(text);
    if body.len() < line.len() {
        text = text.trim_start_matches(EMPHASIS);
    }
    Some(shorten_question(text.trim()))
}

/// Cut to [`QUESTION_MAX_CHARS`]: a long line keeps its last sentence, which is
/// the one that asks.
fn shorten_question(text: &str) -> String {
    let fits = |t: &str| t.chars().count() <= QUESTION_MAX_CHARS;
    if fits(text) {
        return text.to_string();
    }
    let start = [". ", "! ", "? "]
        .iter()
        .filter_map(|end| text.rfind(end).map(|i| i + end.len()))
        .max()
        .unwrap_or(0);
    let sentence = &text[start..];
    if fits(sentence) {
        return sentence.to_string();
    }
    format!("{}…", truncate_chars(sentence, QUESTION_MAX_CHARS - 1))
}

/// Walk a claude session JSONL once: turn count/text, the tail state, the
/// pending/notified task sets and the api-error fail-fast. One pass, no I/O.
pub fn scan_claude(jsonl: &str) -> ClaudeScan {
    let mut st = ClaudeScanState::default();
    for line in jsonl.lines() {
        st.feed_line(line);
    }
    st.view()
}

/// [`scan_claude`] as a left fold over lines, so a poller can feed only the
/// lines appended since its last tick ([`ClaudeTail`]) and still get exactly
/// the whole-file answer. Every field is either append-only or "state after
/// the last line", which is what makes the fold exact.
#[derive(Debug, Clone, Default)]
pub struct ClaudeScanState {
    scan: ClaudeScan,
    /// 0-based index of the next line (empty lines count, like `lines()`).
    line: usize,
    // Tail state, folded forward: `tail_end_turn` is "the last message line was
    // an assistant end_turn and nothing since wakes the parent"; the queue flags
    // record whether the ONLY thing since was a queue-operation line.
    tail_end_turn: bool,
    post_end_turn_queue_only: bool,
    saw_queue_after_end_turn: bool,
    /// A parent message line was folded (`tail_open` has something to say).
    saw_message: bool,
    /// The last message line says that the user stopped the turn.
    interrupted: bool,
}

/// How the line begins that Claude writes for the user when a turn is stopped
/// (`Esc`, "No" to a permission). It then waits for the next prompt.
pub(crate) const INTERRUPTED: &str = "[Request interrupted by user";

impl ClaudeScanState {
    /// The scan as of the lines fed so far.
    pub fn view(&self) -> ClaudeScan {
        let mut s = self.scan.clone();
        s.tail_is_assistant_end_turn = self.tail_end_turn;
        s.tail_evidence_is_queue_only =
            self.post_end_turn_queue_only && self.saw_queue_after_end_turn;
        s
    }

    /// Is the parent mid-turn as of the lines fed so far? `Some(true)` = the
    /// last message line is neither an assistant `end_turn` nor an interrupt, or
    /// a delivered notification since then will wake it; `None` = no parent
    /// message line yet (a fresh or unparseable window says nothing about the
    /// turn).
    pub fn tail_open(&self) -> Option<bool> {
        self.saw_message
            .then_some(!self.tail_end_turn && !self.interrupted)
    }

    /// Fold one line (without its `\n`).
    pub fn feed_line(&mut self, line: &str) {
        let i = self.line;
        self.line += 1;
        let s = &mut self.scan;
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        // Fast sidecar pre-skip before JSON parsing: pure sidecars carry no
        // message, toolUseResult, or queue-operation; skip unless the raw line
        // mentions a task notification or API error flag.
        if let Some(hdr) = crate::records::fast_header(line.as_bytes()) {
            if matches!(
                hdr.kind,
                Some(
                    "last-prompt"
                        | "mode"
                        | "permission-mode"
                        | "atis-latch"
                        | "bridge-session"
                        | "file-history-snapshot"
                        | "file-history-delta"
                        | "summary"
                        | "ai-title"
                        | "pr-link"
                        | "cost-state"
                )
            ) && memchr::memmem::find(line.as_bytes(), b"<task-notification>").is_none()
                && memchr::memmem::find(line.as_bytes(), b"isApiErrorMessage").is_none()
            {
                return;
            }
        }
        // A partially-written trailing line (and any metadata shape we don't
        // parse) contributes nothing — exactly what `completed_turn_count` does.
        let Ok(w) = serde_json::from_str::<ClaudeScanWire<'_>>(line) else {
            return;
        };
        let msg = w.message.as_ref();
        // `transcript_api_error` semantics: the FIRST api-error line wins, and
        // Parent prompt boundaries are counted after the sidechain filter.
        if s.api_error.is_none() && w.is_api_error_message.0 == Some(true) {
            s.api_error = msg.and_then(ClaudeMsgWire::api_error_text);
        }
        // Legacy in-file sub-agent lines: never a parent turn, never a task.
        if w.is_sidechain.0 == Some(true) {
            return;
        }
        let mut interrupted = false;
        if w.is_meta.0 != Some(true) && w.is_compact_summary.0 != Some(true) {
            if let Some(t) = msg.and_then(ClaudeMsgWire::user_prompt_text) {
                interrupted = t.starts_with(INTERRUPTED);
                s.last_user_text = Some(t);
                s.user_turns += 1;
                s.completed_before_last_user = s.completed_turns;
            }
        }
        let ts = w.timestamp.as_deref().and_then(parse_ts);
        let kind = w.kind.as_deref().unwrap_or("");
        let role = msg.and_then(|m| m.role.as_deref()).unwrap_or("");
        let is_message = matches!(role, "user" | "assistant");

        if is_message {
            self.saw_message = true;
            self.interrupted = interrupted;
            if ts.is_some() {
                s.last_message_at = ts;
            }
            let end_turn = role == "assistant"
                && msg.and_then(|m| m.stop_reason.as_deref()) == Some("end_turn");
            let text = end_turn
                .then(|| msg.and_then(ClaudeMsgWire::assistant_text))
                .flatten();
            match text {
                Some(t) => {
                    s.completed_turns += 1;
                    s.last_turn_text = Some(t);
                    self.tail_end_turn = true;
                    self.post_end_turn_queue_only = true;
                    self.saw_queue_after_end_turn = false;
                }
                None => {
                    self.tail_end_turn = false;
                    self.post_end_turn_queue_only = false;
                }
            }
        }

        // Launches / resumes (any non-sidechain line, message-bearing or not).
        if let Some(tur) = w.tool_use_result.as_ref() {
            if tur.status.as_deref() == Some("async_launched") {
                if let Some(id) = task_id_str(tur.agent_id.as_deref()) {
                    let desc = tur
                        .description
                        .as_deref()
                        .map(|d| truncate_chars(d, 80))
                        .unwrap_or_else(|| "sub-agent".to_string());
                    push_pending(&mut s.pending, id, TaskKind::Agent, desc, i);
                }
            }
            if let Some(id) = task_id_str(tur.background_task_id.as_deref()) {
                let desc = tur
                    .command
                    .as_deref()
                    .map(|c| truncate_chars(c, 80))
                    .unwrap_or_else(|| "background task".to_string());
                push_pending(&mut s.pending, id, TaskKind::Bash, desc, i);
            }
            // A `SendMessage` to a FINISHED agent resumes it — a later
            // notification follows, so the id is pending again.
            if let Some(id) = task_id_str(tur.resumed_agent_id.as_deref()) {
                s.notified.remove(&id);
                s.notified_at.remove(&id);
                push_pending(
                    &mut s.pending,
                    id,
                    TaskKind::Agent,
                    "resumed sub-agent".into(),
                    i,
                );
            }
            // `TaskStop` — the harness kills the task and NEVER sends a
            // `<task-notification>` for it (a `docker info` that timed out into
            // the background and was stopped 3s later held a step for the full
            // linger cap). The stop result is the completion signal.
            if tur
                .message
                .as_deref()
                .is_some_and(|m| m.starts_with("Successfully stopped task"))
            {
                if let Some(id) = task_id_str(tur.task_id.as_deref()) {
                    s.pending.retain(|p| p.id != id);
                    s.notified.insert(id.clone(), "stopped".to_string());
                    if let Some(t) = ts {
                        s.notified_at.insert(id, t);
                    }
                }
            }
        }

        // Notifications, wherever they ride (queue-operation line, user string
        // line, or embedded in a `tool_result` block) — matched on the RAW line.
        // Gate on a SIMD byte search so 99.9% of lines skip scanning entirely.
        let is_queue_op = kind == "queue-operation";
        if memchr::memmem::find(line.as_bytes(), b"<task-notification>").is_some() {
            let notes = find_task_notifications(line);
            for (id, status) in &notes {
                s.pending.retain(|p| &p.id != id);
                s.notified.insert(id.clone(), status.clone());
                if let Some(t) = ts {
                    s.notified_at.insert(id.clone(), t);
                }
            }
            if !notes.is_empty() {
                // A `remove`d notification is never delivered — it only clears the
                // task; the tail flag stays as it was.
                // An `attachment` notification is stapled onto the user's NEXT
                // prompt, not a wake-up: it is the normal tail of a finished
                // session that ran sub-agents (24 of the 40 most recent
                // transcripts on a reviewer's machine), so it clears the task but
                // leaves the turn closed.
                let removed = is_queue_op && w.operation.as_deref() == Some("remove");
                if !removed && kind != "attachment" {
                    self.tail_end_turn = false;
                    self.interrupted = false;
                    if !is_queue_op {
                        // A real wake-up line: the tail is no longer queue-only.
                        self.post_end_turn_queue_only = false;
                    }
                }
            }
        }
        if is_queue_op {
            self.saw_queue_after_end_turn = true;
        }
    }
}

/// Tolerant optional borrowed string: borrows directly from the JSON input when
/// unescaped, owns when escaped, and yields `None` for any non-string JSON type.
#[derive(Default)]
struct OptCowStr<'a>(Option<Cow<'a, str>>);

impl<'a> OptCowStr<'a> {
    fn as_deref(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for OptCowStr<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptCowStr<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(OptCowStr(Some(Cow::Borrowed(v))))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptCowStr(Some(Cow::Owned(v.to_owned()))))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptCowStr(Some(Cow::Owned(v))))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptCowStr(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptCowStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptCowStr(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// Tolerant optional bool: yields `None` for any non-bool JSON type.
#[derive(Default)]
struct OptBool(Option<bool>);

impl<'de> Deserialize<'de> for OptBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptBool;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(OptBool(Some(v)))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptBool(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptBool(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptBool(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct MaybeObj<T>(Option<T>);

impl<T> Default for MaybeObj<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> MaybeObj<T> {
    fn as_ref(&self) -> Option<&T> {
        self.0.as_ref()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for MaybeObj<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = MaybeObj<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(|v| MaybeObj(Some(v)))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(MaybeObj(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MaybeObj(None))
            }
        }
        deserializer.deserialize_any(V(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
struct ClaudeBlockWire<'a> {
    #[serde(rename = "type", default, borrow)]
    kind: OptCowStr<'a>,
    #[serde(default, borrow)]
    text: OptCowStr<'a>,
}

#[derive(Default)]
enum ClaudeContentWire<'a> {
    Str(Cow<'a, str>),
    Blocks(Vec<MaybeObj<ClaudeBlockWire<'a>>>),
    #[default]
    Other,
}

impl<'de: 'a, 'a> Deserialize<'de> for ClaudeContentWire<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ClaudeContentWire<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("string or array")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Str(Cow::Borrowed(v)))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Str(Cow::Owned(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Str(Cow::Owned(v)))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut blocks = Vec::new();
                while let Some(el) = seq.next_element::<MaybeObj<ClaudeBlockWire<'de>>>()? {
                    blocks.push(el);
                }
                Ok(ClaudeContentWire::Blocks(blocks))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ClaudeContentWire::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(ClaudeContentWire::Other)
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Deserialize)]
struct ClaudeMsgWire<'a> {
    #[serde(default, borrow)]
    role: OptCowStr<'a>,
    #[serde(default, borrow)]
    stop_reason: OptCowStr<'a>,
    #[serde(default, borrow)]
    content: ClaudeContentWire<'a>,
}

impl ClaudeMsgWire<'_> {
    fn api_error_text(&self) -> Option<String> {
        if self.role.as_deref() != Some("assistant") {
            return None;
        }
        let ClaudeContentWire::Blocks(blocks) = &self.content else {
            return None;
        };
        for b in blocks.iter().filter_map(MaybeObj::as_ref) {
            if b.kind.as_deref() == Some("text") {
                if let Some(t) = b.text.as_deref() {
                    if !t.trim().is_empty() {
                        return Some(t.trim().to_string());
                    }
                }
            }
        }
        None
    }

    fn user_prompt_text(&self) -> Option<String> {
        if self.role.as_deref() != Some("user") {
            return None;
        }
        let text = match &self.content {
            ClaudeContentWire::Str(s) => s.trim().to_string(),
            ClaudeContentWire::Blocks(blocks) => join_text_blocks(blocks),
            ClaudeContentWire::Other => return None,
        };
        (!text.is_empty()).then_some(text)
    }

    fn assistant_text(&self) -> Option<String> {
        let ClaudeContentWire::Blocks(blocks) = &self.content else {
            return None;
        };
        let text = join_text_blocks(blocks);
        (!text.is_empty()).then_some(text)
    }
}

fn join_text_blocks(blocks: &[MaybeObj<ClaudeBlockWire<'_>>]) -> String {
    let mut t = String::new();
    for b in blocks.iter().filter_map(MaybeObj::as_ref) {
        if b.kind.as_deref() != Some("text") {
            continue;
        }
        if let Some(s) = b.text.as_deref() {
            if !s.is_empty() {
                if !t.is_empty() {
                    t.push('\n');
                }
                t.push_str(s);
            }
        }
    }
    let trimmed = t.trim();
    if trimmed.len() == t.len() {
        t
    } else {
        trimmed.to_string()
    }
}

#[derive(Deserialize)]
struct ClaudeTurWire<'a> {
    #[serde(default, borrow)]
    status: OptCowStr<'a>,
    #[serde(rename = "agentId", default, borrow)]
    agent_id: OptCowStr<'a>,
    #[serde(default, borrow)]
    description: OptCowStr<'a>,
    #[serde(rename = "backgroundTaskId", default, borrow)]
    background_task_id: OptCowStr<'a>,
    #[serde(default, borrow)]
    command: OptCowStr<'a>,
    #[serde(rename = "resumedAgentId", default, borrow)]
    resumed_agent_id: OptCowStr<'a>,
    #[serde(default, borrow)]
    message: OptCowStr<'a>,
    #[serde(default, borrow)]
    task_id: OptCowStr<'a>,
}

#[derive(Deserialize)]
struct ClaudeScanWire<'a> {
    #[serde(rename = "isApiErrorMessage", default)]
    is_api_error_message: OptBool,
    #[serde(rename = "isSidechain", default)]
    is_sidechain: OptBool,
    #[serde(rename = "isMeta", default)]
    is_meta: OptBool,
    #[serde(rename = "isCompactSummary", default)]
    is_compact_summary: OptBool,
    #[serde(default, borrow)]
    timestamp: OptCowStr<'a>,
    #[serde(rename = "type", default, borrow)]
    kind: OptCowStr<'a>,
    #[serde(default, borrow)]
    operation: OptCowStr<'a>,
    #[serde(default, borrow)]
    message: MaybeObj<ClaudeMsgWire<'a>>,
    #[serde(rename = "toolUseResult", default, borrow)]
    tool_use_result: MaybeObj<ClaudeTurWire<'a>>,
}

fn task_id_str(s: Option<&str>) -> Option<String> {
    let s = s?.trim();
    valid_id(s).then(|| s.to_string())
}

/// `otto_orchestrator::claude_pty::last_user_text` for ONE parsed line: the
/// typed text of a `role:"user"` message (tool results carry no text blocks),
/// `None` when it has none — or when claude flagged the line `isMeta` (an
/// injected skill body, a local-command caveat) or `isCompactSummary` (the
/// `/compact` summary): those are not prompts the user typed
/// (integrations-6-02; same filter as `otto_sessions::titles`).
pub fn user_prompt_text(v: &serde_json::Value) -> Option<String> {
    if is_meta_line(v) {
        return None;
    }
    let msg = v.get("message")?;
    if msg.get("role").and_then(|r| r.as_str()) != Some("user") {
        return None;
    }
    let text = match msg.get("content")? {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Array(blocks) => {
            let mut t = String::new();
            for block in blocks {
                if block.get("type").and_then(|k| k.as_str()) != Some("text") {
                    continue;
                }
                if let Some(s) = block.get("text").and_then(|s| s.as_str()) {
                    if !s.is_empty() {
                        if !t.is_empty() {
                            t.push('\n');
                        }
                        t.push_str(s);
                    }
                }
            }
            t.trim().to_string()
        }
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// Incremental reader of one claude session JSONL for pollers: each
/// [`poll`](Self::poll) reads only the bytes appended since the last one,
/// folds the complete lines into a [`ClaudeScanState`] and answers exactly
/// what `scan_claude(&whole_file)` would. A 68 MB transcript used to be read
/// (9 ms) and parsed (63 ms) whole once a second per running agent; now the
/// first poll reads it once and every later poll costs O(new bytes).
///
/// A trailing line without its `\n` yet is evaluated on a scratch copy of the
/// state (whole-file `scan_claude` sees it too) and re-fed once complete. A
/// file that shrank or was replaced (different inode) restarts from byte 0.
/// Blocking IO — call off the runtime.
#[derive(Debug, Clone)]
pub struct ClaudeTail {
    lines: LineTail,
    state: ClaudeScanState,
}

impl ClaudeTail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            lines: LineTail::new(path.into()),
            state: ClaudeScanState::default(),
        }
    }

    /// Scan only what lies past byte `offset` — `completed_turn_text` of the
    /// tail a reused session appended after a brief. A file that shrinks below
    /// `offset` (or is replaced) is re-read from `offset`, never from 0: an
    /// older turn must not be mistaken for this one.
    pub fn from_offset(path: impl Into<PathBuf>, offset: u64) -> Self {
        Self {
            lines: LineTail::from(path.into(), offset),
            state: ClaudeScanState::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.lines.path
    }

    /// Bytes consumed so far (complete lines + the carried partial line).
    pub fn offset(&self) -> u64 {
        self.lines.offset
    }

    /// Read what was appended and return the up-to-date scan. `None` when the
    /// file does not exist / cannot be opened (the whole-file callers got no
    /// scan in that case either).
    pub fn poll(&mut self) -> Option<ClaudeScan> {
        self.lines.read(&mut self.state)?;
        Some(match self.lines.partial() {
            None => self.state.view(),
            Some(p) => {
                let mut scratch = self.state.clone();
                scratch.feed_line(&p);
                scratch.view()
            }
        })
    }
}

/// Claude's injected (not typed) user lines: `isMeta` / `isCompactSummary`.
pub fn is_meta_line(v: &serde_json::Value) -> bool {
    ["isMeta", "isCompactSummary"]
        .iter()
        .any(|k| v.get(*k).and_then(|b| b.as_bool()) == Some(true))
}

/// An opaque harness id: `[A-Za-z0-9_-]{1,64}`.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// De-duplicating push: a re-launch of an id we already hold is ignored.
fn push_pending(
    pending: &mut Vec<PendingTask>,
    id: String,
    kind: TaskKind,
    description: String,
    since_line: usize,
) {
    if pending.iter().any(|p| p.id == id) {
        return;
    }
    pending.push(PendingTask {
        id,
        kind,
        description,
        since_line,
    });
}

/// `s` trimmed and cut to `max` chars.
pub fn truncate_chars(s: &str, max: usize) -> String {
    otto_core::text::prefix_chars(s.trim(), max).to_string()
}

/// An RFC 3339 transcript timestamp.
pub fn parse_ts(s: &str) -> Option<SystemTime> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| SystemTime::from(d.with_timezone(&chrono::Utc)))
}

/// Every `<task-notification>` in one raw transcript line, as `(id, status)`.
/// Plain scanning (no regex dep): find the tag, then this notification's
/// `<task-id>`/`<status>` before the next one starts.
pub fn find_task_notifications(line: &str) -> Vec<(String, String)> {
    const NOTIF: &str = "<task-notification>";
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = line[pos..].find(NOTIF) {
        let start = pos + rel + NOTIF.len();
        let next = line[start..]
            .find(NOTIF)
            .map(|r| start + r)
            .unwrap_or(line.len());
        let seg = &line[start..next];
        pos = next.max(start);
        let Some((id, id_end)) = tag_value(seg, "<task-id>", "</task-id>", 0) else {
            continue;
        };
        if !valid_id(&id) {
            continue;
        }
        let status = tag_value(seg, "<status>", "</status>", id_end)
            .map(|(s, _)| s)
            .filter(|s| matches!(s.as_str(), "completed" | "failed" | "killed" | "stopped"))
            .unwrap_or_else(|| "completed".to_string());
        out.push((id, status));
    }
    out
}

/// `(value, end_offset)` of `open…close` in `seg` at/after `from`.
fn tag_value(seg: &str, open: &str, close: &str, from: usize) -> Option<(String, usize)> {
    if from >= seg.len() {
        return None;
    }
    let s = seg[from..].find(open)? + from + open.len();
    let e = seg[s..].find(close)? + s;
    Some((seg[s..e].to_string(), e + close.len()))
}

/// Walk a codex rollout past `after_ordinal`: the LATEST `task_started` turn,
/// whether its `task_complete` landed, and an abort of that same turn.
pub fn scan_codex(rollout: &str, after_ordinal: u64) -> CodexScan {
    let mut s = CodexScan::default();
    for line in rollout.lines() {
        feed_codex_line(&mut s, line, Some(after_ordinal));
    }
    s
}

/// [`scan_codex`] for one line — the scan is a left fold, so [`CodexTail`]
/// feeds only appended lines and gets the whole-file answer.
/// `after_ordinal: None` folds every line (the sweep's tail window has no
/// submit baseline).
pub fn feed_codex_line(s: &mut CodexScan, line: &str, after_ordinal: Option<u64>) {
    let line = line.trim();
    if line.is_empty() || memchr::memmem::find(line.as_bytes(), b"event_msg").is_none() {
        return;
    }
    #[derive(Deserialize)]
    struct CodexPayloadWire<'a> {
        #[serde(rename = "type", default, borrow)]
        kind: OptCowStr<'a>,
        #[serde(default, borrow)]
        turn_id: OptCowStr<'a>,
        #[serde(default, borrow)]
        last_agent_message: OptCowStr<'a>,
    }
    #[derive(Deserialize)]
    struct CodexScanWire<'a> {
        #[serde(default)]
        ordinal: Option<u64>,
        #[serde(rename = "type", default, borrow)]
        kind: OptCowStr<'a>,
        #[serde(default, borrow)]
        timestamp: OptCowStr<'a>,
        #[serde(default, borrow)]
        payload: MaybeObj<CodexPayloadWire<'a>>,
    }
    let Ok(w) = serde_json::from_str::<CodexScanWire<'_>>(line) else {
        return;
    };
    let ordinal = w.ordinal.unwrap_or(0);
    if after_ordinal.is_some_and(|after| ordinal <= after) {
        return;
    }
    if w.kind.as_deref() != Some("event_msg") {
        return;
    }
    s.last_event_ordinal = s.last_event_ordinal.max(ordinal);
    let Some(payload) = w.payload.as_ref() else {
        return;
    };
    let turn_id = payload.turn_id.as_deref();
    match payload.kind.as_deref().unwrap_or("") {
        "task_started" => {
            s.latest_turn = turn_id.map(str::to_string);
            s.turn_complete = false;
            s.last_agent_message = None;
            s.aborted_at = None;
        }
        "turn_aborted" if turn_id.is_some() && turn_id == s.latest_turn.as_deref() => {
            s.latest_turn = None;
            s.turn_complete = false;
            s.last_agent_message = None;
            s.aborted_at = w
                .timestamp
                .as_deref()
                .and_then(parse_ts)
                .or_else(|| Some(SystemTime::now()));
        }
        "task_complete" if turn_id.is_some() && turn_id == s.latest_turn.as_deref() => {
            s.turn_complete = true;
            s.last_agent_message = payload.last_agent_message.as_deref().map(str::to_string);
        }
        "turn_aborted" | "task_complete" if s.latest_turn.is_none() => s.ended_unseen = true,
        _ => {}
    }
}

/// A left fold over transcript lines that [`LineTail`] drives.
trait LineSink {
    fn reset(&mut self);
    fn feed(&mut self, line: &str);
}

impl LineSink for ClaudeScanState {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn feed(&mut self, line: &str) {
        self.feed_line(line);
    }
}

/// `CodexScan` + its submit baseline.
#[derive(Debug, Clone, Default)]
struct CodexSink {
    scan: CodexScan,
    after_ordinal: u64,
}

impl LineSink for CodexSink {
    fn reset(&mut self) {
        self.scan = CodexScan::default();
    }
    fn feed(&mut self, line: &str) {
        feed_codex_line(&mut self.scan, line, Some(self.after_ordinal));
    }
}

/// Byte-offset line reader shared by [`ClaudeTail`] / [`CodexTail`]: reads
/// only what was appended since the last call, hands out complete lines and
/// carries the partial one. A file that shrank or was replaced (new inode)
/// reports `restarted` and is re-read from byte 0. Blocking IO.
#[derive(Debug, Clone)]
struct LineTail {
    path: PathBuf,
    /// Where reading starts (and restarts): 0, or a caller's baseline.
    base: u64,
    offset: u64,
    partial: Vec<u8>,
    ino: Option<u64>,
}

impl LineTail {
    fn new(path: PathBuf) -> Self {
        Self::from(path, 0)
    }

    fn from(path: PathBuf, base: u64) -> Self {
        Self {
            path,
            base,
            offset: base,
            partial: Vec::new(),
            ino: None,
        }
    }

    /// Feed each newly completed line to `sink` (reset first when the file
    /// restarted). `None` when the file cannot be opened.
    fn read<S: LineSink>(&mut self, sink: &mut S) -> Option<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&self.path).ok()?;
        let meta = f.metadata().ok()?;
        let len = meta.len();
        #[cfg(unix)]
        let ino = {
            use std::os::unix::fs::MetadataExt;
            Some(meta.ino())
        };
        #[cfg(not(unix))]
        let ino: Option<u64> = None;
        let restarted = len < self.offset || (self.ino.is_some() && self.ino != ino);
        self.ino = ino;
        if restarted {
            self.offset = self.base;
            self.partial.clear();
            sink.reset();
        }
        if len > self.offset {
            let mut fresh = Vec::with_capacity((len - self.offset) as usize);
            let ok = f.seek(SeekFrom::Start(self.offset)).is_ok()
                && f.take(len - self.offset).read_to_end(&mut fresh).is_ok();
            if ok {
                self.offset += fresh.len() as u64;
                let mut buf = std::mem::take(&mut self.partial);
                buf.extend_from_slice(&fresh);
                let mut start = 0usize;
                for nl in memchr::memchr_iter(b'\n', &buf) {
                    let l = &buf[start..nl];
                    start = nl + 1;
                    match std::str::from_utf8(l) {
                        Ok(s) => sink.feed(s),
                        Err(_) => sink.feed(&String::from_utf8_lossy(l)),
                    }
                }
                if start == 0 {
                    self.partial = buf;
                } else {
                    self.partial = buf[start..].to_vec();
                }
            }
        }
        Some(())
    }

    /// The trailing line still being written (whole-file scans see it too).
    fn partial(&self) -> Option<std::borrow::Cow<'_, str>> {
        (!self.partial.is_empty()).then(|| String::from_utf8_lossy(&self.partial))
    }
}

/// Incremental [`scan_codex`] over one rollout (see [`ClaudeTail`]).
#[derive(Debug, Clone)]
pub struct CodexTail {
    lines: LineTail,
    sink: CodexSink,
}

impl CodexTail {
    pub fn new(path: impl Into<PathBuf>, after_ordinal: u64) -> Self {
        Self::at(path, after_ordinal, 0, None)
    }

    /// Start tailing `path` at a previously scanned `(byte_offset, ino)`
    /// checkpoint so long resumed Codex rollouts avoid re-reading historical
    /// lines from byte 0 (`base` remains `0` so file shrinkage/replacement resets
    /// cleanly to byte 0).
    pub fn at(
        path: impl Into<PathBuf>,
        after_ordinal: u64,
        byte_offset: u64,
        ino: Option<u64>,
    ) -> Self {
        Self {
            lines: LineTail {
                path: path.into(),
                base: 0,
                offset: byte_offset,
                partial: Vec::new(),
                ino,
            },
            sink: CodexSink {
                scan: CodexScan::default(),
                after_ordinal,
            },
        }
    }

    pub fn path(&self) -> &Path {
        &self.lines.path
    }

    pub fn after_ordinal(&self) -> u64 {
        self.sink.after_ordinal
    }

    /// `scan_codex(&whole_file, after_ordinal)`, reading only new bytes.
    pub fn poll(&mut self) -> Option<CodexScan> {
        self.lines.read(&mut self.sink)?;
        Some(match self.lines.partial() {
            None => self.sink.scan.clone(),
            Some(p) => {
                let mut s = self.sink.scan.clone();
                feed_codex_line(&mut s, &p, Some(self.sink.after_ordinal));
                s
            }
        })
    }
}

/// Snapshot of a codex rollout's highest `ordinal` and complete-line EOF offset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexBaseline {
    pub ordinal: u64,
    pub byte_offset: u64,
    pub ino: Option<u64>,
}

/// Scan the tail chunk of `path` (falling back to a streaming scan only if no
/// ordinal appears in the tail 64 KiB) without allocating a whole-file `String`.
pub fn codex_baseline(path: &Path) -> CodexBaseline {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return CodexBaseline::default();
    };
    let Ok(meta) = f.metadata() else {
        return CodexBaseline::default();
    };
    let len = meta.len();
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        Some(meta.ino())
    };
    #[cfg(not(unix))]
    let ino: Option<u64> = None;
    if len == 0 {
        return CodexBaseline {
            ordinal: 0,
            byte_offset: 0,
            ino,
        };
    }

    const TAIL_BYTES: u64 = 64 * 1024;
    let tail_start = len.saturating_sub(TAIL_BYTES);
    let mut tail_buf = Vec::with_capacity((len - tail_start) as usize);
    if f.seek(SeekFrom::Start(tail_start)).is_err() || f.read_to_end(&mut tail_buf).is_err() {
        return CodexBaseline::default();
    }

    let last_nl = memchr::memrchr(b'\n', &tail_buf);
    let byte_offset = if let Some(pos) = last_nl {
        tail_start + pos as u64 + 1
    } else if tail_start == 0 {
        0
    } else {
        let mut pos = tail_start;
        let mut probe = vec![0u8; TAIL_BYTES as usize];
        let mut found_offset = 0u64;
        while pos > 0 {
            let start = pos.saturating_sub(TAIL_BYTES);
            let want = (pos - start) as usize;
            if f.seek(SeekFrom::Start(start)).is_err() || f.read_exact(&mut probe[..want]).is_err()
            {
                break;
            }
            if let Some(nl) = memchr::memrchr(b'\n', &probe[..want]) {
                found_offset = start + nl as u64 + 1;
                break;
            }
            pos = start;
        }
        found_offset
    };

    let parse_line_ord = |line: &str| -> Option<u64> {
        if !line.contains("\"ordinal\"") {
            return None;
        }
        serde_json::from_str::<serde_json::Value>(line.trim())
            .ok()?
            .get("ordinal")?
            .as_u64()
    };

    let complete_end_in_tail = last_nl.map_or(tail_buf.len(), |p| p + 1);
    let first_complete_start = if tail_start == 0 {
        0usize
    } else {
        match memchr::memchr(b'\n', &tail_buf[..complete_end_in_tail]) {
            Some(nl) => nl + 1,
            None => complete_end_in_tail,
        }
    };
    let mut max_ord = 0u64;
    let mut saw_ord = false;
    if first_complete_start < tail_buf.len() {
        let slice = String::from_utf8_lossy(&tail_buf[first_complete_start..]);
        for line in slice.lines() {
            if let Some(o) = parse_line_ord(line) {
                saw_ord = true;
                max_ord = max_ord.max(o);
            }
        }
    }
    if !saw_ord && tail_start > 0 && f.seek(SeekFrom::Start(0)).is_ok() {
        // The first line of the tail was skipped because it may straddle
        // the split. Include its suffix here so the fallback can parse it.
        let mut reader = BufReader::new(f.take(tail_start + first_complete_start as u64));
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if let Some(o) = parse_line_ord(&line) {
                max_ord = max_ord.max(o);
            }
            line.clear();
        }
    }

    CodexBaseline {
        ordinal: max_ord,
        byte_offset,
        ino,
    }
}

/// The rollout's highest `ordinal` (0 for a missing/empty file) — the submit
/// baseline, so a prior turn's `task_complete` can't be read as this one's.
pub fn codex_last_ordinal(rollout: &str) -> u64 {
    rollout
        .lines()
        .filter_map(|l| {
            if !l.contains("\"ordinal\"") {
                return None;
            }
            serde_json::from_str::<serde_json::Value>(l.trim()).ok()
        })
        .filter_map(|v| v.get("ordinal").and_then(|o| o.as_u64()))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = r#"{"type":"user","message":{"role":"user","content":"go"}}"#;
    const END_TURN: &str = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"done"}]}}"#;
    const NOTE: &str =
        "<task-notification><task-id>a1</task-id><status>completed</status></task-notification>";

    fn after_end_turn(line: &str) -> String {
        format!("{USER}\n{END_TURN}\n{line}\n")
    }

    /// The one notification rule the oracle and the idle sweep share: a
    /// delivered structural notification re-opens the turn; a `remove`d queue
    /// entry, an `attachment` staple and a tag-less mention do not. Each case
    /// also lands in `scan_claude`'s tail flag, so the two consumers agree.
    #[test]
    fn notification_rule_is_pinned() {
        let delivered =
            format!(r#"{{"type":"user","message":{{"role":"user","content":"{NOTE}"}}}}"#);
        let queued =
            format!(r#"{{"type":"queue-operation","operation":"enqueue","content":"{NOTE}"}}"#);
        let removed =
            format!(r#"{{"type":"queue-operation","operation":"remove","content":"{NOTE}"}}"#);
        let attached = format!(r#"{{"type":"attachment","content":{{"text":"{NOTE}"}}}}"#);
        // A non-message line that merely mentions the tag (no `<task-id>`):
        // the sweep's old raw-substring rule re-opened the turn on it.
        let tagless =
            r#"{"type":"system","content":"<task-notification>id=1</task-notification>"}"#;
        for (line, open) in [
            (delivered.as_str(), true),
            (queued.as_str(), true),
            (removed.as_str(), false),
            (attached.as_str(), false),
            (tagless, false),
        ] {
            let text = after_end_turn(line);
            assert_eq!(tail_open("claude", &text), Some(open), "{line}");
            assert_eq!(
                scan_claude(&text).tail_is_assistant_end_turn,
                !open,
                "{line}"
            );
        }
        // Every structural form clears the task, even when it doesn't wake.
        assert!(scan_claude(&after_end_turn(&attached))
            .notified
            .contains_key("a1"));
    }

    #[test]
    fn claude_tail_open_needs_a_parent_message() {
        assert_eq!(tail_open("claude", ""), None);
        assert_eq!(tail_open("claude", "{\"type\":\"summary\"}\n"), None);
        let side = r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","stop_reason":"tool_use","content":[]}}"#;
        assert_eq!(tail_open("claude", &format!("{side}\n")), None);
        assert_eq!(tail_open("claude", &after_end_turn(side)), Some(false));
        assert_eq!(tail_open("claude", &format!("{USER}\n")), Some(true));
        assert_eq!(tail_open("agy", &format!("{USER}\n")), None);
    }

    /// Esc, or "No" to a permission: Claude writes this line and waits.
    #[test]
    fn claude_tail_is_closed_after_an_interrupt() {
        for cut in [
            "[Request interrupted by user]",
            "[Request interrupted by user for tool use]",
        ] {
            let cut = serde_json::json!({"type": "user", "message": {"role": "user",
                "content": [{"type": "text", "text": cut}]}});
            let text = format!("{USER}\n{cut}\n");
            assert_eq!(tail_open("claude", &text), Some(false), "{cut}");
            assert!(!scan_claude(&text).tail_is_assistant_end_turn, "no reply");
            let next = format!("{text}{USER}\n");
            assert_eq!(tail_open("claude", &next), Some(true), "{cut}");
            let asked = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"Red or blue?"}]}}"#;
            assert!(tail_question("claude", asked).is_some());
            let later = format!("{asked}\n{text}");
            assert_eq!(tail_question("claude", &later), None, "an older reply");
        }
    }

    #[test]
    fn codex_tail_open_follows_the_latest_turn_without_a_baseline() {
        // No `ordinal` at all: the sweep's window has no submit baseline.
        let ev = |kind: &str, t: &str| {
            format!(r#"{{"type":"event_msg","payload":{{"type":"{kind}","turn_id":"{t}"}}}}"#)
        };
        let open = |lines: &[String]| tail_open("codex", &(lines.join("\n") + "\n"));
        assert_eq!(open(&[]), None);
        assert_eq!(open(&[ev("task_started", "t1")]), Some(true));
        assert_eq!(
            open(&[ev("task_started", "t1"), ev("task_complete", "t1")]),
            Some(false)
        );
        assert_eq!(
            open(&[ev("task_started", "t1"), ev("turn_aborted", "t1")]),
            Some(false)
        );
        assert_eq!(
            open(&[
                ev("task_started", "t1"),
                ev("task_started", "t2"),
                ev("task_complete", "t1")
            ]),
            Some(true),
            "a stale turn's completion does not close the live one"
        );
        // The window can begin after the start of a turn. What the turn left
        // behind may still write.
        let item = ev("item_completed", "t1");
        for end in ["turn_aborted", "task_complete"] {
            assert_eq!(open(&[ev(end, "t1")]), Some(false), "{end}");
            assert_eq!(open(&[ev(end, "t1"), item.clone()]), Some(false), "{end}");
            let next = [ev(end, "t1"), ev("task_started", "t2")];
            assert_eq!(open(&next), Some(true), "{end}");
        }
        assert_eq!(open(&[item]), None);
        // The oracle's baseline still filters (ordinal-less lines are 0).
        assert_eq!(scan_codex(&ev("task_started", "t1"), 0).latest_turn, None);
    }

    /// integrations-6-02: an injected `isMeta` skill body (or a compact
    /// summary) after the typed prompt is not a new prompt — the submit
    /// confirm loop would otherwise match its slice against the skill text.
    #[test]
    fn meta_user_lines_are_not_prompts() {
        let skill = r#"{"type":"user","isMeta":true,"message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill: /x"}]}}"#;
        let compact = r#"{"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued"}}"#;
        let scan = scan_claude(&format!("{USER}\n{skill}\n{compact}\n"));
        assert_eq!(scan.last_user_text.as_deref(), Some("go"));
        assert_eq!(scan.user_turns, 1);
    }

    #[test]
    fn codex_baseline_includes_an_ordinal_spanning_the_tail_cut() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rollout.jsonl");
        let line = format!(
            "{{\"ordinal\":42,\"type\":\"response_item\",\"payload\":\"{}\"}}\n",
            "x".repeat(70000)
        );
        std::fs::write(&p, &line).unwrap();
        assert_eq!(codex_baseline(&p).ordinal, codex_last_ordinal(&line));
    }

    #[test]
    fn codex_abort_revokes_a_previously_observed_completion() {
        let scan = scan_codex(
            r#"{"ordinal":1,"type":"event_msg","payload":{"type":"task_started","turn_id":"t"}}
{"ordinal":2,"type":"event_msg","payload":{"type":"task_complete","turn_id":"t","last_agent_message":"answer"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"t"}}
"#,
            0,
        );
        assert!(scan.aborted_at.is_some());
        assert!(!scan.turn_complete);
        assert_eq!(scan.last_agent_message, None);
    }

    #[test]
    fn codex_baseline_and_tail_at_skips_historical_lines() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rollout.jsonl");
        let old = concat!(
            r#"{"ordinal":1,"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#,
            "\n",
            r#"{"ordinal":2,"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#,
            "\n"
        );
        std::fs::write(&p, old).unwrap();
        let base = codex_baseline(&p);
        assert_eq!(base.ordinal, 2);
        assert_eq!(base.byte_offset, old.len() as u64);

        let mut tail = CodexTail::at(&p, base.ordinal, base.byte_offset, base.ino);
        let initial = tail.poll().unwrap();
        assert!(initial.latest_turn.is_none());

        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(
            f,
            r#"{{"ordinal":3,"type":"event_msg","payload":{{"type":"task_started","turn_id":"t2"}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"ordinal":4,"type":"event_msg","payload":{{"type":"task_complete","turn_id":"t2"}}}}"#
        )
        .unwrap();
        let updated = tail.poll().unwrap();
        assert_eq!(updated.latest_turn.as_deref(), Some("t2"));
        assert!(updated.turn_complete);
    }

    fn claude_line(role: &str, text: &str, stop: Option<&str>) -> String {
        serde_json::json!({"type": role, "message": {"role": role, "stop_reason": stop,
            "content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    /// One closed turn whose reply is `t`.
    fn claude_done(t: &str) -> String {
        let (ask, reply) = (
            claude_line("user", "go", None),
            claude_line("assistant", t, Some("end_turn")),
        );
        format!("{ask}\n{reply}\n")
    }

    /// The same reply in a turn that still runs.
    fn claude_open(t: &str) -> String {
        claude_line("assistant", t, Some("tool_use"))
    }

    fn codex_event(payload: serde_json::Value) -> String {
        serde_json::json!({"type": "event_msg", "payload": payload}).to_string() + "\n"
    }

    fn codex_started(turn: &str) -> String {
        codex_event(serde_json::json!({"type": "task_started", "turn_id": turn}))
    }

    fn codex_complete(turn: &str, t: &str) -> String {
        codex_event(serde_json::json!({"type": "task_complete", "turn_id": turn,
            "last_agent_message": t}))
    }

    /// One closed turn whose reply is `t`.
    fn codex_done(t: &str) -> String {
        codex_started("t1") + &codex_complete("t1", t)
    }

    fn codex_call(title: &str) -> String {
        let arguments =
            serde_json::json!({"questions": [{"title": title, "options": ["Red", "Blue"]}]});
        serde_json::json!({"type": "response_item", "payload": {"type": "function_call",
            "name": "request_user_input_async", "arguments": arguments.to_string()}})
        .to_string()
            + "\n"
    }

    /// A closed turn that asked with the multiple-choice tool.
    fn codex_asked(title: &str) -> String {
        codex_started("t1")
            + &codex_call(title)
            + &codex_complete("t1", "I've sent the multiple-choice question.")
    }

    #[test]
    fn tail_question_is_the_closing_question_of_a_closed_turn() {
        assert_eq!(
            tail_question(
                "claude",
                &claude_done("Done.\n\nWant me to open a pull request?")
            )
            .as_deref(),
            Some("Want me to open a pull request?")
        );
        assert_eq!(
            tail_question("codex", &codex_done("Which one: red or blue?")).as_deref(),
            Some("Which one: red or blue?")
        );
        assert_eq!(
            tail_question(
                "claude",
                &claude_done("Why did it fail? The path was wrong. Fixed.")
            ),
            None
        );
        assert_eq!(
            tail_question("claude", &claude_done("Run this:\n```\ngrep foo?\n```")),
            None
        );
        assert_eq!(
            tail_question("claude", &claude_done("Should I run this?\n```\nrm x\n```")).as_deref(),
            Some("Should I run this?")
        );
        // A code span on its own line opens no fence.
        let span = |end: &str| claude_done(&format!("Shall I run it?\n```cargo test```\n{end}"));
        assert_eq!(tail_question("claude", &span("Done.")), None);
        assert_eq!(
            tail_question("claude", &span("Or skip it?")).as_deref(),
            Some("Or skip it?")
        );
        assert_eq!(
            tail_question("claude", &claude_open("Should I continue?")),
            None
        );
        assert_eq!(tail_question("agy", "Should I continue?"), None);
    }

    #[test]
    fn a_codex_multiple_choice_question_waits_until_the_user_writes() {
        let asked = codex_asked("Do you prefer red or blue?");
        assert_eq!(
            tail_question("codex", &asked).as_deref(),
            Some("Do you prefer red or blue?")
        );
        // Still running: nothing to answer yet.
        let running = codex_started("t1") + &codex_call("Red or blue?");
        assert_eq!(tail_question("codex", &running), None);
        // Answered, in the layout of older and of current Codex.
        for answer in [
            serde_json::json!({"type": "user_message", "message": "Red"}),
            serde_json::json!({"type": "item_completed", "item": {"type": "UserMessage",
                "content": [{"type": "text", "text": "Red"}]}}),
        ] {
            assert_eq!(
                tail_question("codex", &(asked.clone() + &codex_event(answer.clone()))),
                None
            );
            // ... also while the asking turn still ran.
            let steered =
                running.clone() + &codex_event(answer) + &codex_complete("t1", "Red it is.");
            assert_eq!(tail_question("codex", &steered), None);
        }
        // The next turn, open and then closed without a question.
        let next = asked + &codex_started("t2");
        assert_eq!(tail_question("codex", &next), None);
        assert_eq!(
            tail_question("codex", &(next + &codex_complete("t2", "Done."))),
            None
        );
    }

    #[test]
    fn a_codex_turn_that_started_before_the_window_still_asks() {
        assert_eq!(
            tail_question("codex", &codex_complete("t1", "Go on?")).as_deref(),
            Some("Go on?")
        );
        // An interrupted turn asks nothing, even if its completion follows.
        let aborted = codex_event(serde_json::json!({"type": "turn_aborted", "turn_id": "t1"}));
        for start in [codex_started("t1"), String::new()] {
            let text = start + &aborted + &codex_complete("t1", "Go on?");
            assert_eq!(tail_question("codex", &text), None);
        }
    }

    #[test]
    fn question_line_drops_markdown_and_keeps_the_question_of_a_long_line() {
        let q = |l: &str| question_line(l);
        assert_eq!(q("**Red or blue?**").as_deref(), Some("Red or blue?"));
        assert_eq!(q("- Red or blue?").as_deref(), Some("Red or blue?"));
        assert_eq!(q("**Q:** red?").as_deref(), Some("**Q:** red?"));
        assert_eq!(q("Run `grep foo?`"), None);
        assert_eq!(q("???"), None);
        let long = format!("{}. Shall I push?", "I changed a file".repeat(20));
        assert_eq!(q(&long).as_deref(), Some("Shall I push?"));
        let endless = q(&format!("{}?", "é".repeat(400))).unwrap();
        assert_eq!(endless.chars().count(), 160);
    }
}
