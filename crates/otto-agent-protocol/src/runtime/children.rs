//! Threads inside a thread: a person asks another agent from a thread's
//! composer ("Ask another agent", or "Ask several" for 2–4 at once), and
//! every child thread's finished turn comes back to the thread it was opened
//! from.
//!
//! After T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.): a delegated task
//! shows in its parent's timeline (`apps/web/src/components/chat/
//! V2LifecycleRow.tsx` `SubagentTimelineLink` / `SubagentNotificationLink`),
//! and its completion wakes the parent agent
//! (`apps/server/src/orchestration-v2/ProviderContinuationService.ts`,
//! `packages/contracts/src/orchestratorMcp.ts` "Completion wakes this
//! thread"). Otto's shape:
//!
//! * a child carries `meta.child_of {id, by}` — the thread that opened it
//!   (the group's root stays `parent_id`);
//! * a person's ask writes one notice in the parent's timeline ending in
//!   `[otto-thread:<id>[,<id>…]:started]`, which Threads draws as live cards;
//! * each child turn's end writes `… [otto-thread:<id>:finished|failed|stopped]`
//!   there ("Codex finished: <one line>");
//! * when the parent's AGENT opened the child and the turn answered something
//!   the parent asked (its framed opening prompt or `otto.thread_message`),
//!   the answer waits in the parent's queue and goes out at its next idle
//!   moment — at most one per child (a newer answer replaces an older one),
//!   never twice for one turn, visible in the queue bar. A dormant parent is
//!   not respawned for it — not after a restart either; the person's next
//!   message or Revive sends it. A closed one gets nothing: children outlive
//!   it (Threads shows them detached) and keep their answers. The parent's
//!   turn runs under its own access mode, so its approvals apply as for any
//!   prompt;
//! * a child turn a daemon restart cut off reaches the parent the same way,
//!   as `stopped` ("… was interrupted when Otto restarted").

use otto_core::agent_runtime::{
    AskChildReq, ChildOf, ChildOpener, OpenPeerReq, RuntimeAccessMode, RuntimeProvider,
    ASK_CHILD_MAX_TARGETS, CHILD_META_KEY, PROVIDER_SLUG_META_KEY,
};

use super::*;

/// Characters of a child's answer the wake prompt carries.
const WAKE_MAX_CHARS: usize = 16_000;
/// Characters of the one line a notice quotes.
const NOTICE_LINE_CHARS: usize = 140;
/// Characters of conversation a delegated subagent gets as context.
const CONTEXT_MAX_CHARS: usize = 6_000;
/// Characters of the prompt a child's default title takes.
const TITLE_MAX_CHARS: usize = 60;

/// A queued answer's origin: which child, which of its turns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct WakeKey {
    pub child: Id,
    pub turn: Id,
}

/// `meta.child_of` for a thread `opener` opens.
pub(super) fn child_meta(opener: &Id, by: ChildOpener) -> serde_json::Value {
    child_meta_with_slug(opener, by, None)
}

/// `meta.child_of` (plus optional `provider_slug`) for a thread `opener` opens.
pub(super) fn child_meta_with_slug(
    opener: &Id,
    by: ChildOpener,
    custom_slug: Option<&str>,
) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    m.insert(
        CHILD_META_KEY.into(),
        serde_json::to_value(ChildOf {
            id: opener.clone(),
            by,
        })
        .unwrap_or_default(),
    );
    if let Some(slug) = custom_slug.map(str::trim).filter(|s| !s.is_empty()) {
        m.insert(
            PROVIDER_SLUG_META_KEY.into(),
            serde_json::Value::String(slug.to_string()),
        );
    }
    serde_json::Value::Object(m)
}

/// The opener's tool set a subagent keeps (`open_linked`): its MCP profiles,
/// browser opt-in and network profile — and its named account when the
/// subagent runs on the same provider (an account belongs to one slug). What
/// the opener's request already set wins.
pub(super) fn inherit_tools(
    opener: &RuntimeSession,
    provider: RuntimeProvider,
    meta: &mut Option<serde_json::Value>,
) {
    let Some(from) = opener.meta.as_ref().and_then(|m| m.as_object()) else {
        return;
    };
    let m = meta.get_or_insert_with(|| serde_json::json!({}));
    let Some(dst) = m.as_object_mut() else {
        return;
    };
    // Custom providers can share a driver's protocol. The launcher checks
    // named accounts against the resolved provider slug, including aliases.
    let target_slug = dst
        .get(PROVIDER_SLUG_META_KEY)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| provider.as_str());
    let same = opener.provider == provider && opener.provider_slug() == target_slug;
    // Linked questions and council comparisons belong to their opener's
    // surface even across providers. Never override an engine-owned source.
    if from.get("usage_surface").and_then(|v| v.as_str()) == Some("ide")
        && !dst.contains_key("source")
    {
        dst.insert("usage_surface".into(), serde_json::json!("ide"));
    }
    for k in [
        "mcp_profiles",
        "browser",
        "network_profile_id",
        "account_id",
    ] {
        if k == "account_id" && !same {
            continue;
        }
        if let Some(v) = from.get(k).filter(|v| !v.is_null()) {
            dst.entry(k).or_insert_with(|| v.clone());
        }
    }
}

/// Narrow → wide.
fn access_rank(m: RuntimeAccessMode) -> u8 {
    match m {
        RuntimeAccessMode::ApprovalRequired => 0,
        RuntimeAccessMode::AutoAcceptEdits => 1,
        RuntimeAccessMode::FullAccess => 2,
    }
}

fn one_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.len() <= max {
        return line.to_string();
    }
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

/// "Claude", "Codex", … for a notice's words (the UI draws its own label).
pub(super) fn provider_label(p: RuntimeProvider) -> &'static str {
    match p {
        RuntimeProvider::Claude => "Claude",
        RuntimeProvider::Codex => "Codex",
        RuntimeProvider::Gemini => "Gemini",
        RuntimeProvider::Grok => "Grok",
        RuntimeProvider::Agy => "Antigravity",
        RuntimeProvider::Opencode => "opencode",
        RuntimeProvider::Pi => "pi",
        RuntimeProvider::Muse => "Muse",
    }
}

fn session_provider_label(s: &RuntimeSession) -> &str {
    let slug = s.provider_slug();
    if slug != s.provider.as_str() {
        slug
    } else {
        provider_label(s.provider)
    }
}

/// The parent's notice for children a person just asked.
pub(super) fn started_notice(children: &[RuntimeSession], prompt: &str) -> String {
    let who = children
        .iter()
        .map(session_provider_label)
        .collect::<Vec<_>>()
        .join(", ");
    let ids = children
        .iter()
        .map(|c| c.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "You asked {who}: {} [otto-thread:{ids}:started]",
        one_line(prompt, NOTICE_LINE_CHARS)
    )
}

/// The parent's notice for a child turn that ended.
pub(super) fn ended_notice(
    child: &RuntimeSession,
    status: TurnTerminalStatus,
    answer: &str,
) -> String {
    let who = session_provider_label(child);
    let (verb, event) = match status {
        TurnTerminalStatus::Completed => ("finished", "finished"),
        TurnTerminalStatus::Failed => ("failed", "failed"),
        TurnTerminalStatus::Interrupted | TurnTerminalStatus::Cancelled => ("stopped", "stopped"),
    };
    let line = one_line(answer, NOTICE_LINE_CHARS);
    let body = if line.is_empty() {
        format!("{who} {verb}")
    } else {
        format!("{who} {verb}: {line}")
    };
    format!("{body} [otto-thread:{}:{event}]", child.id)
}

/// The parent's notice for a subagent its agent removed (`close_peer`).
pub(super) fn removed_notice(parent: &RuntimeSession, child: &RuntimeSession) -> String {
    format!(
        "{} removed {} [otto-thread:{}:removed]",
        session_provider_label(parent),
        child.title,
        child.id
    )
}

/// The parent's notice for a child turn a daemon restart cut off (the card
/// reads it as stopped; the words say why).
pub(super) fn restart_notice(child: &RuntimeSession, answer: &str) -> String {
    let who = session_provider_label(child);
    let line = one_line(answer, NOTICE_LINE_CHARS);
    let body = if line.is_empty() {
        format!("{who} was interrupted when Otto restarted")
    } else {
        format!("{who} was interrupted when Otto restarted: {line}")
    };
    format!("{body} [otto-thread:{}:stopped]", child.id)
}

/// What the parent's agent receives when a child it asked answers.
pub(super) fn wake_text(
    child: &RuntimeSession,
    status: TurnTerminalStatus,
    answer: &str,
) -> String {
    let how = match status {
        TurnTerminalStatus::Completed => "finished",
        TurnTerminalStatus::Failed => "failed",
        TurnTerminalStatus::Interrupted | TurnTerminalStatus::Cancelled => "was stopped",
    };
    wake_text_how(child, how, answer)
}

/// [`wake_text`] with the words for how the turn ended.
fn wake_text_how(child: &RuntimeSession, how: &str, answer: &str) -> String {
    let answer = answer.trim();
    let body = if answer.is_empty() {
        "(no answer text)".to_string()
    } else if answer.len() > WAKE_MAX_CHARS {
        match answer.char_indices().nth(WAKE_MAX_CHARS) {
            Some((at, _)) => format!(
                "{}…\n(cut here — read all of it with otto_thread_read)",
                &answer[..at]
            ),
            None => answer.to_string(),
        }
    } else {
        answer.to_string()
    };
    format!(
        "[Reply from subagent \"{}\" ({}, id {}): its turn {how}. Use it and carry on; send it \
         follow-up work with otto_thread_message only if more is needed.]\n\n{body}",
        child.title,
        child.provider_slug(),
        child.id
    )
}

/// Respect the same context boundary as a provider handoff. A retained
/// timeline can hold many earlier conversations. Select the rows before
/// allocating text, and preserve bracketed user input such as issue keys.
fn conversation_context<'a>(items: impl Iterator<Item = &'a TurnItem>) -> String {
    let mut messages = Vec::new();
    let mut cut = 0;
    for item in items.filter(|i| i.parent_item_id.is_none()) {
        match &item.kind {
            TurnItemKind::SessionBoundary { handoff: None } => cut = cut.max(item.ordinal),
            TurnItemKind::UserMessage { text, .. }
                if item.status == TurnItemStatus::Completed
                    && !text.trim().is_empty()
                    && ![
                        "[Message from thread ",
                        "[Reply from subagent ",
                        "[Question from subagent ",
                        "[Subagent task from thread ",
                    ]
                    .iter()
                    .any(|prefix| text.starts_with(prefix)) =>
            {
                messages.push((item.ordinal, "Person", text.trim()));
            }
            TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                messages.push((item.ordinal, "Agent", text.trim()));
            }
            _ => {}
        }
    }
    messages.sort_unstable_by_key(|(ordinal, _, _)| *ordinal);
    context_text(
        messages
            .into_iter()
            .filter(|(ordinal, _, _)| *ordinal > cut)
            .map(|(_, label, text)| format!("{label}: {text}")),
    )
}

/// The context block from `lines` (oldest first): the newest that fit in
/// [`CONTEXT_MAX_CHARS`], in order; empty when there is none.
fn context_text(lines: impl IntoIterator<Item = String, IntoIter: DoubleEndedIterator>) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    for l in lines.into_iter().rev() {
        let n = l.chars().count();
        if used + n > CONTEXT_MAX_CHARS {
            if kept.is_empty() {
                let tail: String = l.chars().skip(n - CONTEXT_MAX_CHARS).collect();
                kept.push(format!("…{tail}"));
            }
            break;
        }
        used += n;
        kept.push(l);
    }
    if kept.is_empty() {
        return String::new();
    }
    kept.reverse();
    format!(
        "The conversation so far in that thread (for context):\n{}\n\nYour task:\n",
        kept.join("\n\n")
    )
}

/// Merge every subagent reply waiting in `queue` into the first one, so
/// completions wake the agent once ("2 subagents finished", T3 Code's
/// batched `delegatedCompletion`); the queue is re-sent when it did.
pub(super) fn merge_wakes(inner: &Inner, live: &Live, st: &mut State) {
    if merge_queue(&mut st.proj.queue) {
        emit_queue(inner, live, st);
    }
}

/// [`merge_wakes`] on the queue alone: `true` when it merged any.
fn merge_queue(queue: &mut Vec<QueuedRecord>) -> bool {
    let ready: Vec<usize> = (0..queue.len())
        .filter(|&i| queue[i].wake.is_some() && queue[i].error.is_none())
        .collect();
    if ready.len() < 2 {
        return false;
    }
    let texts: Vec<String> = ready.iter().map(|&i| queue[i].req.text.clone()).collect();
    let first = ready[0];
    queue[first].req = Arc::new(RuntimePromptReq::of(&format!(
        "{} subagents finished. Their replies:\n\n{}",
        texts.len(),
        texts.join("\n\n---\n\n")
    )));
    for &i in ready[1..].iter().rev() {
        queue.remove(i);
    }
    true
}

/// The turn answered something `parent` asked: its prompt is the framed
/// opening prompt or a `thread_message` from that thread ([`AgentRuntime::peer_header`]).
pub(super) fn asked_by(prompt: &str, parent: &Id) -> bool {
    let first = prompt.lines().next().unwrap_or("");
    let framed = first.starts_with("[Subagent task from thread ")
        || first.starts_with("[Opened by thread ")
        || first.starts_with("[Message from thread ");
    if !framed {
        return false;
    }
    first.match_indices(", id ").any(|(idx, _)| {
        first[idx + 5..]
            .strip_prefix(parent.as_str())
            .is_some_and(|rest| rest.starts_with("). "))
    })
}

/// Called with the lock held when a turn ends: a child's end goes to the
/// thread it was opened from (spawned — the notice and the queue take
/// other sessions' locks).
pub(super) fn on_turn_end(inner: &Inner, st: &State, turn_id: &Id, status: TurnTerminalStatus) {
    let Some(of) = st.session.child_of() else {
        return;
    };
    let Some(me) = inner.me.upgrade() else {
        return;
    };
    let (answer, asked) = turn_reply(st.proj.items.values(), turn_id, &of.id);
    let child = st.session.clone();
    let turn = turn_id.clone();
    // Under this child's lock: an unattended wait on the parent never sees
    // the child idle before its answer is queued.
    unattended::wake_announced(inner, &of.id, &child.id);
    let rt = AgentRuntime { inner: me };
    tokio::spawn(async move {
        let (parent, key) = (of.id.clone(), child.id.clone());
        rt.child_turn_ended(child, of, turn, status, answer, asked, false)
            .await;
        unattended::wake_done(&rt.inner, &parent, &key);
    });
}

/// Turn `turn_id`'s answer (its top-level assistant messages, in order) and
/// whether its prompt was something `parent` asked.
fn turn_reply<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    turn_id: &Id,
    parent: &Id,
) -> (String, bool) {
    let mut said: Vec<(u32, &str)> = Vec::new();
    let mut asked = false;
    let mut error = None;
    for i in items.filter(|i| i.turn_id.as_ref() == Some(turn_id) && i.parent_item_id.is_none()) {
        match &i.kind {
            TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                said.push((i.ordinal, text.as_str()));
            }
            TurnItemKind::UserMessage { text, .. }
                if i.id.strip_prefix(turn_id.as_str()) == Some(":user") =>
            {
                asked = asked_by(text, parent);
            }
            // Why it failed, so the asker can say so instead of retrying blind.
            TurnItemKind::Error { failure } => error = Some(failure.message.as_str()),
            _ => {}
        }
    }
    said.sort_by_key(|(o, _)| *o);
    let mut answer = said
        .iter()
        .map(|(_, t)| *t)
        .collect::<Vec<_>>()
        .join("\n\n");
    if let Some(e) = error {
        if !answer.is_empty() {
            answer.push_str("\n\n");
        }
        use std::fmt::Write as _;
        let _ = write!(answer, "Error: {e}");
    }
    (answer, asked)
}

impl AgentRuntime {
    /// `POST /runtime-sessions/{id}/children`: a person sends one message to
    /// 1–4 new threads linked to `caller` — its folder, its access mode or a
    /// narrower one — created all or none; the parent's timeline gets one
    /// notice naming them. A full group is refused (409) with what to do.
    pub async fn ask_children(&self, caller: &Id, req: AskChildReq) -> Result<Vec<RuntimeSession>> {
        self.ask_children_inner(caller, req, None).await
    }

    /// [`Self::ask_children`] with an explicit
    /// [`worktree_writers::CompetingWriterPolicy`] (e.g. `IsolateOrRefuse` or
    /// `IsolateOrWarn` so each delegated child receives its own reviewable
    /// isolated worktree on `otto/subagent/<short_id>`).
    /// Compare actual account-specific tool availability across candidate
    /// providers before assigning a subagent (OT-04.14). Distinguishes
    /// eligible targets, missing-tool targets, and unavailable providers.
    pub async fn compare_child_tools(
        &self,
        caller: &Id,
        requirements: &provider_negotiation::SubagentToolRequirements,
        candidates: &[(RuntimeProvider, Option<String>, Option<String>)],
    ) -> Result<provider_negotiation::SubagentToolComparisonReport> {
        let live = self.live(caller).await?;
        let (owner, workspace_id, caller_slug, caller_account, caller_mcp_names) = {
            let st = live.lock();
            let mcps: Vec<String> = st.proj.mcp_servers.iter().map(|m| m.name.clone()).collect();
            (
                st.session.created_by.clone(),
                st.session.workspace_id.clone(),
                st.session.provider_slug().to_string(),
                st.session.account_id().map(str::to_string),
                mcps,
            )
        };
        let default_list: Vec<(RuntimeProvider, Option<String>, Option<String>)>;
        let list = if candidates.is_empty() {
            default_list = RuntimeProvider::ALL
                .iter()
                .map(|&p| (p, None, None))
                .collect();
            &default_list[..]
        } else {
            candidates
        };

        let mut surfaces = Vec::with_capacity(list.len());
        for (provider, custom_slug, account_id) in list {
            let effective_slug = custom_slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| provider.as_str());
            let clean_acct = account_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let named_account_allowed = clean_acct.is_none()
                || (custom_slug.is_none()
                    && matches!(provider, RuntimeProvider::Claude | RuntimeProvider::Codex));
            let enabled = self.inner.host.is_provider_enabled(effective_slug);
            let has_driver = self.inner.drivers.create(*provider).is_some();
            let pin_ok = self
                .inner
                .governance
                .check_workspace_account_admission(
                    &workspace_id,
                    effective_slug,
                    clean_acct.as_deref(),
                    enabled && has_driver,
                )
                .is_none_or(|d| d.selectable);
            let available = enabled && has_driver && named_account_allowed && pin_ok;
            let caps = self.resolve_adapter_capabilities(*provider, effective_slug);
            let supports_mcp = caps.mcp_delivery != switch_controls::McpDeliverySupport::None;
            let mut tools = vec![
                "shell".to_string(),
                "file_read".to_string(),
                "file_edit".to_string(),
            ];
            if supports_mcp {
                tools.push("mcp".to_string());
                // OT-04.14: Resolve each candidate account's ACTUAL configured
                // MCP servers instead of copying the caller's servers blindly.
                let is_same_account = effective_slug == caller_slug && clean_acct == caller_account;
                let candidate_mcps: Vec<String> = if let Some(explicit) = self
                    .inner
                    .governance
                    .account_mcp_servers(effective_slug, clean_acct.as_deref())
                {
                    explicit
                } else if let Some(host_mcps) = self
                    .inner
                    .host
                    .account_mcp_servers(
                        &owner,
                        &workspace_id,
                        effective_slug,
                        clean_acct.as_deref(),
                    )
                    .await
                {
                    host_mcps
                } else if is_same_account || clean_acct.is_none() {
                    caller_mcp_names.clone()
                } else {
                    // Different named account with no configured MCP servers of its own.
                    Vec::new()
                };
                for server in &candidate_mcps {
                    tools.push(format!("mcp:{server}"));
                }
            }
            if caps.structured_questions == switch_controls::ControlSupport::Full {
                tools.push("structured_questions".to_string());
            }
            if caps.sandbox_confinement == switch_controls::ControlSupport::Full {
                tools.push("sandbox".to_string());
            }
            let rt_caps = otto_core::agent_runtime::RuntimeCapabilities::for_provider(*provider);
            if rt_caps.images {
                tools.push("vision".to_string());
            }
            if rt_caps.plan {
                tools.push("plan_mode".to_string());
            }
            let label = self
                .inner
                .governance
                .label_for(effective_slug, clean_acct.as_deref());
            surfaces.push(provider_negotiation::ProviderToolSurface {
                provider: effective_slug.to_string(),
                account_id: clean_acct,
                label,
                available,
                supports_mcp,
                supports_shell: true,
                supports_file_edit: true,
                supports_web: supports_mcp,
                tools,
            });
        }
        Ok(provider_negotiation::compare_subagent_tool_availability(
            requirements,
            &surfaces,
        ))
    }

    /// Ask 1–4 subagents with optional per-target account bindings and required
    /// tool preflight check (OT-04.14).
    pub async fn ask_children_with_options(
        &self,
        caller: &Id,
        req: AskChildReq,
        account_ids: &[Option<String>],
        required_tools: Option<&provider_negotiation::SubagentToolRequirements>,
    ) -> Result<Vec<RuntimeSession>> {
        self.ask_children_inner_opts(caller, req, None, account_ids, required_tools)
            .await
    }

    pub async fn ask_children_with_policy(
        &self,
        caller: &Id,
        req: AskChildReq,
        policy: worktree_writers::CompetingWriterPolicy,
    ) -> Result<Vec<RuntimeSession>> {
        self.ask_children_inner(caller, req, Some(policy)).await
    }

    async fn ask_children_inner(
        &self,
        caller: &Id,
        req: AskChildReq,
        policy: Option<worktree_writers::CompetingWriterPolicy>,
    ) -> Result<Vec<RuntimeSession>> {
        self.ask_children_inner_opts(caller, req, policy, &[], None)
            .await
    }

    async fn ask_children_inner_opts(
        &self,
        caller: &Id,
        req: AskChildReq,
        policy: Option<worktree_writers::CompetingWriterPolicy>,
        account_ids: &[Option<String>],
        required_tools: Option<&provider_negotiation::SubagentToolRequirements>,
    ) -> Result<Vec<RuntimeSession>> {
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() && req.images.is_empty() {
            return Err(Error::Invalid("write what to ask first".into()));
        }
        let n = req.targets.len();
        if !(1..=ASK_CHILD_MAX_TARGETS).contains(&n) {
            return Err(Error::Invalid(format!(
                "ask 1 to {ASK_CHILD_MAX_TARGETS} agents at once, not {n}"
            )));
        }
        let c = self.get(caller).await?;
        if c.status == RuntimeSessionStatus::Closed {
            return Err(Error::Conflict(
                "this thread is closed — reopen it first".into(),
            ));
        }
        let mode = req.access_mode.unwrap_or(c.access_mode);
        if access_rank(mode) > access_rank(c.access_mode) {
            return Err(Error::Invalid(format!(
                "a thread opened from this one can't have more access than it ({})",
                c.access_mode.as_str()
            )));
        }
        let cap = self.inner.host.max_linked_open().await;
        let open = self.group(&c).await?.len();
        if open + n > cap + 1 {
            let room = (cap + 1).saturating_sub(open);
            return Err(Error::Conflict(format!(
                "this thread already has {} open threads beside it (at most {cap}); \
                 there is room for {room} more — close one or raise the limit in Settings → Threads",
                open.saturating_sub(1)
            )));
        }
        let mut resolved = Vec::with_capacity(n);
        let mut compare_candidates = Vec::with_capacity(n);
        for (idx, t) in req.targets.iter().enumerate() {
            let (provider, custom_slug) =
                self.resolve_target_provider(t.provider, t.provider_slug.as_deref())?;
            if self.inner.drivers.create(provider).is_none() {
                return Err(Error::Invalid(format!(
                    "no structured driver for provider '{}' yet",
                    custom_slug.as_deref().unwrap_or_else(|| provider.as_str())
                )));
            }
            let acct = account_ids
                .get(idx)
                .and_then(|a| a.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if acct.is_some()
                && (custom_slug.is_some()
                    || !matches!(provider, RuntimeProvider::Claude | RuntimeProvider::Codex))
            {
                return Err(Error::Invalid(
                    "subscription accounts support Claude and Codex".into(),
                ));
            }
            compare_candidates.push((provider, custom_slug.clone(), acct.clone()));
            resolved.push((provider, custom_slug, acct));
        }
        // OT-04.14: Preflight tool availability before opening any child thread.
        if let Some(reqs) = required_tools {
            let has_reqs = !reqs.required_tools.is_empty()
                || reqs.requires_mcp
                || reqs.requires_shell
                || reqs.requires_file_edit
                || reqs.requires_web;
            if has_reqs {
                let cmp = self
                    .compare_child_tools(caller, reqs, &compare_candidates)
                    .await?;
                let blocked: Vec<String> = cmp
                    .candidates
                    .iter()
                    .filter(|r| !r.compatible)
                    .map(|r| r.summary.clone())
                    .collect();
                if !blocked.is_empty() {
                    return Err(Error::Conflict(format!(
                        "Subagent assignment blocked by missing required tools or unavailable target: {}",
                        blocked.join("; ")
                    )));
                }
            }
        }
        let base = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let l = one_line(&prompt, TITLE_MAX_CHARS);
                if l.is_empty() {
                    "Question".into()
                } else {
                    l
                }
            });
        let force_isolate = matches!(
            policy,
            Some(
                worktree_writers::CompetingWriterPolicy::IsolateOrRefuse
                    | worktree_writers::CompetingWriterPolicy::IsolateOrWarn
            )
        );
        let open_results = futures_util::future::join_all(req.targets.iter().zip(&resolved).map(
            |(t, (provider, custom_slug, account_id))| {
                let title = if n > 1 {
                    let who = custom_slug
                        .as_deref()
                        .unwrap_or_else(|| provider_label(*provider));
                    format!("{base} · {who}")
                } else {
                    base.clone()
                };
                let mut meta = child_meta_with_slug(
                    caller,
                    if req.to_me_only {
                        ChildOpener::Person
                    } else {
                        ChildOpener::Agent
                    },
                    custom_slug.as_deref(),
                );
                if let Some(acct) = account_id {
                    if let Some(obj) = meta.as_object_mut() {
                        obj.insert("account_id".into(), serde_json::Value::String(acct.clone()));
                    }
                }
                if force_isolate {
                    if let Some(obj) = meta.as_object_mut() {
                        obj.insert(
                            worktree_writers::WORKTREE_ISOLATION_META_KEY.into(),
                            serde_json::Value::Bool(true),
                        );
                    }
                }
                let open_req = OpenPeerReq {
                    provider: *provider,
                    prompt: None,
                    title: Some(title),
                    model: t.model.clone(),
                    effort: None,
                    cwd: None,
                    meta: Some(meta),
                };
                async move {
                    self.open_linked_with_policy(caller, open_req, false, policy)
                        .await
                        .map(|(s, _)| s)
                }
            },
        ))
        .await;
        let mut made: Vec<RuntimeSession> = Vec::with_capacity(n);
        let mut open_err: Option<Error> = None;
        for res in open_results {
            match res {
                Ok(s) => made.push(s),
                Err(e) if open_err.is_none() => open_err = Some(e),
                Err(_) => {}
            }
        }
        if let Some(e) = open_err {
            self.discard_children(&made).await;
            return Err(e);
        }
        // Reporting to the thread's agent: the task header (so its answer wakes
        // that agent) and a bounded summary of the conversation so far.
        let base_text = if req.to_me_only {
            prompt.clone()
        } else {
            let context = self.context_block(caller).await;
            format!("{}\n\n{context}{prompt}", delegation::task_header(&c))
        };
        let prompt_results =
            futures_util::future::join_all(made.iter().zip(&req.targets).map(|(s, t)| {
                let text = match worktree_writers::DelegatedWorktreeRecord::from_session_meta(
                    s.meta.as_ref(),
                ) {
                    Some(wt) => format!(
                        "{}\n\n{base_text}",
                        worktree_writers::delegated_worktree_task_context(&wt)
                    ),
                    None => base_text.clone(),
                };
                let p = RuntimePromptReq {
                    text,
                    effort: t.effort.clone().filter(|e| !e.trim().is_empty()),
                    images: req.images.clone(),
                    // Narrower than the parent's: the child's first turn sets it.
                    access_mode: (mode != s.access_mode).then_some(mode),
                    ..RuntimePromptReq::default()
                };
                let sid = s.id.clone();
                async move { self.prompt_with(&sid, &p).await }
            }))
            .await;
        if let Some(Err(e)) = prompt_results.into_iter().find(Result::is_err) {
            self.discard_children(&made).await;
            return Err(e);
        }
        let out = futures_util::future::try_join_all(made.iter().map(|s| self.get(&s.id))).await?;
        if let Err(e) = self.notice(caller, &started_notice(&out, &prompt)).await {
            tracing::warn!(session = %caller, "could not note the asked threads: {e}");
        }
        Ok(out)
    }

    /// The recent conversation of thread `id` a delegated subagent gets
    /// (after T3 Code's bounded handoff, `handoffBudget.ts`): its last
    /// person / agent messages, newest kept, at most [`CONTEXT_MAX_CHARS`].
    async fn context_block(&self, id: &Id) -> String {
        let Ok(live) = self.live(id).await else {
            return String::new();
        };
        let st = live.lock();
        conversation_context(st.proj.items.values())
    }

    /// Remove children a failed ask already made (none has answered yet).
    async fn discard_children(&self, made: &[RuntimeSession]) {
        for s in made.iter().rev() {
            if let Some(wt) =
                worktree_writers::DelegatedWorktreeRecord::from_session_meta(s.meta.as_ref())
            {
                self.rollback_worktree_via_host(&wt).await;
            }
            if let Err(e) = self.delete(&s.id).await {
                tracing::warn!(session = %s.id, "could not remove an asked thread: {e}");
            }
        }
    }

    /// A child's turn ended: note it in the thread it came from, and hand an
    /// answer the parent's agent asked for back to that agent. `restarted` =
    /// a daemon restart cut the turn off (boot recovery reports it).
    #[allow(clippy::too_many_arguments)]
    async fn child_turn_ended(
        &self,
        child: RuntimeSession,
        of: ChildOf,
        turn: Id,
        status: TurnTerminalStatus,
        answer: String,
        asked: bool,
        restarted: bool,
    ) {
        let Ok(parent) = self.get(&of.id).await else {
            return;
        };
        // A closed parent gets nothing: its children outlive it (shown as
        // detached), their answers stay in their own threads.
        if parent.status == RuntimeSessionStatus::Closed {
            return;
        }
        let notice = if restarted {
            restart_notice(&child, &answer)
        } else {
            ended_notice(&child, status, &answer)
        };
        if let Err(e) = self.notice(&of.id, &notice).await {
            tracing::debug!(session = %of.id, "child notice skipped: {e}");
        }
        let quiet = !matches!(
            status,
            TurnTerminalStatus::Completed | TurnTerminalStatus::Failed
        ) && family::recently_stopped(&child.id);
        if of.by == ChildOpener::Agent && asked && !quiet {
            let text = if restarted {
                wake_text_how(&child, "was interrupted when Otto restarted", &answer)
            } else {
                wake_text(&child, status, &answer)
            };
            if let Err(e) = self.queue_wake(&of.id, &child.id, &turn, text).await {
                tracing::warn!(session = %of.id, child = %child.id, "could not queue a reply: {e}");
            }
        }
    }

    /// Boot recovery: each child whose turn the restart cut off (already
    /// settled `interrupted`) tells its parent once — the notice its card
    /// reads, and for an agent's own ask the reply queued like any other. A
    /// dormant parent is not respawned for it (`drain_queue`).
    pub(super) async fn report_restart_cut(&self, cut: Vec<(RuntimeSession, Id)>) {
        for (child, turn) in cut {
            let Some(of) = child.child_of() else {
                continue;
            };
            let items: Vec<TurnItem> = match self.inner.repo.entities(&child.id).await {
                Ok(rows) => rows
                    .into_iter()
                    .filter(|r| r.kind == K_ITEM)
                    .filter_map(|r| serde_json::from_value(r.payload).ok())
                    .collect(),
                Err(e) => {
                    tracing::warn!(session = %child.id, "could not read an interrupted child: {e}");
                    continue;
                }
            };
            let (answer, asked) = turn_reply(items.iter(), &turn, &of.id);
            self.child_turn_ended(
                child,
                of,
                turn,
                TurnTerminalStatus::Interrupted,
                answer,
                asked,
                true,
            )
            .await;
        }
    }

    /// Queue a child's answer for `parent`'s next idle moment: one entry per
    /// child (a newer turn's answer replaces the older one in place), never
    /// the same turn twice. Kicks the queue when the parent's agent runs and
    /// is idle; a dormant parent keeps it queued until it is revived.
    pub(super) async fn queue_wake(
        &self,
        parent: &Id,
        child: &Id,
        turn: &Id,
        text: String,
    ) -> Result<()> {
        let live = self.live(parent).await?;
        let key = WakeKey {
            child: child.clone(),
            turn: turn.clone(),
        };
        let parent_row = {
            let st = live.lock();
            let queued = st.proj.queue.iter().any(|q| q.wake.as_ref() == Some(&key));
            if st.session.status == RuntimeSessionStatus::Closed || queued {
                return Ok(());
            }
            st.session.clone()
        };
        // A reply to an agent is an agent-to-agent message: past the group's
        // cap it is held in the queue (kept, not sent) until the person sends it.
        let error = match self.admit_agent_prompt(&parent_row).await {
            Ok(()) => None,
            Err(_) => {
                let limit = self.inner.host.max_agent_hops().await;
                Some(loop_guard::paused_queued(limit))
            }
        };
        // Do not replace an answer (or overwrite the durable retry guard
        // of another message) while a queued delivery is in flight.
        let _prompt = live.prompt_lock.lock().await;
        let kick = {
            let mut st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed {
                return Ok(());
            }
            let at = st
                .proj
                .queue
                .iter()
                .position(|q| q.wake.as_ref().is_some_and(|w| &w.child == child));
            match at {
                Some(i) if st.proj.queue[i].wake.as_ref() == Some(&key) => return Ok(()),
                Some(i) => {
                    let q = &mut st.proj.queue[i];
                    q.req = Arc::new(RuntimePromptReq::of(&text));
                    q.wake = Some(key);
                    q.error = error.clone();
                }
                None => st.proj.queue.push(QueuedRecord {
                    id: new_id(),
                    created_at: Utc::now(),
                    req: Arc::new(RuntimePromptReq::of(&text)),
                    wake: Some(key),
                    error: error.clone(),
                    depends_on: Vec::new(),
                    submission_id: None,
                }),
            }
            emit_queue(&self.inner, &live, &mut st);
            error.is_none() && st.turn.is_none() && st.proc.is_some()
        };
        if kick {
            self.kick_queue(parent);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(provider: RuntimeProvider) -> RuntimeSession {
        RuntimeSession {
            title_auto: false,
            id: "kid".into(),
            workspace_id: "w".into(),
            provider,
            title: "Check the tests".into(),
            cwd: "/tmp".into(),
            model: None,
            effort: None,
            native_thread_id: None,
            status: RuntimeSessionStatus::Idle,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            created_by: "u".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            last_sequence: 0,
            parent_id: Some("root".into()),
            ui_control: None,
            background_tasks: Vec::new(),
            capabilities: Default::default(),
            meta: Some(child_meta(&"lead".into(), ChildOpener::Agent)),
            last_turn_status: None,
            last_error_class: None,
        }
    }

    #[test]
    fn child_meta_round_trips_through_the_session() {
        let s = session(RuntimeProvider::Codex);
        assert_eq!(
            s.child_of(),
            Some(ChildOf {
                id: "lead".into(),
                by: ChildOpener::Agent
            })
        );
        assert_eq!(s.meta.as_ref().unwrap()["child_of"]["by"], "agent");
    }

    #[test]
    fn notices_carry_a_marker_threads_can_read() {
        let a = session(RuntimeProvider::Codex);
        let mut b = session(RuntimeProvider::Gemini);
        b.id = "kid2".into();
        assert_eq!(
            started_notice(&[a.clone(), b], "  \nWhy does CI fail?\nmore"),
            "You asked Codex, Gemini: Why does CI fail? [otto-thread:kid,kid2:started]"
        );
        assert_eq!(
            ended_notice(
                &a,
                TurnTerminalStatus::Completed,
                "The flaky test.\nDetails"
            ),
            "Codex finished: The flaky test. [otto-thread:kid:finished]"
        );
        assert_eq!(
            ended_notice(&a, TurnTerminalStatus::Interrupted, ""),
            "Codex stopped [otto-thread:kid:stopped]"
        );
        assert_eq!(
            restart_notice(&a, "Half way.\nmore"),
            "Codex was interrupted when Otto restarted: Half way. [otto-thread:kid:stopped]"
        );
        assert_eq!(
            restart_notice(&a, ""),
            "Codex was interrupted when Otto restarted [otto-thread:kid:stopped]"
        );
        let long = "x".repeat(400);
        assert!(ended_notice(&a, TurnTerminalStatus::Failed, &long).contains("…"));
        assert_eq!(
            removed_notice(&session(RuntimeProvider::Claude), &a),
            "Claude removed Check the tests [otto-thread:kid:removed]"
        );
    }

    #[test]
    fn only_a_prompt_the_parent_sent_counts_as_asked() {
        let header = AgentRuntime::peer_header(&session(RuntimeProvider::Claude), "Opened by");
        // `peer_header` names the session it is given; here "kid".
        assert!(asked_by(&format!("{header}\n\nlook at x"), &"kid".into()));
        assert!(!asked_by(
            &format!("{header}\n\nlook at x"),
            &"other".into()
        ));
        assert!(!asked_by("look at x", &"kid".into()));
        // A delivered reply never counts: no chain of wakes up the group.
        let reply = wake_text(
            &session(RuntimeProvider::Codex),
            TurnTerminalStatus::Completed,
            "ok",
        );
        assert!(!asked_by(&reply, &"kid".into()));
    }

    #[test]
    fn a_turns_reply_is_its_own_top_level_text_in_order() {
        let header = AgentRuntime::peer_header(&session(RuntimeProvider::Claude), "Opened by");
        let at = |id: &str, turn: &str, ordinal: u32, kind: TurnItemKind| {
            let mut i = item(id.into(), TurnItemStatus::Completed, None, kind);
            i.turn_id = Some(turn.into());
            i.ordinal = ordinal;
            i
        };
        let said = |text: &str| TurnItemKind::AssistantMessage {
            message_id: "m".into(),
            text: text.into(),
            streaming: false,
        };
        let mut sub = at("t1:s", "t1", 4, said("a subagent's own words"));
        sub.parent_item_id = Some("card".into());
        let items = [
            at(
                "t1:user",
                "t1",
                1,
                TurnItemKind::UserMessage {
                    text: format!("{header}\n\nlook"),
                    attachments: Vec::new(),
                },
            ),
            at("t1:b", "t1", 3, said("second")),
            at("t1:a", "t1", 2, said("first")),
            at("t0:a", "t0", 0, said("an older turn")),
            sub,
        ];
        let (answer, asked) = turn_reply(items.iter(), &"t1".into(), &"kid".into());
        assert_eq!(answer, "first\n\nsecond");
        assert!(asked, "the framed prompt came from `kid`");
        let (_, asked) = turn_reply(items.iter(), &"t1".into(), &"other".into());
        assert!(!asked);
        assert_eq!(
            turn_reply(items.iter(), &"t9".into(), &"kid".into()),
            (String::new(), false)
        );
    }

    #[test]
    fn a_failed_turns_reply_carries_its_error() {
        let mut e = item(
            "t1:error".into(),
            TurnItemStatus::Failed,
            None,
            TurnItemKind::Error {
                failure: otto_core::agent_runtime::ProviderFailure {
                    class: "auth_required".into(),
                    message: "log in to Gemini first".into(),
                    code: None,
                    retryable: None,
                },
            },
        );
        e.turn_id = Some("t1".into());
        let (answer, _) = turn_reply([e].iter(), &"t1".into(), &"kid".into());
        assert_eq!(answer, "Error: log in to Gemini first");
    }

    #[test]
    fn the_wake_names_the_child_and_cuts_a_long_answer() {
        let s = session(RuntimeProvider::Codex);
        let t = wake_text(&s, TurnTerminalStatus::Completed, "All green.");
        assert!(t.starts_with(
            "[Reply from subagent \"Check the tests\" (codex, id kid): its turn finished."
        ));
        assert!(t.ends_with("All green."));
        let long = wake_text(
            &s,
            TurnTerminalStatus::Failed,
            &"y".repeat(WAKE_MAX_CHARS + 10),
        );
        assert!(long.contains("its turn failed"));
        assert!(long.contains("cut here"));
        assert!(wake_text(&s, TurnTerminalStatus::Completed, " ").ends_with("(no answer text)"));
    }

    #[test]
    fn a_subagent_keeps_the_openers_tools_and_its_account_only_on_the_same_cli() {
        let mut lead = session(RuntimeProvider::Claude);
        lead.meta = Some(serde_json::json!({
            "mcp_profiles": ["db"], "browser": true, "network_profile_id": "vpn",
            "account_id": "work", "personal_agent": "ops", "usage_surface": "ide",
        }));
        let mut meta = Some(child_meta(&lead.id, ChildOpener::Agent));
        inherit_tools(&lead, RuntimeProvider::Codex, &mut meta);
        let m = meta.unwrap();
        assert_eq!(m["mcp_profiles"], serde_json::json!(["db"]));
        assert_eq!(m["browser"], true);
        assert_eq!(m["network_profile_id"], "vpn");
        assert_eq!(m["usage_surface"], "ide");
        let mut worker = Some(serde_json::json!({"source": "thread_flow"}));
        inherit_tools(&lead, RuntimeProvider::Codex, &mut worker);
        assert!(worker.unwrap().get("usage_surface").is_none());
        assert!(m.get("account_id").is_none(), "another CLI's account");
        assert!(m.get("personal_agent").is_none());
        assert_eq!(m["child_of"]["id"], "kid");
        let mut same = Some(serde_json::json!({"account_id": "mine"}));
        inherit_tools(&lead, RuntimeProvider::Claude, &mut same);
        assert_eq!(
            same.unwrap()["account_id"],
            "mine",
            "the request's own pick wins"
        );
        let mut same = None;
        inherit_tools(&lead, RuntimeProvider::Claude, &mut same);
        assert_eq!(same.unwrap()["account_id"], "work");
    }

    #[test]
    fn custom_peers_do_not_inherit_the_builtin_account_for_the_same_driver() {
        for (provider, slug) in [
            (RuntimeProvider::Claude, "claudework"),
            (RuntimeProvider::Codex, "codexwork"),
        ] {
            let mut lead = session(provider);
            lead.meta = Some(serde_json::json!({
                "account_id": "work", "network_profile_id": "vpn",
            }));
            let mut meta = Some(child_meta_with_slug(
                &lead.id,
                ChildOpener::Agent,
                Some(slug),
            ));
            inherit_tools(&lead, provider, &mut meta);
            let child = meta.unwrap();
            assert_eq!(child[PROVIDER_SLUG_META_KEY], slug);
            assert_eq!(child["network_profile_id"], "vpn");
            assert_eq!(child.get("account_id"), None, "child provider {slug}");
        }
    }

    #[test]
    fn replies_waiting_together_wake_the_agent_once() {
        let rec = |id: &str, text: &str, wake: bool| QueuedRecord {
            id: id.into(),
            created_at: Utc::now(),
            req: Arc::new(RuntimePromptReq::of(text)),
            wake: wake.then(|| WakeKey {
                child: id.into(),
                turn: "t".into(),
            }),
            error: None,
            depends_on: Vec::new(),
            submission_id: None,
        };
        let mut q = vec![
            rec("a", "A said", true),
            rec("p", "person", false),
            rec("b", "B said", true),
        ];
        assert!(merge_queue(&mut q));
        assert_eq!(q.len(), 2);
        assert!(q[0].req.text.starts_with("2 subagents finished."));
        assert!(q[0].req.text.contains("A said") && q[0].req.text.contains("B said"));
        assert_eq!(q[1].id, "p");
        assert!(!merge_queue(&mut q), "one reply alone is left as it is");
    }

    #[test]
    fn a_delegated_task_gets_the_newest_conversation_that_fits() {
        assert_eq!(context_text(Vec::new()), "");
        let t = context_text(vec!["Person: old".into(), "Agent: new".into()]);
        assert!(t.contains("Person: old\n\nAgent: new"));
        assert!(t.ends_with("Your task:\n"));
        let long = "x".repeat(CONTEXT_MAX_CHARS + 50);
        let t = context_text(vec!["Person: dropped".into(), long]);
        assert!(!t.contains("dropped"));
        assert!(t.chars().count() < CONTEXT_MAX_CHARS + 200);
    }

    #[test]
    fn delegated_context_starts_after_the_latest_plain_boundary() {
        let user = |ordinal, text: &str| {
            let mut i = item(
                format!("u{ordinal}"),
                TurnItemStatus::Completed,
                None,
                TurnItemKind::UserMessage {
                    text: text.into(),
                    attachments: vec![],
                },
            );
            i.ordinal = ordinal;
            i
        };
        let mut cut = item(
            "clear".into(),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::SessionBoundary { handoff: None },
        );
        cut.ordinal = 2;
        let mut rejected = user(5, "not delivered");
        rejected.status = TurnItemStatus::Failed;
        let rows = [
            user(3, "[BUG-42] check again"),
            user(1, "old thread"),
            rejected,
            cut,
            user(4, "[Message from thread x]"),
        ];
        assert_eq!(
            conversation_context(rows.iter()),
            context_text(vec!["Person: [BUG-42] check again".into(),])
        );
    }

    #[test]
    fn access_never_widens() {
        assert!(
            access_rank(RuntimeAccessMode::FullAccess)
                > access_rank(RuntimeAccessMode::AutoAcceptEdits)
        );
        assert!(
            access_rank(RuntimeAccessMode::AutoAcceptEdits)
                > access_rank(RuntimeAccessMode::ApprovalRequired)
        );
    }

    #[test]
    fn perf_guard_one_line_utf8_parity() {
        let exact = "é".repeat(12);
        assert_eq!(one_line(&format!("\n  {exact}  \nnext"), 12), exact);
        let over = format!("{}xyz", "é".repeat(12));
        assert_eq!(one_line(&over, 12), format!("{exact}…"));
    }
}
