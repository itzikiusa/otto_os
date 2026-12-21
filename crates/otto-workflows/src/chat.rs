//! Start a workflow from a chat message (Slack/Telegram/webhook), three ways:
//!
//! 1. **Legacy structured command** (field labels are case-insensitive;
//!    `Goals:` may be a bullet list or an inline comma list):
//!
//!    ```text
//!    @otto
//!    Action: Workflow
//!    Name: <workflow name>
//!    Msg: please do x y z, follow all relevant rules
//!    Jira ticket: PROJ-1111
//!    Working Directory: ~/path
//!    Branch: release/base-branch, create wt from it
//!    Relevant Info: ~/a, ~/b
//!    Goals:
//!      - 100% test coverage
//!      - under 2 minutes runtime
//!    ```
//!
//! 2. **Simplified command**: `run <name>: <prompt>` / `workflow <name>: …` /
//!    `run workflow <name>: …` ([`parse_run_command`]).
//!
//! 3. **Channel bindings**: a `chat`-kind [`otto_state::WorkflowTrigger`] pins a
//!    workflow to a channel/chat(/thread), so any message there starts it
//!    without a keyword ([`binding_matches`]).
//!
//! Every parser here reads PLAIN text — what the person typed. Slack's wire
//! encoding (`&amp;`, `<@U…>`, `<url|label>`) is decoded once, by the Slack
//! listener (`otto_channels::slack::decode_slack_text`), before the bridge
//! hands the message on; Telegram and webhook text never carried it. So no
//! entity decoding and no `<…>` stripping happens here: a second pass mangled
//! what the person wrote (`Name: A <B>` → `A B`, `x < 5 and y > 3` →
//! `x  5 and y  3`, a typed `&lt;` → `<`).
//!
//! All three are pure-parsed + unit-tested; [`WorkflowChatTriggerImpl::try_start`]
//! resolves in that order and starts a run whose input carries the parsed
//! fields (so the first node — e.g. a "prepare relevant info" agent — can
//! gather context and pass it downstream).

use std::collections::HashMap;

use async_trait::async_trait;
use otto_channels::adapter::InboundAttachment;
use otto_channels::workflow_trigger::{WorkflowChatAck, WorkflowChatTrigger};
use otto_core::event::Event;
use otto_core::workflows::{AttachmentSource, NodeStatus, Workflow, WorkflowRun};
use otto_state::{TriggersRepo, WorkflowTrigger, WorkflowsRepo};
use serde_json::{json, Value};

use crate::chat_resolve::{
    ambiguous_reply, no_such_workflow_reply, resolve_name, NameMatch, SlotOutlook,
};
use crate::chat_status::{ChatUpdates, ChatView};
use crate::run_queue::{max_parallel_runs, slot_outlook_now};
use crate::trigger_outcome::{self, TriggerOutcome};
use crate::WorkflowCtx;

/// Our own acknowledgement replies always start with this. Defensive loop
/// guard: the Slack/Telegram adapters already drop the bot's own inbound
/// messages (see `otto-channels/src/slack.rs`'s `bot_id` check — Telegram's
/// `getUpdates` long-poll structurally never returns the bot's own sends), but
/// the binding path checks this too so a relayed/edited copy of our ack can
/// never be mistaken for a chat-binding trigger.
const ACK_PREFIX: &str = "🚀 Started workflow";

/// The ack's prefix when every run slot is taken and the run waits its turn —
/// "Started" would be a lie for the 30–60 minutes it can sit in the queue.
/// Recognised by the same loop guard.
const QUEUED_PREFIX: &str = "⏳ Queued workflow";

/// True when `text` is (the start of) our own ack reply.
pub(crate) fn is_own_ack(text: &str) -> bool {
    text.starts_with(ACK_PREFIX) || text.starts_with(QUEUED_PREFIX)
}

/// The acknowledgement for an admitted run: whether it started or queued
/// (`outlook` `None` = the slot lookup failed; reads as started, the wording
/// from before the queue existed), the `goals` echo of the structured
/// command, then any `notes` (a reinterpreted field, a fuzzy name match).
fn ack_reply(
    name: &str,
    run_id: &str,
    outlook: Option<SlotOutlook>,
    cap: usize,
    goals: Option<&str>,
    notes: &[String],
) -> String {
    let mut s = match outlook {
        Some(SlotOutlook::Queued { ahead }) => {
            let mut s = format!(
                "{QUEUED_PREFIX} **{name}** (run `{run_id}`) behind {ahead} run{}. It starts when a \
                 slot frees (at most {cap} run at once).",
                if ahead == 1 { "" } else { "s" }
            );
            if let Some(g) = goals {
                use std::fmt::Write as _;
                let _ = write!(s, " Goals: {g}.");
            }
            s
        }
        _ => match goals {
            Some(g) => {
                format!("{ACK_PREFIX} **{name}** (run `{run_id}`). Working through the steps now — goals: {g}.")
            }
            None => {
                format!("{ACK_PREFIX} **{name}** (run `{run_id}`). Working through the steps now.")
            }
        },
    };
    for note in notes {
        s.push('\n');
        s.push_str(note);
    }
    s.push_str(" Reply `status` · `skip` · `abort` · `help` in this thread to control it.");
    s
}

/// The ack note when the typed name only matched once normalised (a hyphen
/// for an em dash, other spacing) — say which workflow actually runs.
fn matched_name_note(typed: &str, actual: &str) -> Option<String> {
    let typed = typed.trim();
    let actual_trimmed = actual.trim();
    let differs = if typed.is_ascii() && actual_trimmed.is_ascii() {
        !typed.eq_ignore_ascii_case(actual_trimmed)
    } else {
        typed.to_lowercase() != actual_trimmed.to_lowercase()
    };
    differs.then(|| format!("ℹ️ No workflow is named exactly \"{typed}\" — matched **{actual}**."))
}

/// A reply that refuses an explicit trigger (logged at warn by the caller).
fn refusal(reply: String) -> WorkflowChatAck {
    WorkflowChatAck { reply }
}

/// How a typed workflow name resolved in the receiving workspace.
enum Resolved {
    Found(Box<Workflow>),
    /// No (single) workflow by that name — the reply names the closest.
    Missing(String),
    /// The lookup itself failed — the reply says so.
    Failed(String),
}

/// A control command a user can send in a running workflow's chat thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WfControl {
    /// Report the run's current step + progress (non-intrusive; never prompts
    /// the running agent).
    Status,
    /// Review the latest PR revision, retaining this run as historical evidence.
    ReReview,
    /// Skip the currently-running step and continue the run.
    Skip,
    /// Cancel the run and stop its agents.
    Abort,
    /// Print the static command guide (discoverability entry point).
    Help,
}

/// One control operation. THE single source of truth: `parse_wf_control` matches
/// against `synonyms`, and `wf_controls_help` renders `description`/`example` —
/// add a synonym or an op here and both the parser and the guide stay in sync.
struct WfOp {
    canonical: &'static str,
    variant: WfControl,
    synonyms: &'static [&'static str],
    description: &'static str,
    example: &'static str,
}

/// The control taxonomy. `?` maps to Status (a quick "what's up"); `help` is the
/// full guide. Every synonym is unique across ops, so match order is immaterial.
const WF_OPS: &[WfOp] = &[
    WfOp {
        canonical: "status",
        variant: WfControl::Status,
        synonyms: &[
            "status",
            "status?",
            "progress",
            "update",
            "how's it going",
            "hows it going",
            "where are we",
            "what's the status",
            "whats the status",
            "?",
        ],
        description: "current step + progress",
        example: "`status` or `progress`",
    },
    WfOp {
        canonical: "re-review",
        variant: WfControl::ReReview,
        synonyms: &["re-review", "rereview", "review again", "re review"],
        description:
            "review the latest revision and verify previous findings (in the original thread)",
        example: "`re-review` or `review again`",
    },
    WfOp {
        canonical: "skip",
        variant: WfControl::Skip,
        synonyms: &[
            "skip",
            "skip step",
            "skip stage",
            "skip this",
            "skip this step",
            "skip it",
            "next",
            "move on",
        ],
        description: "skip the current step and continue",
        example: "`skip` or `next`",
    },
    WfOp {
        canonical: "abort",
        variant: WfControl::Abort,
        synonyms: &[
            "abort",
            "cancel",
            "stop",
            "halt",
            "kill",
            "terminate",
            "cancel run",
            "stop run",
            "kill it",
            "abort run",
        ],
        description: "cancel the run and stop its agents",
        example: "`abort` or `cancel`",
    },
    WfOp {
        canonical: "help",
        variant: WfControl::Help,
        synonyms: &[
            "help",
            "commands",
            "usage",
            "options",
            "what can you do",
            "how do i",
            "?help",
            "h",
        ],
        description: "this guide",
        example: "`help`",
    },
];

/// The reusable `Action: Workflow` trigger template — the ONE source of truth for
/// the "start a workflow" section of the help guide (and the shape the parser in
/// `parse_workflow_command` reads).
const WF_TRIGGER_TEMPLATE: &str = "@<your-bot>\n\
Action: Workflow\n\
Name: <workflow name>\n\
Msg: <what you want done — instructions for the agents>\n\
Jira ticket: <optional, e.g. PROJ-123 — fetched IN FULL: description, fields and all comments>\n\
Working Directory: /abs/path/to/repo, /abs/path/to/other-repo\n\
PR: <optional — 15, or repo-a#15, repo-b#340 when several repos>\n\
Branch: <optional BASE branch the PR merges into, e.g. develop — NOT the feature branch>\n\
Relevant Info: /abs/path/to/extra-repo, /abs/path/to/docs\n\
Goals:\n\
  - <goal 1>\n\
  - <goal 2>";

/// Per-field guidance rendered under the template in the help guide — the
/// explanations users actually need to fill it in right (semantics that have
/// bitten in practice: `Branch:` is the review BASE, not the feature branch).
const WF_TRIGGER_FIELD_NOTES: &str = "\
• *Name* — a workflow from the list below (case, spacing and dash style don't matter).\n\
• *Working Directory* — absolute path(s) (no `~`); comma-separate SEVERAL repos to \
review them as one run (cross-repo interactions included).\n\
• *PR* — which pull request to work on. `PR: 15` for one repo, or `repo-a#15, repo-b#340` \
to name one per repo. The ONLY unambiguous handle when a repo has several open PRs — \
and it supplies both branches (source + destination) on its own, so `Branch:` can be \
left out entirely. Omit it and the PR is matched by the Jira key; if that matches \
two open PRs the run stops on that repo rather than guessing.\n\
• *Branch* — OPTIONAL, and it means the branch the PR merges INTO (e.g. `develop`) — the \
run cuts an isolated worktree from it and reviews the diff against it. The feature \
branch does NOT go here: it is discovered from the PR. A value naming your ticket \
(e.g. `feature/PROJ-123`) is taken as the PR's source branch instead, and you get a \
note in the thread saying so.\n\
• *Jira ticket* — fetched in full (description, fields, every comment) into the run \
context for all agents; also how the PR is found when `PR:` is omitted.\n\
• *Msg / Goals* — free-text instructions and goal list; agents read them verbatim.";

/// Parse a short chat message into a control command. Whitespace is
/// normalized, and only SHORT (≤ 48 char) command-like messages match — a
/// synonym as the whole message, with optional arguments for non-destructive
/// commands and an explicit `skip <step name>`. Zero heap allocations.
pub fn parse_wf_control(text: &str) -> Option<WfControl> {
    // 48 Unicode chars × max 4 UTF-8 bytes = 192 bytes; 256 leaves headroom.
    let mut buf = [0u8; 256];
    let mut len = 0usize;
    let mut chars = 0usize;
    let mut first_word = true;
    for word in text.split_whitespace() {
        if !first_word {
            chars += 1;
            if chars > 48 || len >= buf.len() {
                return None;
            }
            buf[len] = b' ';
            len += 1;
        }
        first_word = false;
        for ch in word.chars() {
            for lc in ch.to_lowercase() {
                chars += 1;
                let mut tmp = [0u8; 4];
                let enc = lc.encode_utf8(&mut tmp).as_bytes();
                if chars > 48 || len + enc.len() > buf.len() {
                    return None;
                }
                buf[len..len + enc.len()].copy_from_slice(enc);
                len += enc.len();
            }
        }
    }
    if len == 0 {
        return None;
    }
    let norm = std::str::from_utf8(&buf[..len]).ok()?;
    for op in WF_OPS {
        for syn in op.synonyms {
            let accepts_suffix = match op.variant {
                WfControl::Abort => false,
                WfControl::Skip => *syn == "skip",
                _ => true,
            };
            if norm == *syn
                || (accepts_suffix
                    && norm
                        .strip_prefix(syn)
                        .is_some_and(|rest| rest.starts_with(' ')))
            {
                return Some(op.variant);
            }
        }
    }
    None
}

/// The step a `skip <name>` names: what follows the longest skip synonym
/// (`skip this step` names none). Lowercased.
pub fn skip_target(text: &str) -> Option<String> {
    let norm = crate::step_util::collapse_ws(&text.to_lowercase());
    let op = WF_OPS.iter().find(|o| o.variant == WfControl::Skip)?;
    let syn = op
        .synonyms
        .iter()
        .filter(|s| {
            norm == **s
                || norm
                    .strip_prefix(*s)
                    .is_some_and(|rest| rest.starts_with(' '))
        })
        .max_by_key(|s| s.len())?;
    let rest = norm[syn.len()..].trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Which running step (`(node_id, name)`) a skip targets: the only one when
/// `target` is `None`; else the one whose name starts with `target`, then
/// the one that contains it (case-insensitive). `Err` is the reply asking
/// for a name.
pub fn pick_skip(running: &[(String, String)], target: Option<&str>) -> Result<String, String> {
    let names = running
        .iter()
        .map(|(_, n)| n.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let ask = || format!("Several steps are running: {names} — reply `skip <step name>`.");
    let Some(t) = target else {
        return match running {
            [(id, _)] => Ok(id.clone()),
            _ => Err(ask()),
        };
    };
    let only = |hits: Vec<&String>| match hits.as_slice() {
        [id] => Some((*id).clone()),
        _ => None,
    };
    let lower = |n: &str| n.to_lowercase();
    let by = |f: &dyn Fn(&str) -> bool| {
        running
            .iter()
            .filter(|(_, n)| f(&lower(n)))
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    };
    let prefix = by(&|n| n.starts_with(t));
    if prefix.len() > 1 {
        return Err(ask());
    }
    only(prefix)
        .or_else(|| only(by(&|n| n.contains(t))))
        .ok_or_else(|| {
            if by(&|n| n.contains(t)).is_empty() {
                format!("No running step is called “{t}”. Running now: {names} — reply `skip <step name>`.")
            } else {
                ask()
            }
        })
}

/// The static control guide (no agent): a copy-pasteable trigger template plus
/// every control op with its description + example, all derived from the
/// taxonomy above so it can never drift from what the parser accepts.
pub fn wf_controls_help() -> String {
    let mut s = String::new();
    s.push_str("🛠 *Otto workflow commands*\n\n");
    s.push_str("*1. Start a workflow* — post this (edit the fields):\n```\n");
    s.push_str(WF_TRIGGER_TEMPLATE);
    s.push_str("\n```\n");
    s.push_str(WF_TRIGGER_FIELD_NOTES);
    s.push_str("\n\n*2. Control a running workflow* — reply in the run's thread:\n");
    use std::fmt::Write as _;
    for op in WF_OPS {
        let _ = write!(
            s,
            "• *{}* — {} · e.g. {}",
            op.canonical, op.description, op.example
        );
        let mut first = true;
        for syn in op
            .synonyms
            .iter()
            .copied()
            .filter(|x| *x != op.canonical)
            .take(4)
        {
            if first {
                s.push_str(" (also: ");
                first = false;
            } else {
                s.push_str(", ");
            }
            s.push_str(syn);
        }
        if !first {
            s.push(')');
        }
        s.push('\n');
    }
    let trimmed_len = s.trim_end().len();
    s.truncate(trimmed_len);
    s
}

/// Last 6 chars of a run id — a compact, human-referenceable tag that
/// distinguishes concurrent runs of the same workflow in chat.
fn short_id(id: &str) -> String {
    let start = id.char_indices().rev().nth(5).map_or(0, |(i, _)| i);
    id[start..].to_string()
}

/// A parsed `Action: Workflow` command.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowCommand {
    pub name: String,
    pub msg: String,
    pub jira_ticket: Option<String>,
    pub working_directory: Option<String>,
    /// Explicit base branch (`Branch:` / `Base:`). When set it becomes the run
    /// input's `base`, which the engine PINS as the worktree/PR/review base —
    /// an explicit user instruction, never overridden by the repo's detected
    /// default branch.
    pub branch: Option<String>,
    /// The PR(s) to work on (`PR:` / `Pull Request:`), verbatim. One repo:
    /// `15`. Several: `repo-a#15, repo-b#340` — the comma shape
    /// `Working Directory:` already uses. An explicit PR number is the only
    /// UNAMBIGUOUS handle when a repo has more than one open PR, and it yields
    /// both branches (source AND destination) from the provider API, so it also
    /// makes `Branch:` unnecessary.
    pub pr: Option<String>,
    /// The PR's SOURCE (feature) branch, when the user named it. Never the diff
    /// base. Filled either from an explicit `PR branch:`/`Source:` field, or by
    /// rescuing a `Branch:` value that is plainly the feature branch — see
    /// [`split_branch_fields`].
    pub pr_branch: Option<String>,
    /// Set when `Branch:` was reinterpreted as `pr_branch`. The caller echoes it
    /// into the chat ack: a silent reinterpretation of an explicit user field is
    /// worse than the mistake it fixes.
    pub branch_note: Option<String>,
    pub relevant_info: Vec<String>,
    pub goals: Vec<String>,
    pub raw: String,
}

/// Resolve `Jira ticket:` to an issue KEY.
///
/// Slack rewrites a pasted link as `<url|title>`, which the listener decodes
/// to `title (url)` — the page TITLE first. Taking the title as the key made
/// the fetch 404 and the run continue with no ticket at all, silently; taking
/// the first key-shaped word of it picks `COVID-19` out of "Fix COVID-19
/// banner". So the key in a `/browse/KEY` URL in the value wins, then a bare
/// `KEY` token in the value, then a `/browse/KEY` anywhere in the message.
/// Only when nothing looks like a key is the value passed through unchanged.
fn resolve_jira_key(value: Option<String>, raw: &str) -> Option<String> {
    let value = value?;
    let browsed = |s: &str| s.split("/browse/").nth(1).and_then(find_jira_key);
    let key = browsed(value.as_str())
        .or_else(|| find_jira_key(&value))
        .or_else(|| browsed(raw));
    Some(key.unwrap_or(value))
}

/// First `ABC-123`-shaped token in `s`: uppercase letters, `-`, then digits.
fn find_jira_key(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_uppercase() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_uppercase() {
            i += 1;
        }
        if i < b.len() && b[i] == b'-' {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            // Reject `ABC-12X`: a key ends at the digits.
            let ends_cleanly = j > i + 1 && b.get(j).is_none_or(|c| !c.is_ascii_alphanumeric());
            if ends_cleanly {
                return Some(s[start..j].to_string());
            }
        }
    }
    None
}

/// Decide what a declared `Branch:` value actually is, given the run's Jira key.
///
/// `Branch:` is documented as the BASE — the branch the PR merges INTO. Users
/// reliably put the FEATURE branch there instead, and that used to be silently
/// fatal: the run cut its worktree from the feature branch and reviewed it
/// against itself, so `git diff` was empty, zero reviewer agents ran, and the
/// review reported a perfect score on a PR nobody read.
///
/// A branch carrying the run's Jira key is the feature branch — no base branch
/// is ever named after a ticket. Route it to `pr_branch` (where it usefully
/// disambiguates WHICH open PR to review) and leave the base unset so it is
/// detected from the PR / the repo default. Anything else is taken at face value.
///
/// Returns `(base, pr_branch, note)`.
fn split_branch_fields(
    branch: Option<String>,
    jira_ticket: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let Some(b) = branch else {
        return (None, None, None);
    };
    let key = jira_ticket.map(str::trim).filter(|k| !k.is_empty());
    let looks_like_feature_branch = key.is_some_and(|k| contains_ci(&b, k));
    if !looks_like_feature_branch {
        return (Some(b), None, None);
    }
    let note = format!(
        "`Branch: {b}` names the ticket, so it is the PR's SOURCE branch, not the base it merges \
         into — using it to pick the PR and detecting the base from the PR itself. \
         Put the destination (e.g. `develop`) in `Branch:`, or name the PR with `PR: <number>`."
    );
    (None, Some(b), Some(note))
}

/// Whether plain message text @-mentions someone (`@dana`, `@here`) — what a
/// `mention_only` binding asks for. Slack mentions reach this decoded
/// (`<@U1|dana>` → `@dana`); the old `contains("<@")` test therefore never
/// matched after the listener started decoding. An e-mail address
/// (`a@b.co`) is not a mention.
pub(crate) fn mentions_someone(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        word.strip_prefix('@')
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_alphanumeric)
    })
}

/// Slack may leave a blank paragraph before a numbered list. Require a
/// separator and whitespace so version numbers and decimals stay intact.
fn goal_item(line: &str) -> Option<&str> {
    if let Some(item) = line.strip_prefix(['-', '*', '•', '◦']) {
        return Some(item.trim());
    }
    let tail = line.trim_start_matches(|c: char| c.is_ascii_digit());
    if tail.len() == line.len() {
        return None;
    }
    let item = tail.strip_prefix(['.', ')'])?;
    item.starts_with(char::is_whitespace).then(|| item.trim())
}

// Slack can join the message label directly to the last list item.
fn split_goal_message(value: &str) -> (&str, Option<&str>) {
    let lower = value.to_ascii_lowercase();
    for (i, _) in lower.match_indices(':') {
        let prefix = lower[..i].trim_end();
        for key in ["msg", "message"] {
            if let Some(before) = prefix.strip_suffix(key) {
                if before.ends_with(['.', '!', '?', ' ', ';', ')']) {
                    return (
                        value[..before.len()].trim_end(),
                        Some(value[i + 1..].trim()),
                    );
                }
            }
        }
    }
    (value, None)
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` is
/// already ASCII-lowercased bytes).
fn contains_ascii_ci_lower(haystack: &str, needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if needle_lower.len() > hb.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let end = hb.len() - needle_lower.len();
    let mut i = 0usize;
    while i <= end {
        let b = hb[i];
        if (b == first || b == first_upper)
            && hb[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Zero-allocation case-insensitive substring check for ASCII needles, with
/// Unicode `.to_lowercase()` fallback for non-ASCII inputs.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let nb = needle.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first_lo = nb[0].to_ascii_lowercase();
        let first_hi = first_lo.to_ascii_uppercase();
        let end = hb.len() - nb.len();
        let mut i = 0usize;
        while i <= end {
            let b = hb[i];
            if (b == first_lo || b == first_hi) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            i += 1;
        }
        return false;
    }
    if haystack.is_ascii() && !needle.is_ascii() {
        return false;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Parse a structured workflow command. Returns `None` unless the text declares
/// `Action: Workflow` and carries a non-empty `Name:`. Tolerant of an `@bot`
/// line above the fields (the Slack listener already strips a leading bot
/// mention).
pub fn parse_workflow_command(text: &str) -> Option<WorkflowCommand> {
    if !contains_ascii_ci_lower(text, b"action:") {
        return None;
    }
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut goals: Vec<String> = vec![];
    let mut current_label: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let label = line
            .split_once(':')
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim()));
        let mut inline = false;
        let mut value = line;
        if let Some((key, v)) = label {
            if !key.is_empty()
                && key.len() <= 24
                && key
                    .chars()
                    .all(|c| c.is_alphabetic() || c == ' ' || c == '_')
            {
                current_label = Some(key.clone());
                if key != "goals" {
                    fields.insert(key, v.to_string());
                    continue;
                }
                inline = true;
                value = v;
            }
        }
        match current_label.as_deref() {
            Some("goals") => {
                let (value, message) = split_goal_message(value);
                if let Some(item) = goal_item(value) {
                    if !item.is_empty() {
                        goals.push(item.into());
                    }
                } else if inline {
                    goals.extend(
                        value
                            .split([',', ';'])
                            .map(str::trim)
                            .filter(|g| !g.is_empty())
                            .map(str::to_owned),
                    );
                } else if !value.is_empty() {
                    if let Some(last) = goals.last_mut() {
                        last.push(' ');
                        last.push_str(value);
                    } else {
                        goals.push(value.into());
                    }
                }
                if let Some(msg) = message {
                    fields.insert("msg".into(), msg.into());
                    current_label = Some("msg".into());
                }
            }
            Some(key @ ("msg" | "message")) => {
                let msg = fields.entry(key.to_string()).or_default();
                if !msg.is_empty() {
                    msg.push('\n');
                }
                msg.push_str(line);
            }
            _ => {}
        }
    }

    if !fields
        .get("action")
        .is_some_and(|s| s.eq_ignore_ascii_case("workflow"))
    {
        return None;
    }
    let name = fields.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return None;
    }
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| fields.get(*k).cloned())
            .filter(|s| !s.trim().is_empty())
    };
    let relevant_info = pick(&["relevant info", "relevant_info", "relevant"])
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let jira_ticket = resolve_jira_key(
        pick(&["jira ticket", "jira", "jira_ticket", "ticket"]),
        text,
    );
    // Only the branch name matters here — trailing guidance like
    // "…, create wt from it" is dropped (the run already creates a worktree);
    // we keep just the part before the first comma.
    let declared_branch = pick(&["branch", "base", "base branch", "base_branch"])
        .and_then(|s| s.split(',').next().map(|b| b.trim().to_string()))
        .filter(|s| !s.is_empty());
    let (branch, rescued_pr_branch, branch_note) =
        split_branch_fields(declared_branch, jira_ticket.as_deref());
    // An explicit source-branch field always wins over a rescued `Branch:`.
    let pr_branch =
        pick(&["pr branch", "source", "source branch", "feature branch"]).or(rescued_pr_branch);

    Some(WorkflowCommand {
        name,
        msg: pick(&["msg", "message"]).unwrap_or_default(),
        jira_ticket,
        working_directory: pick(&["working directory", "working dir", "workdir", "cwd"]),
        branch,
        // Kept verbatim (commas and all): the multi-repo form is
        // `repo-a#15, repo-b#340`, and only the step that resolves repos knows
        // which entry each `repo#number` belongs to.
        pr: pick(&["pr", "prs", "pull request", "pull_request", "pr number"]),
        pr_branch,
        branch_note,
        relevant_info,
        goals,
        raw: text.to_string(),
    })
}

/// Run keywords, tried longest-first (so `run workflow X: …` doesn't parse as
/// `workflow` with name `"workflow X"`), case-insensitive. `bool` = explicit
/// (the keyword literally contains "workflow").
const RUN_KEYWORDS: &[(&str, bool)] = &[("run workflow", true), ("workflow", true), ("run", false)];

/// Parse the simplified `run <name>: <prompt>` / `workflow <name>: …` /
/// `run workflow <name>: …` command. Keywords are matched case-insensitively
/// at the start of the text and must be followed by
/// whitespace. `name` is the text up to the first `:` on that same line;
/// `prompt` is the remainder of that line plus all following lines. Returns
/// `None` when no keyword matches or the first line carries no `:`.
///
/// `explicit` is `true` when the matched keyword names "workflow" (`workflow`
/// / `run workflow`) — the caller uses it to decide whether an unknown name
/// gets a friendly "no such workflow" reply (explicit) or silently falls
/// through to normal chat (bare `run`, which is also a common English word).
pub fn parse_run_command(text: &str) -> Option<(String, String, bool)> {
    let trimmed = text.trim_start();
    let lower = trimmed.to_lowercase();

    for &(kw, explicit) in RUN_KEYWORDS {
        if !lower.starts_with(kw) {
            continue;
        }
        // Keyword must be a whole word — next char (if any) is whitespace.
        match trimmed[kw.len()..].chars().next() {
            Some(c) if c.is_whitespace() => {}
            _ => continue,
        }
        let remainder = trimmed[kw.len()..].trim_start();
        let mut lines = remainder.splitn(2, '\n');
        let first_line = lines.next().unwrap_or("");
        let rest_lines = lines.next().unwrap_or("");

        let Some(colon_idx) = first_line.find(':') else {
            // This keyword matched but the line has no `:` — no other keyword
            // in the list can match the same (already-consumed) prefix either.
            return None;
        };
        let name = first_line[..colon_idx].trim().to_string();
        if name.is_empty() {
            return None;
        }
        let after_colon = first_line[colon_idx + 1..].trim_start();
        let mut prompt = after_colon.to_string();
        if !rest_lines.is_empty() {
            if !prompt.is_empty() {
                prompt.push('\n');
            }
            prompt.push_str(rest_lines);
        }
        return Some((name, prompt, explicit));
    }
    None
}

/// Pure match of a `chat`-kind trigger spec against an inbound message.
/// Spec shape: `{"channel": "slack"|"telegram", "chat": "<id>", "thread"?:
/// "<ts>", "mention_only"?: bool}`. `channel`/`chat` must match exactly; an
/// absent `thread` in the spec matches any thread (including none), a
/// present one requires an exact match; `mention_only` (default false)
/// requires `has_mention`.
pub fn binding_matches(
    spec: &Value,
    channel: &str,
    chat: &str,
    thread: Option<&str>,
    has_mention: bool,
) -> bool {
    if spec.get("channel").and_then(Value::as_str) != Some(channel) {
        return false;
    }
    if spec.get("chat").and_then(Value::as_str) != Some(chat) {
        return false;
    }
    // A blank `thread` is "any thread": the Triggers form saves the empty
    // field as `""`, and matching it literally made every binding created
    // there unmatchable (no inbound message carries an empty thread).
    if let Some(spec_thread) = spec_thread(spec) {
        if thread != Some(spec_thread) {
            return false;
        }
    }
    let mention_only = spec
        .get("mention_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if mention_only && !has_mention {
        return false;
    }
    true
}

/// Order the enabled `chat`-kind triggers that match the inbound message,
/// best-first: a thread-pinned spec (`spec.thread` set) is preferred over an
/// unpinned one so a thread-scoped automation doesn't lose to a channel-wide
/// one; ties keep the input (oldest-first) order. Pure — matches purely on
/// (channel, chat, thread, mention), same as [`binding_matches`]. `triggers`
/// comes from `TriggersRepo::list_enabled_by_kind("chat")`, which is GLOBAL
/// across every workspace, so the caller (`try_start`) MUST additionally gate
/// each candidate on the owning workflow's `workspace_id` before trusting it
/// — otherwise a channel bound by one workspace's Slack/Telegram integration
/// could leak that channel's content into another workspace's workflow runs.
/// Net effect: only the LISTING is global — the candidates that can fire are
/// the receiving workspace's own, the same rule as name-addressed commands.
pub(crate) fn binding_candidates<'a>(
    triggers: &'a [WorkflowTrigger],
    channel: &str,
    chat: &str,
    thread: Option<&str>,
    has_mention: bool,
) -> Vec<&'a WorkflowTrigger> {
    let mut matches: Vec<&WorkflowTrigger> = triggers
        .iter()
        .filter(|t| binding_matches(&t.spec, channel, chat, thread, has_mention))
        .collect();
    // Stable sort: thread-pinned specs sort before unpinned ones; relative
    // order within each group is preserved (matches the old best-match loop,
    // which kept the first pinned/unpinned candidate it saw).
    matches.sort_by_key(|t| std::cmp::Reverse(spec_thread(&t.spec).is_some()));
    matches
}

/// A binding spec's pinned thread; `None` when absent or blank.
fn spec_thread(spec: &Value) -> Option<&str> {
    spec.get("thread")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
}

/// Whether an active run of the bound workflow already owns this message's
/// thread. Only a threaded message can match (see the binding path).
fn same_thread_run(thread: Option<&str>, run_thread: Option<&str>, same_workflow: bool) -> bool {
    thread.is_some() && same_workflow && run_thread == thread
}

/// Store an origin's resolved names beside its ids in the run input; a name
/// the event already carried wins.
fn with_origin_names(mut input: Value, names: otto_channels::slack_names::OriginNames) -> Value {
    use otto_core::workflows::{ORIGIN_CHANNEL_NAME, ORIGIN_PERMALINK, ORIGIN_USER_NAME};
    if let Some(map) = input.as_object_mut() {
        for (k, v) in [
            (ORIGIN_USER_NAME, names.user_name),
            (ORIGIN_CHANNEL_NAME, names.channel_name),
            (ORIGIN_PERMALINK, names.permalink),
        ] {
            if let Some(v) = v.filter(|_| map.get(k).and_then(Value::as_str).is_none()) {
                map.insert(k.into(), json!(v));
            }
        }
        // No name known: leave no `null` in the input the steps and the
        // channel summary show (`retain` keeps the key order).
        map.retain(|k, v| !(k == ORIGIN_USER_NAME && v.is_null()));
    }
    input
}

/// otto-server's implementation of the channel workflow trigger.
///
/// Thin generic wrapper around the non-generic [`ChatTrigger`] so the entire
/// trigger implementation compiles once inside `otto-workflows` while existing
/// `WorkflowChatTriggerImpl { ctx }` call sites stay unchanged.
pub struct WorkflowChatTriggerImpl<C: WorkflowCtx> {
    pub ctx: C,
}

#[async_trait]
impl<C: WorkflowCtx> WorkflowChatTrigger for WorkflowChatTriggerImpl<C> {
    async fn try_start(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        user_name: Option<&str>,
        text: &str,
        attachments: &[InboundAttachment],
    ) -> Option<WorkflowChatAck> {
        ChatTrigger { ctx: &self.ctx }
            .try_start(
                workspace_id,
                channel,
                chat,
                thread,
                user,
                user_name,
                text,
                attachments,
            )
            .await
    }

    async fn note_rejected_sender(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        text: &str,
    ) {
        crate::chat_rejected::note(&self.ctx, workspace_id, channel, chat, thread, user, text)
            .await;
    }

    async fn try_control(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        _user: &str,
        text: &str,
        _attachments: &[InboundAttachment],
    ) -> Option<WorkflowChatAck> {
        ChatTrigger { ctx: &self.ctx }
            .try_control(workspace_id, channel, chat, thread, text)
            .await
    }
}

/// Non-generic chat-trigger engine behind `&dyn WorkflowCtx`.
struct ChatTrigger<'a> {
    ctx: &'a dyn WorkflowCtx,
}

impl ChatTrigger<'_> {
    /// Shared run-start body for all three resolution paths: create the run
    /// row, spawn the workflow engine in the background, and build the ack.
    /// `goals` / `notes` go into the ack (see [`ack_reply`]). `channel`/`chat`
    /// are the inbound message's origin, logged for traceability only (they're
    /// already threaded into `input` by every call site). Every refusal is
    /// answered in the thread — an explicit trigger never ends in silence.
    /// `binding` is the chat-binding trigger that matched (path 3): what the
    /// attempt came to is stamped on it ([`trigger_outcome`]). `files` are the
    /// message's attachments, copied into the run's context dir before it can
    /// queue ([`crate::attachments`], DR-201).
    #[allow(clippy::too_many_arguments)]
    async fn start_named(
        &self,
        wf: Workflow,
        input: Value,
        goals: Option<&str>,
        notes: &[String],
        channel: &str,
        chat: &str,
        binding: Option<&str>,
        files: &[InboundAttachment],
    ) -> Option<WorkflowChatAck> {
        let repo = WorkflowsRepo::new(self.ctx.pool().clone());
        let (ack, outcome) = self
            .admit_and_spawn(&repo, wf, input, goals, notes, channel, chat, files)
            .await;
        if let Some(trigger_id) = binding {
            trigger_outcome::stamp(self.ctx.pool(), trigger_id, &outcome).await;
        }
        Some(ack)
    }

    /// [`Self::start_named`]'s body: the reply, and the outcome to stamp.
    #[allow(clippy::too_many_arguments)]
    async fn admit_and_spawn(
        &self,
        repo: &WorkflowsRepo,
        wf: Workflow,
        input: Value,
        goals: Option<&str>,
        notes: &[String],
        channel: &str,
        chat: &str,
        files: &[InboundAttachment],
    ) -> (WorkflowChatAck, TriggerOutcome) {
        let rejected =
            |reason: String, reply: String| (refusal(reply), TriggerOutcome::Rejected(reason));
        let ws = match self.ctx.workspaces().get(&wf.workspace_id).await {
            Ok(ws) => ws,
            Err(e) => {
                tracing::warn!(
                    "workflow chat: can't start '{}' from {channel}/{chat}: workspace {} lookup failed: {e}",
                    wf.name,
                    wf.workspace_id
                );
                return rejected(
                    format!("workspace could not be loaded: {e}"),
                    format!(
                        "⚠️ Can't start **{}**: its workspace could not be loaded. See the workflow in Otto.",
                        wf.name
                    ),
                );
            }
        };
        // S3-302: a chat `Working Directory:` (or repos) outside every
        // registered repo never starts a run — say why in the thread.
        if let Err(reason) = self.ctx.check_run_location(&ws, &input).await {
            tracing::warn!(
                "workflow chat: refused to start '{}' (workspace '{}') from {channel}/{chat}: {reason}",
                wf.name,
                ws.name
            );
            let reply = format!(
                "⚠️ Can't start **{}** (workspace *{}*): {reason}.",
                wf.name, ws.name
            );
            return rejected(reason, reply);
        }
        tracing::info!(
            "workflow chat: starting workflow '{}' (id {}, ws {}) from {channel}/{chat}",
            wf.name,
            wf.id,
            wf.workspace_id
        );
        let names = self.ctx.origin_names(&input).await;
        let input = with_origin_names(input, names);
        // Read BEFORE the insert, so the new run doesn't count itself.
        let lane = crate::run_queue::lane_of(&wf.graph);
        let cap = if lane.is_some() {
            crate::run_queue::max_long_runs()
        } else {
            max_parallel_runs()
        };
        let outlook = slot_outlook_now(repo, cap, None, lane).await;
        let run = match repo
            .create_run_for_version(&wf, &input, None, &Default::default())
            .await
        {
            Ok(run) => run,
            Err(e) => {
                tracing::warn!(
                    "workflow chat: can't start '{}' (workspace '{}') from {channel}/{chat}: create run failed: {e}",
                    wf.name,
                    ws.name
                );
                return rejected(
                    format!("the run could not be created: {e}"),
                    format!(
                        "⚠️ Can't start **{}** (workspace *{}*): the run could not be created. See Otto's workflow log for details.",
                        wf.name, ws.name
                    ),
                );
            }
        };
        if !files.is_empty() {
            let context = crate::attachments::context_dir(self.ctx.data_dir(), &run.id);
            let files = files.to_vec();
            let copied = tokio::task::spawn_blocking(move || {
                crate::attachments::copy_into(&context, &files, AttachmentSource::Start)
            })
            .await;
            match copied {
                Ok(Ok(refs)) => tracing::info!(
                    "workflow chat: run {} received {} file(s) from the message",
                    run.id,
                    refs.iter().filter(|r| r.path.is_some()).count()
                ),
                Ok(Err(e)) => tracing::warn!(
                    "workflow chat: run {}: copying its files failed: {e}",
                    run.id
                ),
                Err(e) => tracing::warn!(
                    "workflow chat: run {}: copying its files failed: {e}",
                    run.id
                ),
            }
        }
        self.ctx.spawn_run(
            ws,
            wf.clone(),
            run.id.clone(),
            input.clone(),
            otto_core::workflows::RunScope::default(),
        );
        (
            WorkflowChatAck {
                reply: ack_reply(&wf.name, &run.id, outlook, cap, goals, notes),
            },
            trigger_outcome::admitted(outlook),
        )
    }

    /// Resolve a typed workflow name in the receiving workspace: the exact
    /// (case-insensitive) match first, then a normalised match over the
    /// workspace's names ([`resolve_name`]) — "PR Reviewer - Angular" finds
    /// "PR Reviewer — Angular".
    async fn resolve_workflow(
        &self,
        repo: &WorkflowsRepo,
        typed: &str,
        workspace_id: &str,
    ) -> Resolved {
        let ws_id = workspace_id.to_string();
        let failed = |e: otto_core::Error| {
            tracing::warn!(
                "workflow chat: lookup for '{typed}' in workspace {workspace_id} failed: {e}"
            );
            Resolved::Failed(format!(
                "⚠️ Couldn't look up workflow \"{}\" in this workspace. See Otto for details.",
                typed.trim()
            ))
        };
        match repo.find_by_name(typed, &ws_id).await {
            Ok(Some(wf)) => return Resolved::Found(Box::new(wf)),
            Ok(None) => {}
            Err(e) => return failed(e),
        }
        let names = match repo.list_names(&ws_id).await {
            Ok(names) => names,
            Err(e) => return failed(e),
        };
        match resolve_name(typed, &names) {
            NameMatch::One(id, _) => match repo.get(&id).await {
                Ok(wf) => Resolved::Found(Box::new(wf)),
                Err(e) => failed(e),
            },
            NameMatch::Ambiguous(hits) => Resolved::Missing(ambiguous_reply(typed, &hits)),
            NameMatch::None => {
                let all: Vec<String> = names.into_iter().map(|(_, n)| n).collect();
                Resolved::Missing(no_such_workflow_reply(typed, &all))
            }
        }
    }

    /// Find the active (pending|running) run whose input thread matches this
    /// inbound message, matching the run input's channel/chat/thread (+ origin
    /// workspace). The match runs in SQL and loads only the winning row.
    async fn find_active_run_for_thread(
        &self,
        repo: &WorkflowsRepo,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
    ) -> Option<WorkflowRun> {
        let id = repo
            .find_active_run_for_chat(workspace_id, channel, chat, thread)
            .await
            .ok()??;
        repo.get_run(&id).await.ok()
    }

    #[allow(clippy::too_many_arguments)]
    async fn try_start(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        user: &str,
        user_name: Option<&str>,
        text: &str,
        attachments: &[InboundAttachment],
    ) -> Option<WorkflowChatAck> {
        let repo = WorkflowsRepo::new(self.ctx.pool().clone());
        // The sender's name when the event carries it (Telegram, Slack's
        // `user_profile`): the run's origin, no lookup needed.
        let user_name = user_name.map(str::trim).filter(|n| !n.is_empty());

        // (1) Legacy structured `Action: Workflow` command.
        if let Some(cmd) = parse_workflow_command(text) {
            // Resolved in the receiving integration's workspace ONLY — same
            // gate as path (3): a channel never starts another workspace's
            // workflow (S3-03).
            // An explicit `Action: Workflow` is never handed on to a chat
            // session: a name that resolves to nothing gets a reply naming
            // the closest workflows (it used to fall through silently).
            let wf = match self.resolve_workflow(&repo, &cmd.name, workspace_id).await {
                Resolved::Found(w) => *w,
                Resolved::Missing(reply) => {
                    tracing::warn!(
                        "workflow chat: Action:Workflow names no workflow '{}' in workspace {workspace_id}",
                        cmd.name
                    );
                    return Some(refusal(reply));
                }
                Resolved::Failed(reply) => return Some(refusal(reply)),
            };
            let mut notes: Vec<String> =
                matched_name_note(&cmd.name, &wf.name).into_iter().collect();

            // The result is reported back via the workspace whose integration
            // received the message (`origin_workspace_id`) — the workflow's
            // own, since chat only resolves workflows of that workspace.
            let input = json!({
                "trigger": "chat",
                "origin_workspace_id": workspace_id,
                "channel": channel,
                "chat": chat,
                "thread": thread,
                "user": user,
                "origin_user_name": user_name,
                // The workflow's real name, not what was typed (they differ
                // after a normalised match) — `status` replies read it.
                "name": wf.name,
                "msg": cmd.msg,
                // Belt-and-braces with the engine's normalize_prompt: also
                // set `prompt` explicitly from the parsed `Msg:` field.
                "prompt": cmd.msg,
                "jira_ticket": cmd.jira_ticket,
                "working_directory": cmd.working_directory,
                // Explicit base branch → the engine pins it as the worktree/PR/
                // review base (R14). Absent ⇒ each git step resolves the repo's
                // detected default branch. Honor the user's stated branch; never
                // silently override it.
                "base": cmd.branch,
                // Which PR(s) to work on, and the PR's source branch when named.
                // Both are HANDLES for the step that resolves the PR — never a
                // diff base. `pr` is the only unambiguous one when a repo has
                // several open PRs.
                "pr": cmd.pr,
                "pr_branch": cmd.pr_branch,
                "relevant_info": cmd.relevant_info,
                "goals": cmd.goals,
                "raw": cmd.raw,
            });
            // Keep full goals in the run, without echoing a long review
            // checklist back into the originating channel.
            let goals_txt = if cmd.goals.is_empty() {
                "none".to_string()
            } else if cmd.goals.iter().map(String::len).sum::<usize>() > 500 {
                format!("{} items in the run brief", cmd.goals.len())
            } else {
                cmd.goals.join("; ")
            };
            // Never reinterpret an explicit field in silence.
            if let Some(note) = &cmd.branch_note {
                notes.push(format!("⚠️ {note}"));
            }
            return self
                .start_named(
                    wf,
                    input,
                    Some(&goals_txt),
                    &notes,
                    channel,
                    chat,
                    None,
                    attachments,
                )
                .await;
        }

        // (2) Simplified `run <name>: <prompt>` / `workflow <name>: …` command.
        if let Some((name, prompt, explicit)) = parse_run_command(text) {
            match self.resolve_workflow(&repo, &name, workspace_id).await {
                Resolved::Found(wf) => {
                    let notes: Vec<String> =
                        matched_name_note(&name, &wf.name).into_iter().collect();
                    let input = json!({
                        "trigger": "chat",
                        "origin_workspace_id": workspace_id,
                        "channel": channel,
                        "chat": chat,
                        "thread": thread,
                        "user": user,
                        "origin_user_name": user_name,
                        "prompt": prompt,
                        "msg": prompt,
                        "raw": text,
                    });
                    return self
                        .start_named(*wf, input, None, &notes, channel, chat, None, attachments)
                        .await;
                }
                Resolved::Missing(reply) | Resolved::Failed(reply) if explicit => {
                    // Explicit `workflow`/`run workflow` keyword names an
                    // unknown workflow (or the lookup failed) — reply, and
                    // don't hand the message to a chat session either.
                    tracing::warn!(
                        "workflow chat: `workflow {name}:` not started in workspace {workspace_id}"
                    );
                    return Some(refusal(reply));
                }
                Resolved::Missing(_) => {
                    // Bare `run <name>: …` with an unknown name — "run" reads
                    // too much like ordinary English to hijack; fall through
                    // to bindings, then to a normal chat session.
                }
                Resolved::Failed(_) => return None,
            }
        }

        // (3) Channel bindings: a `chat`-kind trigger pins a workflow to this
        // channel/chat(/thread) so any (non-own-ack) message there starts it.
        if is_own_ack(text) {
            return None;
        }
        let stripped = text.trim();
        if stripped.is_empty() {
            return None;
        }
        let has_mention = mentions_someone(text);
        let triggers_repo = TriggersRepo::new(self.ctx.pool().clone());
        let triggers = match triggers_repo.list_enabled_by_kind("chat").await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("workflow chat: list chat bindings failed: {e}");
                return None;
            }
        };
        // `triggers` spans EVERY workspace (list_enabled_by_kind is global), so
        // walk the match candidates in preference order and only accept the
        // first one whose workflow actually belongs to the inbound workspace —
        // otherwise a channel bound by workspace B's Slack/Telegram integration
        // could leak into workspace A's workflow library and vice versa.
        let candidates = binding_candidates(&triggers, channel, chat, thread, has_mention);
        let mut wf = None;
        let mut load_error = None;
        let mut binding_id = String::new();
        let mut binding_style = None;
        for trigger in candidates {
            let candidate = match repo.get(&trigger.workflow_id).await {
                Ok(w) => w,
                Err(e) => {
                    tracing::warn!(
                        "workflow chat: binding trigger {} workflow lookup failed: {e}",
                        trigger.id
                    );
                    if load_error.is_none() {
                        trigger_outcome::stamp_rejected(
                            self.ctx.pool(),
                            &trigger.id,
                            &format!("its workflow could not be loaded: {e}"),
                        )
                        .await;
                        load_error = Some(e.to_string());
                    }
                    continue;
                }
            };
            // No reply for this one: when several workspaces' integrations
            // share a channel, each receives the message, and the owning
            // workspace starts the run — a reply here would be noise.
            if candidate.workspace_id != workspace_id {
                tracing::warn!(
                    "workflow chat: binding trigger {} targets workflow '{}' in workspace {} \
                     — inbound message is from workspace {workspace_id}, skipping",
                    trigger.id,
                    candidate.name,
                    candidate.workspace_id
                );
                continue;
            }
            binding_id = trigger.id.clone();
            binding_style = trigger.spec.get(ChatUpdates::KEY).cloned();
            wf = Some(candidate);
            break;
        }
        let Some(wf) = wf else {
            // A binding matched this channel but its workflow can't be read:
            // say so rather than quietly turning the message into a chat.
            return load_error.map(|e| {
                refusal(format!(
                    "⚠️ This channel is bound to a workflow that could not be loaded ({e}), so no \
                     run started. Check the workflow's Triggers in Otto."
                ))
            });
        };
        // A binding matches EVERY message in its channel — including a reply
        // ("also check X") in the thread of the run it already started, which
        // launched a parallel copy (own worktree + agents) that a later
        // `abort` then picked over the original. One run per thread — only
        // for a THREADED message: a chat without threads (a Telegram group,
        // a webhook) carries none, and each message there is its own request.
        if let Some(active) = self
            .find_active_run_for_thread(&repo, workspace_id, channel, chat, thread)
            .await
            .filter(|r| {
                same_thread_run(
                    thread,
                    r.input.get("thread").and_then(Value::as_str),
                    r.workflow_id == wf.id,
                )
            })
        {
            return Some(WorkflowChatAck {
                reply: format!(
                    "**{}** is already running in this thread (run `{}`). Reply `status` · \
                     `skip` · `abort` · `help` to control it.",
                    wf.name, active.id
                ),
            });
        }
        let mut input = json!({
            "trigger": "chat",
            "origin_workspace_id": workspace_id,
            "channel": channel,
            "chat": chat,
            "thread": thread,
            "user": user,
            "origin_user_name": user_name,
            "prompt": stripped,
            "msg": stripped,
            "raw": text,
        });
        // The binding's thread style wins over the Start node's (engine.md §9.5).
        if let Some(style) = binding_style.filter(Value::is_string) {
            input[ChatUpdates::KEY] = style;
        }
        self.start_named(
            wf,
            input,
            None,
            &[],
            channel,
            chat,
            Some(binding_id.as_str()),
            attachments,
        )
        .await
    }

    async fn try_control(
        &self,
        workspace_id: &str,
        channel: &str,
        chat: &str,
        thread: Option<&str>,
        text: &str,
    ) -> Option<WorkflowChatAck> {
        let control = parse_wf_control(text)?;

        // Help is the discoverability entry point — reply with the full guide
        // unconditionally (no active run / workflow binding required), plus the
        // workspace's actual workflows so users see what `Name:` can be.
        if control == WfControl::Help {
            let repo = WorkflowsRepo::new(self.ctx.pool().clone());
            let mut reply = wf_controls_help();
            if let Ok(wfs) = repo.list(&workspace_id.to_string()).await {
                if !wfs.is_empty() {
                    reply.push_str("\n\n*3. Available workflows* (use as `Name:`):\n");
                    for w in wfs {
                        if reply.len() >= 3600 {
                            reply.push_str("… More workflows are listed in Otto.");
                            break;
                        }
                        // First line of the description as a one-line hint.
                        use std::fmt::Write as _;
                        let hint = w.description.lines().next().unwrap_or("").trim();
                        if hint.is_empty() {
                            let _ = writeln!(reply, "• *{}*", w.name);
                        } else {
                            let _ = writeln!(reply, "• *{}* — {hint}", w.name);
                        }
                    }
                }
            }
            return Some(WorkflowChatAck {
                reply: otto_core::text::clip_bytes(reply.trim_end(), 3800).to_string(),
            });
        }

        if control == WfControl::ReReview {
            let Some(thread) = thread.filter(|t| !t.is_empty()) else {
                return Some(WorkflowChatAck {
                    reply: "Reply `re-review` in the original review thread.".into(),
                });
            };
            let repo = WorkflowsRepo::new(self.ctx.pool().clone());
            let id = repo
                .latest_run_for_chat_thread(workspace_id, channel, chat, thread)
                .await
                .ok()??;
            let previous = repo.get_run(&id).await.ok()?;
            let reply = match crate::rereview::start(self.ctx, &previous, None, true).await {
                Ok(run) => format!("{ACK_PREFIX} re-review (run `{}`, previous `{}`). Refreshing the PR revision, checking every previous finding, then reviewing and scoring again. This repeats the workflow's configured notifications and PR-comment steps.", run.id, previous.id),
                Err(error) => format!("Can't re-review: {}", error.public_message()),
            };
            return Some(WorkflowChatAck { reply });
        }

        // status / skip / abort target the run active on THIS thread.
        let repo = WorkflowsRepo::new(self.ctx.pool().clone());
        let Some(run) = self
            .find_active_run_for_thread(&repo, workspace_id, channel, chat, thread)
            .await
        else {
            // Consume recognized controls so a chat binding can't use them
            // as the prompt for a new workflow.
            return Some(refusal(
                "No active workflow run in this conversation.".into(),
            ));
        };
        let short = short_id(&run.id);
        match control {
            WfControl::Status => {
                // The same text as the run's live status message (engine.md §9.4).
                let wf = repo.definition_for_run(&run).await.ok();
                let name = wf.as_ref().map_or("workflow", |w| w.name.as_str());
                let graph = wf.as_ref().map(|w| w.graph.clone()).unwrap_or_default();
                let view = ChatView {
                    workflow: name,
                    now: chrono::Utc::now(),
                    tz: *chrono::Local::now().offset(),
                };
                // A stale or missing one (queued, paused) is recomputed, as the API does.
                let overview = match run.overview.clone() {
                    Some(ov) => ov,
                    None => {
                        let mut with_cps = run.clone();
                        if crate::goal_progress::has_goal_checks(&graph) {
                            with_cps.checkpoints =
                                repo.goal_checkpoints(&run.id).await.unwrap_or_default();
                        }
                        crate::overview::run_overview(&with_cps, &graph, None, None, view.now)
                    }
                };
                Some(WorkflowChatAck {
                    reply: crate::chat_status::render_status(&view, &overview, &run.nodes, &graph),
                })
            }
            WfControl::Skip => {
                // Target a step running NOW, by id: a run-wide marker set
                // between steps (or while queued) used to skip the NEXT step
                // the instant it started, and one left on a finished run fired
                // on a later retry. With several running, `skip <name>` picks
                // one (engine.md §3.6). An approval gate is never skippable —
                // that would pass it unapproved.
                let graph = repo
                    .definition_for_run(&run)
                    .await
                    .map(|w| w.graph)
                    .unwrap_or_default();
                let running: Vec<(String, String)> = run
                    .nodes
                    .iter()
                    .filter(|n| n.status == NodeStatus::Running)
                    .map(|n| {
                        let name = graph
                            .nodes
                            .iter()
                            .find(|g| g.id == n.node_id)
                            .map_or(n.node_id.as_str(), crate::chat_status::step_name);
                        (n.node_id.clone(), name.to_string())
                    })
                    .collect();
                if running.is_empty() {
                    return Some(WorkflowChatAck {
                        reply: format!(
                            "No step of run `{short}` is running right now — nothing to skip."
                        ),
                    });
                }
                let current = match pick_skip(&running, skip_target(text).as_deref()) {
                    Ok(id) => id,
                    Err(reply) => return Some(WorkflowChatAck { reply }),
                };
                let is_gate = graph
                    .nodes
                    .iter()
                    .any(|n| n.id == current && n.kind == "human_approval");
                if is_gate {
                    return Some(WorkflowChatAck {
                        reply: format!(
                            "⏸️ Run `{short}` is waiting for an approval — approve or reject it in Otto; an approval step can't be skipped."
                        ),
                    });
                }
                self.ctx.request_skip_current(&run.id, &current);
                let reply = if running.len() == 1 {
                    format!("⏭️ Skipping the current step of run `{short}`.")
                } else {
                    let name = running
                        .iter()
                        .find(|(id, _)| *id == current)
                        .map_or("", |(_, n)| n);
                    format!("⏭️ Skipping *{name}* of run `{short}`; the other steps keep running.")
                };
                Some(WorkflowChatAck { reply })
            }
            WfControl::Abort => {
                // Same as the Cancel button (routes::workflows::cancel_run): flip
                // the run to Canceled (status only, conditional) + emit. The
                // engine's cancel poll then stops the in-flight node and kills the
                // run's sessions.
                let outcome = repo.request_cancel(&run.id).await;
                match &outcome {
                    Ok(None) => {}
                    Ok(Some(rev)) => {
                        let rev = *rev;
                        let _ = self.ctx.events().send(Event::WorkflowRunUpdated {
                            workspace_id: run.workspace_id.clone(),
                            run_id: run.id.clone(),
                            status: "canceled".into(),
                            node_id: None,
                            rev,
                            node: None,
                            nodes_done: 0,
                            nodes_total: 0,
                            waiting_approval: false,
                            overview: None,
                        });
                    }
                    Err(e) => tracing::warn!("workflow chat abort: cancel failed: {e}"),
                }
                Some(WorkflowChatAck {
                    reply: abort_reply(&short, &outcome),
                })
            }
            WfControl::Help | WfControl::ReReview => unreachable!("handled above"),
        }
    }
}

/// The chat reply to an `abort`, per cancel outcome (error-handling-6-04):
/// the run was flipped to Canceled (`Ok(Some)`), it had already settled
/// (`Ok(None)` — nothing was aborted), or the write failed (`Err` — the run
/// is still going, so the user must not be told it's stopping).
fn abort_reply<E: std::fmt::Display>(
    short: &str,
    outcome: &std::result::Result<Option<i64>, E>,
) -> String {
    match outcome {
        Ok(Some(_)) => format!("🛑 Aborting run `{short}` — stopping its agents."),
        Ok(None) => format!("Run `{short}` already finished — nothing to abort."),
        Err(e) => format!("⚠️ Couldn’t abort run `{short}`: {e}. Use Cancel in Otto."),
    }
}

#[cfg(test)]
#[path = "chat_files_tests.rs"]
pub(crate) mod files_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_names_a_step_only_after_the_skip_word() {
        for (text, want) in [
            ("skip", None),
            ("skip this step", None),
            ("Skip it", None),
            ("skip Go PR gates", Some("go pr gates")),
            ("skip  step   gather", Some("gather")),
            ("next review", Some("review")),
        ] {
            assert_eq!(skip_target(text).as_deref(), want, "{text}");
        }
    }

    #[test]
    fn skip_picks_one_running_step_or_asks_which() {
        let one = [("n4".to_string(), "Gather context".to_string())];
        assert_eq!(pick_skip(&one, None), Ok("n4".into()));
        let two = [
            ("n4".to_string(), "Gather context".to_string()),
            ("n6".to_string(), "Go PR gates".to_string()),
            ("n7".to_string(), "Go lint gates".to_string()),
        ];
        let ask = "Several steps are running: Gather context, Go PR gates, Go lint gates — reply `skip <step name>`.";
        assert_eq!(pick_skip(&two, None), Err(ask.into()));
        assert_eq!(pick_skip(&two, Some("gather")), Ok("n4".into()), "prefix");
        assert_eq!(
            pick_skip(&two, Some("pr gates")),
            Ok("n6".into()),
            "substring"
        );
        assert_eq!(
            pick_skip(&two, Some("go")),
            Err(ask.into()),
            "ambiguous prefix"
        );
        assert_eq!(
            pick_skip(&two, Some("gates")),
            Err(ask.into()),
            "ambiguous substring"
        );
        assert_eq!(
            pick_skip(&two, Some("deploy")),
            Err("No running step is called “deploy”. Running now: Gather context, Go PR gates, Go lint gates — reply `skip <step name>`.".into())
        );
    }

    #[test]
    fn abort_reply_confirms_only_a_run_that_was_canceled() {
        let ok: std::result::Result<Option<i64>, String> = Ok(Some(7));
        assert_eq!(
            abort_reply("ab12", &ok),
            "🛑 Aborting run `ab12` — stopping its agents."
        );
    }

    #[test]
    fn abort_reply_says_a_settled_run_had_nothing_to_abort() {
        let settled: std::result::Result<Option<i64>, String> = Ok(None);
        assert_eq!(
            abort_reply("ab12", &settled),
            "Run `ab12` already finished — nothing to abort."
        );
    }

    #[test]
    fn abort_reply_surfaces_a_failed_cancel() {
        let failed: std::result::Result<Option<i64>, String> = Err("database is locked".into());
        assert_eq!(
            abort_reply("ab12", &failed),
            "⚠️ Couldn’t abort run `ab12`: database is locked. Use Cancel in Otto."
        );
    }

    #[test]
    fn parses_full_command() {
        let text = "@otto\n\
                    Action: Workflow\n\
                    Name: Implement Feature\n\
                    Msg: please do x y z, follow all relevant rules\n\
                    Jira ticket: PROJ-1111\n\
                    Working Directory: ~/repo\n\
                    Branch: release/base-branch, create wt from it\n\
                    Relevant Info: ~/a, ~/b\n\
                    Goals:\n\
                    - 100% test coverage\n\
                    - under 2 minutes runtime\n";
        let cmd = parse_workflow_command(text).expect("should parse");
        assert_eq!(cmd.name, "Implement Feature");
        assert_eq!(cmd.msg, "please do x y z, follow all relevant rules");
        assert_eq!(cmd.jira_ticket.as_deref(), Some("PROJ-1111"));
        assert_eq!(cmd.working_directory.as_deref(), Some("~/repo"));
        // The explicit base branch is captured; the trailing ", create wt from it"
        // guidance is dropped — only the branch name survives (honored, never overridden).
        assert_eq!(cmd.branch.as_deref(), Some("release/base-branch"));
        assert_eq!(cmd.relevant_info, vec!["~/a", "~/b"]);
        assert_eq!(
            cmd.goals,
            vec!["100% test coverage", "under 2 minutes runtime"]
        );
        // A real base branch is left alone, and names nothing else.
        assert_eq!(cmd.pr, None);
        assert_eq!(cmd.pr_branch, None);
        assert_eq!(cmd.branch_note, None);
    }

    #[test]
    fn feature_branch_in_the_base_field_becomes_a_pr_hint() {
        // The failure this prevents: `Branch:` holding the PR's own branch made
        // the run diff that branch against itself — empty diff, no reviewers, a
        // perfect score on an unreviewed PR.
        let text = "Action: Workflow\n\
                    Name: PR Reviewer\n\
                    Jira ticket: PROJ-5282\n\
                    Working Directory: /r\n\
                    Branch: feature/PROJ-5282\n";
        let cmd = parse_workflow_command(text).expect("should parse");
        assert_eq!(
            cmd.branch, None,
            "a ticket-named branch must not become the base"
        );
        assert_eq!(cmd.pr_branch.as_deref(), Some("feature/PROJ-5282"));
        let note = cmd
            .branch_note
            .expect("the reinterpretation must be announced");
        assert!(
            note.contains("feature/PROJ-5282") && note.contains("SOURCE"),
            "{note}"
        );

        // Case-insensitive on the key, and a lone `Base:` alias behaves the same.
        let lower = parse_workflow_command(
            "Action: Workflow\nName: X\nJira ticket: PROJ-5282\nBase: FEATURE/proj-5282\n",
        )
        .unwrap();
        assert_eq!(lower.branch, None);
        assert_eq!(lower.pr_branch.as_deref(), Some("FEATURE/proj-5282"));

        // No ticket to match against ⇒ take the field at face value (the
        // resolve_base HEAD guard is the backstop there).
        let no_key =
            parse_workflow_command("Action: Workflow\nName: X\nBranch: feature/PROJ-5282\n")
                .unwrap();
        assert_eq!(no_key.branch.as_deref(), Some("feature/PROJ-5282"));
        assert_eq!(no_key.pr_branch, None);
        assert_eq!(no_key.branch_note, None);
    }

    #[test]
    fn jira_ticket_survives_a_slack_link_unfurl() {
        // A pasted Jira URL that Slack rewrote as `<url|title>`, as the
        // listener delivers it: `title (url)`. Keeping only the title made the
        // "key" the page title, the fetch 404'd, and the run reviewed with no
        // ticket.
        let text = "Action: Workflow\nName: PR Reviewer\n\
                    Jira ticket: TMX Update on ABC (Imperial wins) - Org Separation, Affiliate \
                    ID, DOB Format (https://acme.atlassian.net/browse/GS-16578)\n\
                    Working Directory: /r\n";
        let cmd = parse_workflow_command(text).expect("should parse");
        assert_eq!(cmd.jira_ticket.as_deref(), Some("GS-16578"));
        // A key-shaped word in the title never beats the key in the URL.
        let titled = parse_workflow_command(
            "Action: Workflow\nName: X\n\
             Jira ticket: Fix COVID-19 banner (https://acme.atlassian.net/browse/GS-7)\n",
        )
        .unwrap();
        assert_eq!(titled.jira_ticket.as_deref(), Some("GS-7"));

        // A bare key, a bare URL, and a key with surrounding words all resolve.
        for (input, want) in [
            ("Jira ticket: GS-1", "GS-1"),
            (
                "Jira ticket: https://acme.atlassian.net/browse/ABC-42",
                "ABC-42",
            ),
            ("Jira ticket: see PROJ-77 please", "PROJ-77"),
        ] {
            let c =
                parse_workflow_command(&format!("Action: Workflow\nName: X\n{input}\n")).unwrap();
            assert_eq!(c.jira_ticket.as_deref(), Some(want), "{input}");
        }

        // Nothing key-shaped anywhere → passed through untouched, as before.
        let free =
            parse_workflow_command("Action: Workflow\nName: X\nJira ticket: none yet\n").unwrap();
        assert_eq!(free.jira_ticket.as_deref(), Some("none yet"));
    }

    #[test]
    fn parses_pr_field_single_and_multi_repo() {
        let one = parse_workflow_command("Action: Workflow\nName: X\nPR: 15\n").unwrap();
        assert_eq!(one.pr.as_deref(), Some("15"));

        // Multi-repo keeps the whole `repo#number` list verbatim — only the step
        // that resolves repos can map each entry.
        let many = parse_workflow_command(
            "Action: Workflow\nName: X\nPull Request: repo-a#15, repo-b#340\n",
        )
        .unwrap();
        assert_eq!(many.pr.as_deref(), Some("repo-a#15, repo-b#340"));

        // An explicit source-branch field beats a rescued `Branch:`.
        let both = parse_workflow_command(
            "Action: Workflow\nName: X\nJira ticket: PROJ-1\nBranch: feature/PROJ-1\nSource: feature/PROJ-1-real\n",
        )
        .unwrap();
        assert_eq!(both.pr_branch.as_deref(), Some("feature/PROJ-1-real"));
        assert_eq!(both.branch, None);
    }

    #[test]
    fn parses_control_synonyms() {
        use WfControl::*;
        for s in [
            "status",
            "STATUS",
            "progress",
            "?",
            "where are we",
            "status please",
        ] {
            assert_eq!(parse_wf_control(s), Some(Status), "{s}");
        }
        for s in ["skip", "skip step", "next", "move on", "Skip It"] {
            assert_eq!(parse_wf_control(s), Some(Skip), "{s}");
        }
        for s in ["abort", "cancel", "stop", "kill it", "TERMINATE"] {
            assert_eq!(parse_wf_control(s), Some(Abort), "{s}");
        }
        for s in ["help", "commands", "usage", "h", "?help"] {
            assert_eq!(parse_wf_control(s), Some(Help), "{s}");
        }
        for s in [
            "re-review",
            "rereview",
            "review again",
            // The Slack listener has already stripped the leading bot mention
            // and decoded any other one to `@name`.
            "re-review please",
            "re-review @dana",
        ] {
            assert_eq!(parse_wf_control(s), Some(ReReview), "{s}");
        }
        // `?` is a quick status, NOT help.
        assert_eq!(parse_wf_control("?"), Some(Status));
    }

    #[test]
    fn ignores_non_control_chatter() {
        for text in [
            "kill the flaky test too",
            "next time use staging",
            "stop after review",
            "cancel the meeting",
        ] {
            assert_eq!(parse_wf_control(text), None, "{text}");
        }
        // A longer sentence merely CONTAINING a keyword is not a command (length
        // guard + whole-word match), so ordinary thread chatter is left alone.
        assert_eq!(
            parse_wf_control("can you give me a status report on the whole project please"),
            None
        );
        assert_eq!(
            parse_wf_control("I think we should stop overengineering this whole thing honestly"),
            None
        );
        assert_eq!(parse_wf_control("just some normal message"), None);
        assert_eq!(parse_wf_control(""), None);
    }

    #[test]
    fn help_guide_lists_every_op_and_the_trigger_template() {
        let h = wf_controls_help();
        for op in WF_OPS {
            assert!(h.contains(op.canonical), "help missing op {}", op.canonical);
        }
        assert!(
            h.contains("Action: Workflow"),
            "help missing trigger template"
        );
        assert!(h.contains("Branch:"), "help template missing Branch field");
        assert!(h.contains("PR:"), "help template missing PR field");
        // The two semantics users get wrong must be stated, not implied.
        assert!(
            h.contains("merges INTO"),
            "help must define Branch as the destination"
        );
        assert!(
            h.contains("several open PRs"),
            "help must say why PR: exists"
        );
    }

    #[test]
    fn tolerates_a_bot_mention_line_above_the_fields() {
        // The Slack listener strips a LEADING `<@Ubot>` before the bridge
        // (an inline one used to send the run to a chat session); a mention
        // on its own line above the fields is not a label and is skipped.
        let own_line = "@otto\nAction: Workflow\nName: Write tests for a story\n";
        assert_eq!(
            parse_workflow_command(own_line).unwrap().name,
            "Write tests for a story"
        );
    }

    /// The parsers read the text as the person typed it — what the Slack
    /// listener delivers after its one decode, and what Telegram / webhooks
    /// send as is. A second decode-and-strip pass here used to drop any
    /// `<…>` and decode entities again.
    #[test]
    fn plain_text_is_never_decoded_or_stripped_again() {
        let msg = |line: &str| {
            parse_workflow_command(&format!("Action: Workflow\nName: X\n{line}\n"))
                .unwrap_or_else(|| panic!("{line} should parse"))
                .msg
        };
        let wf = |text: &str| parse_workflow_command(text).unwrap();

        // Angle brackets in a name: `A <B>` used to become `A B`, the lookup
        // missed and the trigger fell through to a plain chat.
        assert_eq!(wf("Action: Workflow\nName: A <B>\n").name, "A <B>");
        // An ampersand in a name — the known past bug (`R&amp;D` never
        // matched the row `R&D`): the listener decodes it, nothing re-decodes.
        assert_eq!(wf("Action: Workflow\nName: R&D\n").name, "R&D");
        assert_eq!(
            wf("Action: Workflow\nName: Game Attributes & Games Update\n").name,
            "Game Attributes & Games Update"
        );
        // Comparisons and generics in Msg survive byte for byte.
        assert_eq!(msg("Msg: x < 5 and y > 3"), "x < 5 and y > 3");
        assert_eq!(msg("Msg: return Vec<String>"), "return Vec<String>");
        // A literal `&lt;` the person typed stays `&lt;`.
        assert_eq!(msg("Msg: write &lt; here"), "write &lt; here");
        // A Slack mention / link inside a trigger, as the listener decodes
        // them (`<@U1|dana>` → `@dana`, `<url|the PR>` → `the PR (url)`).
        assert_eq!(
            msg("Msg: ask @dana about the PR (https://x.io/pr/7)"),
            "ask @dana about the PR (https://x.io/pr/7)"
        );

        // Telegram text was never Slack-escaped and goes through the same
        // parsers: brackets in a run command reach the workflow as typed.
        let (n, p, _) =
            parse_run_command("run PR Reviewer: check a < b && c > d in <Foo>").unwrap();
        assert_eq!(n, "PR Reviewer");
        assert_eq!(p, "check a < b && c > d in <Foo>");
        // A control word followed by brackets is still the control.
        assert_eq!(parse_wf_control("status <now>"), Some(WfControl::Status));
    }

    #[test]
    fn a_mention_is_an_at_word_not_an_email() {
        assert!(mentions_someone("hey @otto review this"));
        assert!(mentions_someone("@here deploy"));
        assert!(!mentions_someone("mail a@b.co about it"));
        assert!(!mentions_someone("no mention <@U1> raw"));
        assert!(!mentions_someone("a lone @ sign"));
    }

    #[test]
    fn numbered_goals_need_no_message_and_stop_at_the_next_field() {
        let cmd = parse_workflow_command(
            "Action: Workflow\nName: PR Reviewer\nGoals:\n\n1. Check: A, B and C\n    ◦ 1.2 stays valid\n2) Check the fix\nPR: 126",
        ).unwrap();
        assert_eq!(
            cmd.goals,
            ["Check: A, B and C", "1.2 stays valid", "Check the fix"]
        );
        assert!(cmd.msg.is_empty());
        assert_eq!(cmd.pr.as_deref(), Some("126"));
        assert_eq!(goal_item("1.25"), None);
    }

    #[test]
    fn rich_text_message_after_numbered_goals_is_separate() {
        let cmd = parse_workflow_command(
            "Action: Workflow\nName: PR Reviewer\nGoals: Recheck\n\n1. Verify rounding.Msg:Skip accepted scope\n2. No extra cases",
        ).unwrap();
        assert_eq!(cmd.goals, ["Recheck", "Verify rounding."]);
        assert_eq!(cmd.msg, "Skip accepted scope\n2. No extra cases");
        let raw = "Action: Workflow\nName: Review\nGOALS: 1. Validate A, B\n  1.20 and 0.8.0-rc.3!mEsSaGe : Skip X\n- keep Y\nPR: 71";
        let parsed = parse_workflow_command(raw).unwrap();
        assert_eq!(parsed.goals, ["Validate A, B 1.20 and 0.8.0-rc.3!"]);
        assert_eq!(parsed.msg, "Skip X\n- keep Y");
        assert_eq!(parsed.raw, raw);
    }

    #[test]
    fn inline_goals_and_aliases() {
        let text = "Action: Workflow\nName: Tests\nJira: PROJ-9\nGoals: a, b; c\n";
        let cmd = parse_workflow_command(text).unwrap();
        assert_eq!(cmd.jira_ticket.as_deref(), Some("PROJ-9"));
        assert_eq!(cmd.goals, vec!["a", "b", "c"]);
    }

    #[test]
    fn requires_action_workflow_and_name() {
        assert!(parse_workflow_command("just a normal message").is_none());
        assert!(parse_workflow_command("Action: Swarm\nName: x").is_none());
        assert!(parse_workflow_command("Action: Workflow\nMsg: no name").is_none());
    }

    #[test]
    fn run_command_grammar() {
        let (n, p, e) =
            parse_run_command("run Write tests: do the login story\nwith care").unwrap();
        assert_eq!((n.as_str(), e), ("Write tests", false));
        assert_eq!(p, "do the login story\nwith care");
        let (n, _, e) = parse_run_command("Run Workflow UI flow: go").unwrap();
        assert_eq!((n.as_str(), e), ("UI flow", true)); // longest-first: not name "workflow UI flow"
        let (n, _, e) = parse_run_command("workflow API tests: PROJ-1 please").unwrap();
        assert_eq!((n.as_str(), e), ("API tests", true));
        assert!(parse_run_command("run without colon").is_none());
        assert!(
            parse_run_command("Action: Workflow\nName: x").is_none(),
            "legacy handled elsewhere; 'action' is not a run keyword"
        );
        // Leading whitespace (left by the listener's mention strip) is fine.
        let (n, _, _) = parse_run_command("  run Tests: go").unwrap();
        assert_eq!(n, "Tests");
    }

    #[test]
    fn binding_matching() {
        let spec = json!({"channel":"slack","chat":"C123"});
        assert!(binding_matches(&spec, "slack", "C123", None, false));
        assert!(
            binding_matches(&spec, "slack", "C123", Some("t1"), false),
            "unpinned spec matches any thread"
        );
        assert!(!binding_matches(&spec, "telegram", "C123", None, false));
        assert!(!binding_matches(&spec, "slack", "D9", None, false));
        let pinned = json!({"channel":"slack","chat":"C123","thread":"t1"});
        assert!(binding_matches(&pinned, "slack", "C123", Some("t1"), false));
        assert!(!binding_matches(&pinned, "slack", "C123", None, false));
        // The Triggers form saves a blank thread as "" — that is "any thread".
        let blank = json!({"channel":"slack","chat":"C123","thread":""});
        assert!(binding_matches(&blank, "slack", "C123", None, false));
        assert!(binding_matches(&blank, "slack", "C123", Some("t9"), false));
        let m = json!({"channel":"slack","chat":"C123","mention_only":true});
        assert!(binding_matches(&m, "slack", "C123", None, true));
        assert!(!binding_matches(&m, "slack", "C123", None, false));
    }

    #[test]
    fn own_ack_prefix_is_recognized() {
        assert!(is_own_ack(
            "🚀 Started workflow **Foo** (run `abc123`). Working through the steps now."
        ));
        assert!(!is_own_ack("run Foo: bar"));
        assert!(!is_own_ack("please start the workflow"));
    }

    /// The loop guard (`is_own_ack`) and the ack reply built in `start_named`
    /// must never drift apart — both are anchored to `ACK_PREFIX`. Assert the
    /// guard recognizes anything built from the same constant, whatever the
    /// rest of the reply looks like.
    #[test]
    fn own_ack_guard_matches_anything_built_from_the_shared_prefix() {
        assert!(is_own_ack(&format!(
            "{ACK_PREFIX} **Some Workflow** (run `xyz`). blah blah"
        )));
        assert!(is_own_ack(&format!("{ACK_PREFIX} anything at all")));
    }

    #[test]
    fn queued_ack_is_recognized_by_the_loop_guard() {
        assert!(is_own_ack(&ack_reply(
            "Foo",
            "r1",
            Some(SlotOutlook::Queued { ahead: 2 }),
            2,
            None,
            &[]
        )));
    }

    #[test]
    fn ack_says_started_only_when_a_slot_is_free() {
        assert_eq!(
            ack_reply(
                "PR Reviewer",
                "r1",
                Some(SlotOutlook::StartsNow),
                2,
                Some("none"),
                &[]
            ),
            "🚀 Started workflow **PR Reviewer** (run `r1`). Working through the steps now — \
             goals: none. Reply `status` · `skip` · `abort` · `help` in this thread to control it."
        );
        // A failed slot lookup keeps the old wording rather than guessing.
        assert_eq!(
            ack_reply("PR Reviewer", "r1", None, 2, None, &[]),
            "🚀 Started workflow **PR Reviewer** (run `r1`). Working through the steps now. \
             Reply `status` · `skip` · `abort` · `help` in this thread to control it."
        );
    }

    #[test]
    fn ack_for_a_queued_run_never_claims_it_is_working() {
        let note = matched_name_note("PR Reviewer - Angular", "PR Reviewer — Angular").unwrap();
        let reply = ack_reply(
            "PR Reviewer — Angular",
            "r9",
            Some(SlotOutlook::Queued { ahead: 1 }),
            2,
            Some("none"),
            &[note],
        );
        assert_eq!(
            reply,
            "⏳ Queued workflow **PR Reviewer — Angular** (run `r9`) behind 1 run. It starts when \
             a slot frees (at most 2 run at once). Goals: none.\n\
             ℹ️ No workflow is named exactly \"PR Reviewer - Angular\" — matched **PR Reviewer — \
             Angular**. Reply `status` · `skip` · `abort` · `help` in this thread to control it."
        );
        assert!(!reply.contains("Working through"));
    }

    #[test]
    fn matched_name_note_only_when_the_names_really_differ() {
        assert_eq!(matched_name_note("pr reviewer", "PR Reviewer"), None);
        assert_eq!(matched_name_note(" PR Reviewer ", "PR Reviewer"), None);
        assert!(matched_name_note("PR Reviewer - Go", "PR Reviewer — Go").is_some());
    }

    fn make_trigger(spec: Value) -> WorkflowTrigger {
        WorkflowTrigger {
            id: otto_core::new_id(),
            workflow_id: otto_core::new_id(),
            kind: "chat".to_string(),
            spec,
            enabled: true,
            admission_generation: 0,
            event_stats: None,
            created_at: chrono::Utc::now(),
            armed_at: None,
            last_fired_at: None,
            last_outcome: None,
            last_detail: None,
        }
    }

    #[test]
    fn thread_pinned_binding_preferred_over_unpinned() {
        let unpinned = make_trigger(json!({"channel":"slack","chat":"C1"}));
        let pinned = make_trigger(json!({"channel":"slack","chat":"C1","thread":"t1"}));

        let triggers = vec![unpinned.clone(), pinned.clone()];
        let picked = binding_candidates(&triggers, "slack", "C1", Some("t1"), false);
        assert_eq!(
            picked.first().unwrap().id,
            pinned.id,
            "pinned trigger should win when order is unpinned-first"
        );

        // Order shouldn't matter — same result reversed.
        let triggers2 = vec![pinned.clone(), unpinned.clone()];
        let picked2 = binding_candidates(&triggers2, "slack", "C1", Some("t1"), false);
        assert_eq!(picked2.first().unwrap().id, pinned.id);

        // With no thread on the inbound message, only the unpinned spec matches.
        let picked3 = binding_candidates(&triggers, "slack", "C1", None, false);
        assert_eq!(picked3.first().unwrap().id, unpinned.id);
    }

    /// A binding dedupes replies by thread — never a threadless chat.
    #[test]
    fn one_run_per_thread_but_not_per_threadless_chat() {
        assert!(same_thread_run(Some("t1"), Some("t1"), true));
        assert!(!same_thread_run(Some("t1"), Some("t2"), true));
        assert!(!same_thread_run(Some("t1"), Some("t1"), false));
        // A chat without threads (Telegram group, webhook): every message is
        // its own request.
        assert!(!same_thread_run(None, None, true));
    }

    /// `binding_candidates` returns ALL matches in preference order (not just
    /// the best one) — this is what lets `try_start` walk past a candidate
    /// whose workflow belongs to a different workspace and fall through to
    /// the next-best match instead of just refusing the whole message.
    #[test]
    fn binding_candidates_returns_all_matches_in_preference_order() {
        let unpinned = make_trigger(json!({"channel":"slack","chat":"C1"}));
        let pinned = make_trigger(json!({"channel":"slack","chat":"C1","thread":"t1"}));
        let triggers = vec![unpinned.clone(), pinned.clone()];

        let all = binding_candidates(&triggers, "slack", "C1", Some("t1"), false);
        assert_eq!(all.len(), 2, "both specs match a threaded message");
        assert_eq!(all[0].id, pinned.id, "pinned candidate ranked first");
        assert_eq!(all[1].id, unpinned.id);
    }
}
