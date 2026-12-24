//! What a turn's silence means. While one of its tools or a client terminal
//! wait runs there is no limit: a build or a subagent takes the time it needs,
//! and a dead process ends the turn by itself. After
//! [`RuntimeConfig::stall_tool_after`] the thread says once what runs, with
//! Stop next to it, and the person decides. A turn with nothing open cannot be
//! waiting for anything but its model: after [`RuntimeConfig::stall_after`]
//! that connection is lost and the turn ends.

use otto_core::agent_runtime::TurnItem;

use super::*;

/// What the pump remembers about the running turn's open work.
#[derive(Default)]
pub(crate) struct Silence {
    /// Something of the turn ran when the pump last looked.
    busy: bool,
    told: Option<Told>,
}

struct Told {
    /// `None`: a client terminal wait, which can have no timeline row.
    tool: Option<Id>,
    notice: Id,
}

/// The pump recomputes its deadlines on every output chunk. Look at just
/// the open items, even after thousands of previous turns.
fn open_tools<'a>(st: &'a State, turn: &'a str) -> impl Iterator<Item = &'a TurnItem> {
    let open = st.proj.open_item_ids.iter();
    open.filter_map(|id| st.proj.items.get(id))
        .filter(move |i| {
            i.turn_id.as_deref() == Some(turn)
                && i.status.is_open()
                && matches!(
                    i.kind,
                    TurnItemKind::CommandExecution { .. }
                        | TurnItemKind::DynamicTool { .. }
                        | TurnItemKind::WebSearch { .. }
                        | TurnItemKind::FileChange { .. }
                        | TurnItemKind::Subagent { .. }
                )
        })
}

pub(super) fn has_running_tool(st: &State, turn_id: &str) -> bool {
    open_tools(st, turn_id).next().is_some()
}

/// Whether the running turn waits for work of its own.
pub(super) fn busy(st: &State) -> bool {
    let turn = st.turn.as_ref();
    turn.is_some_and(|t| t.client_terminal_waits > 0 || has_running_tool(st, &t.id))
}

/// The running turn, if its silence says anything: not while it waits on a
/// person, and never in a Thread Flow, where the run's lead decides about a
/// silent worker.
fn watched<'a>(st: &'a State, cfg: &RuntimeConfig) -> Option<&'a ActiveTurn> {
    let turn = st.turn.as_ref().filter(|t| !t.interrupting)?;
    let meta = st.session.meta.as_ref();
    let flow = meta.is_some_and(|m| m["source"] == "thread_flow");
    (!flow && !cfg.stall_after.is_zero() && !has_pending(st)).then_some(turn)
}

/// When the running turn counts as stalled, if it can.
pub(super) fn stall_deadline(st: &State, cfg: &RuntimeConfig) -> Option<Instant> {
    watched(st, cfg)?;
    let open = busy(st) || !st.session.background_tasks.is_empty();
    (!open).then(|| st.last_activity + cfg.stall_after)
}

pub(super) fn mark_stalled(st: &mut State, cfg: &RuntimeConfig, now: Instant) -> bool {
    let Some(due) = stall_deadline(st, cfg).filter(|due| *due <= now) else {
        return false;
    };
    let Some(turn) = st.turn.as_mut() else {
        return false;
    };
    turn.stalled_after = Some(due.duration_since(st.last_activity));
    true
}

/// When the thread has to say that a tool runs without output.
fn tell_deadline(st: &State, cfg: &RuntimeConfig) -> Option<Instant> {
    let turn = watched(st, cfg)?;
    (turn.silence.told.is_none() && busy(st)).then(|| st.last_activity + cfg.stall_tool_after)
}

/// The next moment the turn's silence matters.
pub(super) fn due(st: &State, cfg: &RuntimeConfig) -> Option<Instant> {
    stall_deadline(st, cfg).or_else(|| tell_deadline(st, cfg))
}

/// Follow the open work: a tool's end is progress, also when the provider
/// said nothing, and closes the notice about it.
pub(super) fn look(inner: &Inner, live: &Live, st: &mut State) {
    let busy = busy(st);
    let Some(turn) = st.turn.as_mut() else {
        return;
    };
    if std::mem::replace(&mut turn.silence.busy, busy) && !busy {
        st.last_activity = Instant::now();
    }
    let runs = |told: &Told| match &told.tool {
        Some(id) => (st.proj.items.get(id)).is_some_and(|i| i.status.is_open()),
        None => turn.client_terminal_waits > 0,
    };
    if turn.silence.told.as_ref().is_none_or(runs) {
        return;
    }
    let notice = turn.silence.told.take().map(|t| t.notice);
    if let Some(mut row) = notice.and_then(|id| st.proj.items.get(&id).cloned()) {
        row.status = TurnItemStatus::Completed;
        row.updated_at = Utc::now();
        upsert_item(inner, live, st, row);
    }
}

/// Say once that a tool has been silent for long. Nothing is ended.
pub(super) fn tell(inner: &Inner, live: &Live, st: &mut State, now: Instant) {
    if tell_deadline(st, &inner.config).is_none_or(|due| due > now) {
        return;
    }
    let Some(turn) = st.turn.as_ref().map(|t| t.id.clone()) else {
        return;
    };
    let tool = open_tools(st, &turn).min_by_key(|i| i.started_at);
    let quiet = now.duration_since(st.last_activity).as_secs() / 60;
    let ran = tool.and_then(|i| i.started_at).map_or(quiet, |at| {
        let ran = (Utc::now() - at).num_minutes();
        u64::try_from(ran).unwrap_or_default().max(quiet)
    });
    let mut name = tool.map_or("A terminal command".into(), name_of);
    mask::mask_str(&mut name, &st.secrets);
    let silent = if ran > quiet {
        format!("no output for {quiet} min")
    } else {
        "no output".into()
    };
    let tool = tool.map(|i| i.id.clone());
    let notice = format!("{turn}:quiet:{}", tool.as_deref().unwrap_or("terminal"));
    let mut row = item(
        notice.clone(),
        TurnItemStatus::Running,
        None,
        TurnItemKind::SystemNotice {
            message: format!("{name} has been running for {ran} min, {silent}."),
            task_settlement: None,
        },
    );
    row.turn_id = Some(turn);
    if let Some(turn) = st.turn.as_mut() {
        turn.silence.told = Some(Told { tool, notice });
    }
    upsert_item(inner, live, st, row);
}

fn name_of(tool: &TurnItem) -> String {
    const CHARS: usize = 80;
    let name = match &tool.kind {
        TurnItemKind::CommandExecution { input, .. } => input,
        TurnItemKind::DynamicTool { tool_name, .. } => tool.title.as_deref().unwrap_or(tool_name),
        TurnItemKind::Subagent { description, .. } => {
            description.as_deref().unwrap_or("A subagent")
        }
        TurnItemKind::WebSearch { .. } => "A web search",
        _ => "A file change",
    };
    let line = name.lines().next().unwrap_or_default().trim();
    let mut short: String = line.chars().take(CHARS).collect();
    if short.len() < name.trim().len() {
        short.push('…');
    }
    short
}
