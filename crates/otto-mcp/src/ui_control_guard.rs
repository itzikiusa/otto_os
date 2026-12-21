//! Agent UI control activity grouping, pre-focus pane intent reveal,
//! human text-selection navigation suspension, and one-shortcut reclaim of all
//! driven panes.
//!
//! Covers:
//! - **OT-24.16**: Group an agent’s UI actions into one readable activity trail
//! - **OT-24.17**: Reveal which pane an agent intends to control before switching focus
//! - **OT-24.18**: Suspend automated navigation during active human text selection
//! - **OT-24.19**: Offer a shortcut to reclaim control of every driven pane

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::outward::ui_commands;

// ===========================================================================
// OT-24.16 — Grouped readable activity trail for agent UI actions
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUiActionRecord {
    pub id: String,
    pub session_id: String,
    pub agent_name: String,
    pub turn_id: String,
    pub tool_name: String,
    pub target_pane: String,
    pub target_route: String,
    pub action_summary: String,
    pub decision: String, // "allowed" | "refused" | "suspended_human_selection" | "reclaimed_by_user"
    pub executed: bool,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUiActivityGroup {
    pub group_key: String,
    pub session_id: String,
    pub agent_name: String,
    pub turn_id: String,
    pub panes: Vec<String>,
    pub total_actions: usize,
    pub allowed_actions: usize,
    pub refused_actions: usize,
    pub headline: String,
    pub started_at: String,
    pub last_at: String,
    pub actions: Vec<AgentUiActionRecord>,
}

/// Group sequential agent UI actions by `(session_id, turn_id)` into one
/// readable activity trail summarizing panes touched, allowed actions, and
/// refused actions (zero execution).
pub fn group_agent_ui_actions(records: &[AgentUiActionRecord]) -> Vec<AgentUiActivityGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<AgentUiActionRecord>> = BTreeMap::new();

    for rec in records {
        let key = format!("{}:{}", rec.session_id, rec.turn_id);
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(rec.clone());
    }

    order
        .into_iter()
        .filter_map(|key| {
            let actions = grouped.remove(&key)?;
            let first = actions.first()?;
            let last = actions.last()?;
            let mut panes = BTreeSet::new();
            let mut allowed = 0usize;
            let mut refused = 0usize;
            for a in &actions {
                panes.insert(a.target_pane.clone());
                if a.executed && a.decision == "allowed" {
                    allowed += 1;
                } else {
                    refused += 1;
                }
            }
            let panes_vec: Vec<String> = panes.into_iter().collect();
            let pane_list = if panes_vec.is_empty() {
                "UI".to_string()
            } else {
                panes_vec.join(", ")
            };
            let headline = format!(
                "{} performed {} UI action(s) across {} ({allowed} allowed, {refused} refused)",
                first.agent_name,
                actions.len(),
                pane_list
            );
            Some(AgentUiActivityGroup {
                group_key: key,
                session_id: first.session_id.clone(),
                agent_name: first.agent_name.clone(),
                turn_id: first.turn_id.clone(),
                panes: panes_vec,
                total_actions: actions.len(),
                allowed_actions: allowed,
                refused_actions: refused,
                headline,
                started_at: first.timestamp.clone(),
                last_at: last.timestamp.clone(),
                actions,
            })
        })
        .collect()
}

// ===========================================================================
// OT-24.17 — Pre-focus pane intent reveal
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneFocusIntent {
    pub intent_id: String,
    pub session_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub target_pane: String,
    pub target_route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    pub action_summary: String,
    pub will_switch_focus: bool,
    pub decision: String, // "announced_allowed" | "refused_reclaimed" | "suspended_human_selection" | "refused_policy"
    pub executed: bool,
    pub reason: String,
    pub announced_at: String,
}

// ===========================================================================
// OT-24.18 — Suspend automated navigation during active human text selection
// ===========================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanSelectionState {
    pub has_active_selection: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_pane: Option<String>,
    pub selection_length: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

// ===========================================================================
// OT-24.19 — Driven pane registry & one-shortcut reclaim all
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivenPaneEntry {
    pub pane_key: String,
    pub session_id: String,
    pub agent_name: String,
    pub last_tool: String,
    pub target_route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    pub acquired_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimAllResult {
    pub reclaimed_count: usize,
    pub reclaimed_panes: Vec<String>,
    pub revoked_sessions: Vec<String>,
    pub actor: String,
    pub shortcut: String,
    pub reclaimed_at: String,
    pub summary: String,
}

const DEFAULT_OWNER_ID: &str = "default";

fn normalize_owner(owner_id: &str) -> &str {
    let trimmed = owner_id.trim();
    if trimmed.is_empty() {
        DEFAULT_OWNER_ID
    } else {
        trimmed
    }
}

#[derive(Debug, Default)]
struct OwnerUiControlState {
    selection: HumanSelectionState,
    /// Keyed by `(session_id, pane_key, placement)` so multiple sessions or
    /// placements (e.g. main vs side pane) NEVER overwrite earlier sessions (OT-24.19).
    driven_panes: BTreeMap<(String, String, String), DrivenPaneEntry>,
    /// Every session that has driven any pane since the last reclaim, so reclaim
    /// revokes ALL of them even after commands finish (OT-24.19).
    active_driven_sessions: BTreeSet<String>,
    /// Current active turn identity per session, synced by the host/runtime so
    /// allowed AND refused UI commands group under their real turn (OT-24.16).
    active_turns: BTreeMap<String, String>,
    /// Pre-focus intent currently announced and awaiting completion/refusal (OT-24.17).
    pending_intent: Option<PaneFocusIntent>,
    /// Sessions whose UI control has been reclaimed until explicitly re-granted
    /// (maps session_id -> timestamp of reclaim so a newer human grant clears it).
    reclaimed_sessions: BTreeMap<String, DateTime<Utc>>,
    trail: Vec<AgentUiActionRecord>,
}

#[derive(Debug, Default)]
struct UiControlState {
    owners: BTreeMap<String, OwnerUiControlState>,
    seq: u64,
}

impl UiControlState {
    fn owner_mut(&mut self, owner_id: &str) -> &mut OwnerUiControlState {
        self.owners
            .entry(normalize_owner(owner_id).to_string())
            .or_default()
    }

    fn owner(&self, owner_id: &str) -> Option<&OwnerUiControlState> {
        self.owners.get(normalize_owner(owner_id))
    }
}

/// Thread-safe coordinator for Agent UI control safety invariants
/// (OT-24.16, OT-24.17, OT-24.18, OT-24.19), strictly scoped per owner.
#[derive(Clone, Default)]
pub struct UiControlGuard {
    inner: Arc<Mutex<UiControlState>>,
}

impl UiControlGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_human_selection_for_owner(
        &self,
        owner_id: &str,
        has_active_selection: bool,
        selection_pane: Option<String>,
        selection_length: usize,
    ) -> HumanSelectionState {
        let state = HumanSelectionState {
            has_active_selection,
            selection_pane,
            selection_length,
            updated_at: Some(Utc::now().to_rfc3339()),
        };
        if let Ok(mut g) = self.inner.lock() {
            g.owner_mut(owner_id).selection = state.clone();
        }
        state
    }

    pub fn set_human_selection(
        &self,
        has_active_selection: bool,
        selection_pane: Option<String>,
        selection_length: usize,
    ) -> HumanSelectionState {
        self.set_human_selection_for_owner(
            DEFAULT_OWNER_ID,
            has_active_selection,
            selection_pane,
            selection_length,
        )
    }

    pub fn human_selection_for_owner(&self, owner_id: &str) -> HumanSelectionState {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.owner(owner_id).map(|o| o.selection.clone()))
            .unwrap_or_default()
    }

    pub fn human_selection(&self) -> HumanSelectionState {
        self.human_selection_for_owner(DEFAULT_OWNER_ID)
    }

    pub fn grant_session_for_owner(&self, owner_id: &str, session_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.owner_mut(owner_id).reclaimed_sessions.remove(session_id);
        }
    }

    pub fn grant_session(&self, session_id: &str) {
        self.grant_session_for_owner(DEFAULT_OWNER_ID, session_id);
    }

    /// Record the real active turn identity for `session_id` under `owner_id`
    /// so subsequent allowed and refused UI commands group under the real turn
    /// instead of collapsing into `"active-turn"` (OT-24.16).
    pub fn set_session_turn_for_owner(&self, owner_id: &str, session_id: &str, turn_id: &str) {
        let tid = turn_id.trim();
        if tid.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            g.owner_mut(owner_id)
                .active_turns
                .insert(session_id.to_string(), tid.to_string());
        }
    }

    pub fn set_session_turn(&self, session_id: &str, turn_id: &str) {
        self.set_session_turn_for_owner(DEFAULT_OWNER_ID, session_id, turn_id);
    }

    pub fn clear_session_turn_for_owner(&self, owner_id: &str, session_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(owner) = g.owners.get_mut(normalize_owner(owner_id)) {
                owner.active_turns.remove(session_id);
            }
        }
    }

    pub fn clear_session_turn(&self, session_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            for owner in g.owners.values_mut() {
                owner.active_turns.remove(session_id);
            }
        }
    }

    pub fn active_turn_for_session_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
    ) -> Option<String> {
        let g = self.inner.lock().ok()?;
        g.owner(owner_id)
            .and_then(|o| o.active_turns.get(session_id).cloned())
    }

    /// Reconcile a reclaimed session against the server-stored `granted_at`
    /// timestamp for a specific owner: if the user explicitly re-granted UI
    /// control strictly AFTER the reclaim, lift the reclaim hold; otherwise
    /// keep the session blocked (OT-24.19).
    pub fn sync_session_grant_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
        granted_at: Option<&str>,
    ) {
        let Some(ts) = granted_at.and_then(|s| DateTime::parse_from_rfc3339(s).ok()) else {
            return;
        };
        let granted_utc = ts.with_timezone(&Utc);
        if let Ok(mut g) = self.inner.lock() {
            if let Some(owner) = g.owners.get_mut(normalize_owner(owner_id)) {
                if let Some(reclaimed_at) = owner.reclaimed_sessions.get(session_id) {
                    if granted_utc > *reclaimed_at {
                        owner.reclaimed_sessions.remove(session_id);
                    }
                }
            }
        }
    }

    pub fn sync_session_grant(&self, session_id: &str, granted_at: Option<&str>) {
        self.sync_session_grant_for_owner(DEFAULT_OWNER_ID, session_id, granted_at);
    }

    /// Currently announced pre-focus pane intent for `owner_id`, visible BEFORE
    /// focus switches and cleared once completed or refused (OT-24.17).
    pub fn pending_intent_for_owner(&self, owner_id: &str) -> Option<PaneFocusIntent> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.owner(owner_id).and_then(|o| o.pending_intent.clone()))
    }

    pub fn pending_intent(&self) -> Option<PaneFocusIntent> {
        self.pending_intent_for_owner(DEFAULT_OWNER_ID)
    }

    /// Resolve the command target and session grant for a specific `owner_id`
    /// before announcing the intent for a governed UI call. The host finishes
    /// the intent after dispatching the command to the owner's window.
    pub fn begin_session_intent_for_owner(
        &self,
        owner_id: &str,
        sid: &str,
        calling_session: Option<&otto_core::domain::Session>,
        tool: &str,
        short: &str,
        arguments: &serde_json::Value,
    ) -> PaneFocusIntent {
        let ui_spec = ui_commands::by_tool(short);
        let (mut target_route, mut target_pane, placement) =
            ui_commands::resolve_command_target(short, arguments);
        // For `ui_focus { pane: "side" | "main" }`, enrich with the most recently
        // driven pane for that placement when available (OT-24.17).
        if ui_spec.is_some_and(|s| s.name == "focus") {
            let want_place = placement.as_deref().unwrap_or("side");
            if let Ok(g) = self.inner.lock() {
                if let Some(owner) = g.owner(owner_id) {
                    if let Some(prev) = owner
                        .driven_panes
                        .values()
                        .filter(|e| {
                            e.session_id == sid
                                && e.placement.as_deref().unwrap_or("side") == want_place
                        })
                        .max_by(|a, b| a.acquired_at.cmp(&b.acquired_at))
                    {
                        target_route = prev.target_route.clone();
                        target_pane = prev.pane_key.clone();
                    }
                }
            }
        }
        let switches_focus = ui_spec.is_some_and(|s| !matches!(s.risk, ui_commands::Risk::Read));
        let agent_label = calling_session
            .map(|s| {
                if s.title.trim().is_empty() {
                    format!("{:?}", s.provider)
                } else {
                    s.title.clone()
                }
            })
            .unwrap_or_else(|| "Agent".into());
        let turn_id = resolve_session_turn_id(
            self,
            owner_id,
            sid,
            calling_session,
            arguments.get("turn_id").and_then(serde_json::Value::as_str),
        );
        let action_summary = build_command_action_summary(
            ui_spec,
            short,
            arguments,
            &target_route,
            &target_pane,
            placement.as_deref(),
        );
        let granted_at = calling_session
            .and_then(|s| s.meta.pointer("/ui_control/granted_at"))
            .and_then(serde_json::Value::as_str);
        self.sync_session_grant_for_owner(owner_id, sid, granted_at);
        // OT-24.16..19: announce pre-focus pane intent BEFORE ui_bridge runs,
        // suspend automated navigation during active human text selection
        // (while keeping read-only actions available), and block reclaimed sessions.
        self.begin_pane_intent_resolved_for_owner(
            owner_id,
            sid,
            &agent_label,
            &turn_id,
            tool,
            &target_route,
            &target_pane,
            placement,
            &action_summary,
            switches_focus,
            true,
        )
    }

    /// Resolve the command target and session grant before announcing the
    /// intent for a governed UI call, automatically scoping to
    /// `calling_session.created_by` when available.
    pub fn begin_session_intent(
        &self,
        sid: &str,
        calling_session: Option<&otto_core::domain::Session>,
        tool: &str,
        short: &str,
        arguments: &serde_json::Value,
    ) -> PaneFocusIntent {
        let owner_id = calling_session
            .map(|s| s.created_by.as_str())
            .filter(|o| !o.trim().is_empty())
            .unwrap_or(DEFAULT_OWNER_ID);
        self.begin_session_intent_for_owner(owner_id, sid, calling_session, tool, short, arguments)
    }

    /// Announce and gate a live UI command for `owner_id` BEFORE the
    /// focus/navigation handler executes (OT-24.16..19). Publishes
    /// `pending_intent` when allowed so the target pane is visible before focus
    /// switches; caller MUST call [`Self::finish_pane_intent`] or
    /// [`Self::finish_pane_intent_for_owner`] once the handler completes or fails.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_pane_intent_resolved_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        target_pane: &str,
        placement: Option<String>,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        let intent = self.evaluate_pane_intent_resolved_for_owner(
            owner_id,
            session_id,
            agent_name,
            turn_id,
            tool_name,
            target_route,
            target_pane,
            placement,
            action_summary,
            switches_focus,
            policy_allowed,
        );
        if intent.executed {
            if let Ok(mut g) = self.inner.lock() {
                g.owner_mut(owner_id).pending_intent = Some(intent.clone());
            }
        }
        intent
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_pane_intent_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        let target_pane = ui_commands::pane_key(target_route);
        self.begin_pane_intent_resolved_for_owner(
            owner_id,
            session_id,
            agent_name,
            turn_id,
            tool_name,
            target_route,
            &target_pane,
            None,
            action_summary,
            switches_focus,
            policy_allowed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_pane_intent(
        &self,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        self.begin_pane_intent_for_owner(
            DEFAULT_OWNER_ID,
            session_id,
            agent_name,
            turn_id,
            tool_name,
            target_route,
            action_summary,
            switches_focus,
            policy_allowed,
        )
    }

    fn finish_owner_intent(
        owner: &mut OwnerUiControlState,
        intent_id: &str,
        ok: bool,
        final_decision: Option<&str>,
        error: Option<&str>,
    ) -> bool {
        let mut matched = false;
        if owner
            .pending_intent
            .as_ref()
            .is_some_and(|p| p.intent_id == intent_id)
        {
            owner.pending_intent = None;
            matched = true;
        }
        if let Some(rec) = owner.trail.iter_mut().rev().find(|r| r.id == intent_id) {
            rec.executed = ok;
            if let Some(dec) = final_decision {
                rec.decision = dec.to_string();
            } else if !ok {
                rec.decision = "refused".to_string();
            }
            if let Some(err) = error {
                if !err.is_empty() {
                    rec.action_summary = format!("{} ({err})", rec.action_summary);
                }
            }
            matched = true;
        }
        matched
    }

    pub fn finish_pane_intent_for_owner(
        &self,
        owner_id: &str,
        intent_id: &str,
        ok: bool,
        final_decision: Option<&str>,
        error: Option<&str>,
    ) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if let Some(owner) = g.owners.get_mut(normalize_owner(owner_id)) {
            Self::finish_owner_intent(owner, intent_id, ok, final_decision, error);
        }
    }

    /// Clear the pending pre-focus intent and record the command's real final
    /// outcome in the owning user's grouped activity trail (OT-24.16 & OT-24.17).
    pub fn finish_pane_intent(
        &self,
        intent_id: &str,
        ok: bool,
        final_decision: Option<&str>,
        error: Option<&str>,
    ) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        for owner in g.owners.values_mut() {
            if Self::finish_owner_intent(owner, intent_id, ok, final_decision, error) {
                break;
            }
        }
    }

    /// Prepare and evaluate an agent's intent to focus or drive a pane for
    /// `owner_id` BEFORE switching focus.
    ///
    /// Enforces:
    /// - **OT-24.17**: Resolves and reveals the exact `target_pane` before focus switches.
    /// - **OT-24.18**: Suspends/refuses automated navigation (`switches_focus = true`)
    ///   when `owner_id` has an active human text selection (`executed = false`).
    /// - **OT-24.19**: Refuses any action from a session whose driven panes were
    ///   reclaimed by `owner_id` (`executed = false`).
    /// - **OT-24.16**: Records both allowed and refused outcomes into `owner_id`'s grouped trail.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_pane_intent_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        let target_pane = ui_commands::pane_key(target_route);
        self.evaluate_pane_intent_resolved_for_owner(
            owner_id,
            session_id,
            agent_name,
            turn_id,
            tool_name,
            target_route,
            &target_pane,
            None,
            action_summary,
            switches_focus,
            policy_allowed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_pane_intent_resolved_for_owner(
        &self,
        owner_id: &str,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        target_pane: &str,
        placement: Option<String>,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        let target_pane = target_pane.to_string();
        let now = Utc::now().to_rfc3339();
        let Ok(mut g) = self.inner.lock() else {
            return PaneFocusIntent {
                intent_id: "intent-err".into(),
                session_id: session_id.into(),
                agent_name: agent_name.into(),
                tool_name: tool_name.into(),
                target_pane,
                target_route: target_route.into(),
                placement,
                action_summary: action_summary.into(),
                will_switch_focus: false,
                decision: "refused_policy".into(),
                executed: false,
                reason: "UI control guard unavailable".into(),
                announced_at: now,
            };
        };

        // OT-24.16: resolve real session turn identity strictly within `owner_id`
        // when the caller passed a placeholder `"active-turn"` or empty turn string.
        let effective_turn_id = {
            let trimmed = turn_id.trim();
            if !trimmed.is_empty() && trimmed != "active-turn" {
                trimmed.to_string()
            } else {
                g.owner(owner_id)
                    .and_then(|o| o.active_turns.get(session_id).cloned())
                    .unwrap_or_else(|| {
                        if trimmed.is_empty() {
                            "active-turn".to_string()
                        } else {
                            trimmed.to_string()
                        }
                    })
            }
        };

        g.seq += 1;
        let intent_id = format!("ui-intent-{}", g.seq);
        let owner = g.owner_mut(owner_id);

        let (decision, executed, will_switch, reason) = if !policy_allowed {
            (
                "refused_policy",
                false,
                false,
                format!("Policy refused UI tool '{tool_name}' on pane '{target_pane}'; focus unchanged."),
            )
        } else if owner.reclaimed_sessions.contains_key(session_id) {
            (
                "reclaimed_by_user",
                false,
                false,
                format!(
                    "Control of pane '{target_pane}' was reclaimed by the user; '{tool_name}' refused without execution."
                ),
            )
        } else if switches_focus && owner.selection.has_active_selection {
            (
                "suspended_human_selection",
                false,
                false,
                format!(
                    "Suspended automated navigation by '{tool_name}' to pane '{target_pane}' while user text selection ({} chars) is active.",
                    owner.selection.selection_length
                ),
            )
        } else {
            // Allowed: register `(session_id, pane_key, placement)` so multiple
            // sessions or placements never overwrite earlier sessions (OT-24.19).
            let placement_key = placement.clone().unwrap_or_default();
            owner.active_driven_sessions.insert(session_id.to_string());
            owner.driven_panes.insert(
                (session_id.to_string(), target_pane.clone(), placement_key),
                DrivenPaneEntry {
                    pane_key: target_pane.clone(),
                    session_id: session_id.to_string(),
                    agent_name: agent_name.to_string(),
                    last_tool: tool_name.to_string(),
                    target_route: target_route.to_string(),
                    placement: placement.clone(),
                    acquired_at: now.clone(),
                },
            );
            (
                "allowed",
                true,
                switches_focus,
                format!("{agent_name} intends to control pane '{target_pane}' via '{tool_name}'."),
            )
        };

        owner.trail.push(AgentUiActionRecord {
            id: intent_id.clone(),
            session_id: session_id.to_string(),
            agent_name: agent_name.to_string(),
            turn_id: effective_turn_id,
            tool_name: tool_name.to_string(),
            target_pane: target_pane.clone(),
            target_route: target_route.to_string(),
            action_summary: action_summary.to_string(),
            decision: decision.to_string(),
            executed,
            timestamp: now.clone(),
        });
        if owner.trail.len() > 500 {
            let drop_n = owner.trail.len() - 500;
            owner.trail.drain(0..drop_n);
        }

        PaneFocusIntent {
            intent_id,
            session_id: session_id.to_string(),
            agent_name: agent_name.to_string(),
            tool_name: tool_name.to_string(),
            target_pane,
            target_route: target_route.to_string(),
            placement,
            action_summary: action_summary.to_string(),
            will_switch_focus: will_switch,
            decision: decision.to_string(),
            executed,
            reason,
            announced_at: now,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_pane_intent(
        &self,
        session_id: &str,
        agent_name: &str,
        turn_id: &str,
        tool_name: &str,
        target_route: &str,
        action_summary: &str,
        switches_focus: bool,
        policy_allowed: bool,
    ) -> PaneFocusIntent {
        self.evaluate_pane_intent_for_owner(
            DEFAULT_OWNER_ID,
            session_id,
            agent_name,
            turn_id,
            tool_name,
            target_route,
            action_summary,
            switches_focus,
            policy_allowed,
        )
    }

    pub fn driven_panes_for_owner(&self, owner_id: &str) -> Vec<DrivenPaneEntry> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| {
                g.owner(owner_id)
                    .map(|o| o.driven_panes.values().cloned().collect())
            })
            .unwrap_or_default()
    }

    pub fn driven_panes(&self) -> Vec<DrivenPaneEntry> {
        self.driven_panes_for_owner(DEFAULT_OWNER_ID)
    }

    /// Reclaim control of every driven pane owned by `owner_id` in one atomic
    /// action without affecting any other owner's panes or sessions.
    pub fn reclaim_all_for_owner(&self, owner_id: &str, actor: &str) -> ReclaimAllResult {
        let now_dt = Utc::now();
        let now = now_dt.to_rfc3339();
        let Ok(mut g) = self.inner.lock() else {
            return ReclaimAllResult {
                reclaimed_count: 0,
                reclaimed_panes: Vec::new(),
                revoked_sessions: Vec::new(),
                actor: actor.to_string(),
                shortcut: "Cmd+Shift+Escape".into(),
                reclaimed_at: now,
                summary: "No panes reclaimed.".into(),
            };
        };
        let owner = g.owner_mut(owner_id);
        let count = owner.driven_panes.len();
        let mut panes_set = BTreeSet::new();
        let mut sessions = BTreeSet::new();
        for entry in owner.driven_panes.values() {
            panes_set.insert(entry.pane_key.clone());
            sessions.insert(entry.session_id.clone());
        }
        for sid in &owner.active_driven_sessions {
            sessions.insert(sid.clone());
        }
        if let Some(pending) = owner.pending_intent.take() {
            panes_set.insert(pending.target_pane);
            sessions.insert(pending.session_id);
        }
        for sid in &sessions {
            owner.reclaimed_sessions.insert(sid.clone(), now_dt);
        }
        owner.driven_panes.clear();
        owner.active_driven_sessions.clear();
        let panes: Vec<String> = panes_set.into_iter().collect();
        let sessions_vec: Vec<String> = sessions.into_iter().collect();
        let summary = if count == 0 && sessions_vec.is_empty() {
            "No agent-driven panes were active.".into()
        } else {
            format!(
                "Reclaimed control of {count} driven pane(s) ({}) from {} session(s).",
                panes.join(", "),
                sessions_vec.len()
            )
        };
        ReclaimAllResult {
            reclaimed_count: count,
            reclaimed_panes: panes,
            revoked_sessions: sessions_vec,
            actor: actor.to_string(),
            shortcut: "Cmd+Shift+Escape".into(),
            reclaimed_at: now,
            summary,
        }
    }

    /// Reclaim control of every currently driven pane in the default scope.
    pub fn reclaim_all(&self, actor: &str) -> ReclaimAllResult {
        self.reclaim_all_for_owner(DEFAULT_OWNER_ID, actor)
    }

    pub fn activity_trail_for_owner(&self, owner_id: &str) -> Vec<AgentUiActivityGroup> {
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        g.owner(owner_id)
            .map(|o| group_agent_ui_actions(&o.trail))
            .unwrap_or_default()
    }

    pub fn activity_trail(&self) -> Vec<AgentUiActivityGroup> {
        self.activity_trail_for_owner(DEFAULT_OWNER_ID)
    }
}

fn resolve_session_turn_id(
    guard: &UiControlGuard,
    owner_id: &str,
    sid: &str,
    calling_session: Option<&otto_core::domain::Session>,
    arg_turn_id: Option<&str>,
) -> String {
    if let Some(t) = arg_turn_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "active-turn")
    {
        return t.to_string();
    }
    if let Some(t) = guard.active_turn_for_session_for_owner(owner_id, sid) {
        return t;
    }
    if let Some(sess) = calling_session {
        for ptr in [
            "/active_turn_id",
            "/turn_id",
            "/current_turn_id",
            "/runtime/active_turn_id",
            "/runtime/turn_id",
        ] {
            if let Some(t) = sess
                .meta
                .pointer(ptr)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return t.to_string();
            }
        }
    }
    "active-turn".to_string()
}

fn build_command_action_summary(
    ui_spec: Option<&ui_commands::UiCommandSpec>,
    short: &str,
    arguments: &serde_json::Value,
    target_route: &str,
    target_pane: &str,
    placement: Option<&str>,
) -> String {
    if let Some(spec) = ui_spec {
        if spec.name == "open" {
            let dest = arguments
                .get("route")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    arguments
                        .get("module")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(target_pane);
            let place = placement.unwrap_or("side");
            return format!("Open {dest} in {place} pane ({target_route})");
        }
        if spec.name == "focus" {
            let place = placement.unwrap_or("side");
            return format!("Focus {place} pane ({target_pane})");
        }
        return spec.description.clone();
    }
    short.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_24_16_groups_agent_ui_actions_into_one_readable_trail() {
        let guard = UiControlGuard::new();
        let ok = guard.evaluate_pane_intent(
            "sess-1",
            "Claude Code",
            "turn-7",
            "otto.ui_git_status",
            "/git/status",
            "Inspect git status",
            true,
            true,
        );
        assert!(ok.executed);

        let denied = guard.evaluate_pane_intent(
            "sess-1",
            "Claude Code",
            "turn-7",
            "otto.ui_db_run_query",
            "/database/main",
            "Run SQL query",
            true,
            false,
        );
        assert!(!denied.executed);
        assert_eq!(denied.tool_name, "otto.ui_db_run_query");

        let groups = guard.activity_trail();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].total_actions, 2);
        assert_eq!(groups[0].allowed_actions, 1);
        assert_eq!(groups[0].refused_actions, 1);
        assert!(groups[0].headline.contains("Claude Code"));
        assert!(groups[0].headline.contains("1 allowed, 1 refused"));
    }

    #[test]
    fn ot_24_17_reveals_target_pane_before_switching_focus() {
        let guard = UiControlGuard::new();
        let intent = guard.evaluate_pane_intent(
            "sess-2",
            "Codex",
            "turn-1",
            "otto.ui_db_open",
            "/database/prod",
            "Open Database Explorer",
            true,
            true,
        );
        assert_eq!(intent.target_pane, "connections");
        assert!(intent.will_switch_focus);
        assert!(intent.reason.contains("connections"));

        let refused = guard.evaluate_pane_intent(
            "sess-2",
            "Codex",
            "turn-1",
            "otto.ui_db_drop",
            "/database/prod",
            "Drop table",
            true,
            false,
        );
        assert!(!refused.executed);
        assert!(!refused.will_switch_focus);
        assert_eq!(refused.tool_name, "otto.ui_db_drop");
    }

    #[test]
    fn ot_24_18_suspends_automated_navigation_during_human_text_selection() {
        let guard = UiControlGuard::new();
        guard.set_human_selection(true, Some("mcp".into()), 42);

        // Automated focus-switching navigation is suspended (zero execution)
        let suspended = guard.evaluate_pane_intent(
            "sess-3",
            "Claude Code",
            "turn-2",
            "otto.ui_navigate",
            "/git/diff",
            "Switch to Git diff",
            true,
            true,
        );
        assert!(!suspended.executed);
        assert!(!suspended.will_switch_focus);
        assert_eq!(suspended.decision, "suspended_human_selection");
        assert_eq!(suspended.tool_name, "otto.ui_navigate");

        // Non-focus-switching read remains allowed
        let read_ok = guard.evaluate_pane_intent(
            "sess-3",
            "Claude Code",
            "turn-2",
            "otto.ui_presence",
            "/mcp",
            "Check active pane",
            false,
            true,
        );
        assert!(read_ok.executed);
        assert_eq!(read_ok.decision, "allowed");
    }

    #[test]
    fn ot_24_19_reclaims_every_driven_pane_with_one_action() {
        let guard = UiControlGuard::new();
        guard.evaluate_pane_intent(
            "sess-a",
            "Agent A",
            "t-1",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        guard.evaluate_pane_intent(
            "sess-b",
            "Agent B",
            "t-1",
            "otto.ui_ide_open",
            "/ide",
            "Open IDE",
            true,
            true,
        );
        assert_eq!(guard.driven_panes().len(), 2);

        let res = guard.reclaim_all("human-user");
        assert_eq!(res.reclaimed_count, 2);
        assert_eq!(guard.driven_panes().len(), 0);

        // Subsequent agent attempt is refused without execution
        let blocked = guard.evaluate_pane_intent(
            "sess-a",
            "Agent A",
            "t-2",
            "otto.ui_git_open",
            "/git",
            "Refocus Git",
            true,
            true,
        );
        assert!(!blocked.executed);
        assert_eq!(blocked.decision, "reclaimed_by_user");
        assert_eq!(blocked.tool_name, "otto.ui_git_open");
    }

    #[test]
    fn ot_24_17_18_19_pending_intent_selection_resume_and_regrant_lifecycle() {
        let guard = UiControlGuard::new();

        // 1. Pre-focus intent is published BEFORE focus switch completes and cleared after.
        let started = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-1",
            "otto.ui_git_open",
            "/git/status",
            "Open Git",
            true,
            true,
        );
        assert!(started.executed);
        let visible = guard
            .pending_intent()
            .expect("pending intent must be visible before switch");
        assert_eq!(visible.target_pane, "git");
        assert_eq!(visible.intent_id, started.intent_id);
        guard.finish_pane_intent(&started.intent_id, true, Some("allowed"), None);
        assert!(guard.pending_intent().is_none());

        // 2. Active text selection suspends navigation, keeps read-only working, resumes on clear.
        guard.set_human_selection(true, Some("ide".into()), 24);
        let nav_blocked = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-1",
            "otto.ui_git_open",
            "/git",
            "Navigate to Git",
            true,
            true,
        );
        assert!(!nav_blocked.executed);
        assert_eq!(nav_blocked.decision, "suspended_human_selection");
        assert!(guard.pending_intent().is_none());

        let read_ok = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-1",
            "otto.ui_git_status",
            "/git/status",
            "Read git status",
            false,
            true,
        );
        assert!(read_ok.executed);
        guard.finish_pane_intent(&read_ok.intent_id, true, Some("allowed"), None);

        // Clear selection -> navigation resumes cleanly.
        guard.set_human_selection(false, None, 0);
        let nav_resumed = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-1",
            "otto.ui_git_open",
            "/git",
            "Navigate to Git",
            true,
            true,
        );
        assert!(nav_resumed.executed);
        guard.finish_pane_intent(&nav_resumed.intent_id, true, Some("allowed"), None);

        // 3. Reclaim revokes until a newer human grant arrives.
        let reclaimed = guard.reclaim_all("alice");
        assert_eq!(reclaimed.reclaimed_count, 1);
        // An older grant timestamp must NOT lift reclaim.
        guard.sync_session_grant("sess-1", Some("2020-01-01T00:00:00Z"));
        let still_blocked = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-2",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        assert!(!still_blocked.executed);
        // A newer human grant timestamp lifts reclaim cleanly.
        let future = (Utc::now() + chrono::Duration::seconds(5)).to_rfc3339();
        guard.sync_session_grant("sess-1", Some(&future));
        let regranted = guard.begin_pane_intent(
            "sess-1",
            "Claude",
            "turn-2",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        assert!(regranted.executed);
        guard.finish_pane_intent(&regranted.intent_id, true, Some("allowed"), None);
    }

    #[test]
    fn ot_24_18_19_selection_driven_panes_reclaim_and_regrant_are_isolated_per_owner() {
        let guard = UiControlGuard::new();

        // Owner A sets active text selection — must suspend ONLY Owner A's navigation, not Owner B's.
        guard.set_human_selection_for_owner("alice", true, Some("mcp".into()), 30);
        assert!(
            guard
                .human_selection_for_owner("alice")
                .has_active_selection
        );
        assert!(!guard.human_selection_for_owner("bob").has_active_selection);

        let alice_blocked = guard.begin_pane_intent_for_owner(
            "alice",
            "sess-alice",
            "Alice Agent",
            "turn-1",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        assert!(!alice_blocked.executed);
        assert_eq!(alice_blocked.decision, "suspended_human_selection");

        let bob_allowed = guard.begin_pane_intent_for_owner(
            "bob",
            "sess-bob",
            "Bob Agent",
            "turn-1",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        assert!(bob_allowed.executed);
        assert_eq!(guard.driven_panes_for_owner("bob").len(), 1);
        assert!(guard.driven_panes_for_owner("alice").is_empty());
        assert!(guard.pending_intent_for_owner("bob").is_some());
        assert!(guard.pending_intent_for_owner("alice").is_none());
        guard.finish_pane_intent_for_owner(
            "bob",
            &bob_allowed.intent_id,
            true,
            Some("allowed"),
            None,
        );

        // Clear Alice's selection and drive a pane for Alice.
        guard.set_human_selection_for_owner("alice", false, None, 0);
        let alice_ok = guard.begin_pane_intent_for_owner(
            "alice",
            "sess-alice",
            "Alice Agent",
            "turn-2",
            "otto.ui_ide_open",
            "/ide",
            "Open IDE",
            true,
            true,
        );
        assert!(alice_ok.executed);
        guard.finish_pane_intent_for_owner(
            "alice",
            &alice_ok.intent_id,
            true,
            Some("allowed"),
            None,
        );

        // Alice reclaims all — revokes ONLY Alice's panes & sessions, leaving Bob untouched.
        let reclaimed = guard.reclaim_all_for_owner("alice", "alice");
        assert_eq!(reclaimed.reclaimed_count, 1);
        assert_eq!(reclaimed.revoked_sessions, vec!["sess-alice".to_string()]);
        assert!(guard.driven_panes_for_owner("alice").is_empty());
        assert_eq!(guard.driven_panes_for_owner("bob").len(), 1);

        // Bob can still navigate; Alice stays blocked until explicitly re-granted after reclaim.
        let bob_again = guard.evaluate_pane_intent_for_owner(
            "bob",
            "sess-bob",
            "Bob Agent",
            "turn-2",
            "otto.ui_git_open",
            "/git",
            "Open Git",
            true,
            true,
        );
        assert!(bob_again.executed);

        let alice_still_blocked = guard.evaluate_pane_intent_for_owner(
            "alice",
            "sess-alice",
            "Alice Agent",
            "turn-3",
            "otto.ui_ide_open",
            "/ide",
            "Open IDE",
            true,
            true,
        );
        assert!(!alice_still_blocked.executed);
        assert_eq!(alice_still_blocked.decision, "reclaimed_by_user");

        // Explicit re-grant for Alice lifts ONLY Alice's hold; trails remain isolated per owner.
        let future = (Utc::now() + chrono::Duration::seconds(5)).to_rfc3339();
        guard.sync_session_grant_for_owner("alice", "sess-alice", Some(&future));
        let alice_regranted = guard.evaluate_pane_intent_for_owner(
            "alice",
            "sess-alice",
            "Alice Agent",
            "turn-4",
            "otto.ui_ide_open",
            "/ide",
            "Open IDE",
            true,
            true,
        );
        assert!(alice_regranted.executed);
        assert!(guard
            .activity_trail_for_owner("alice")
            .iter()
            .all(|g| g.session_id == "sess-alice"));
        assert!(guard
            .activity_trail_for_owner("bob")
            .iter()
            .all(|g| g.session_id == "sess-bob"));
    }

    fn test_session(
        id: &str,
        owner: &str,
        title: &str,
        meta: serde_json::Value,
    ) -> otto_core::domain::Session {
        let now = Utc::now();
        otto_core::domain::Session {
            id: id.into(),
            workspace_id: "ws-1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: title.into(),
            status: otto_core::domain::SessionStatus::Working,
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: owner.into(),
            created_at: now,
            last_active_at: now,
            archived: false,
            meta,
        }
    }

    /// OT-24.16 (post-R2): Two turns of the same session calling registered
    /// UI commands (whose arguments carry NO `turn_id`) and hitting policy
    /// refusals must produce TWO separate activity groups, not merge into `"active-turn"`.
    #[test]
    fn ot_24_16_two_turns_through_registered_calls_and_refusals_stay_separate() {
        let guard = UiControlGuard::new();
        let sess = test_session("sess-multi-turn", "alice", "Claude", serde_json::json!({}));

        // Turn 1: registered `ui_open` (no turn_id in arguments) + policy refusal
        guard.set_session_turn_for_owner("alice", "sess-multi-turn", "turn-101");
        let t1_open = guard.begin_session_intent_for_owner(
            "alice",
            "sess-multi-turn",
            Some(&sess),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "module": "database", "placement": "side" }),
        );
        assert!(t1_open.executed);
        guard.finish_pane_intent_for_owner(
            "alice",
            &t1_open.intent_id,
            true,
            Some("allowed"),
            None,
        );
        // Simulate mcp_outward deny_audit passing placeholder `"active-turn"`
        let t1_refused = guard.evaluate_pane_intent_for_owner(
            "alice",
            "sess-multi-turn",
            "Claude",
            "active-turn",
            "otto.ui_db_export",
            "database",
            "Policy denied export",
            true,
            false,
        );
        assert!(!t1_refused.executed);

        // Turn 2: same session, new turn identity, registered `ui_open` + refusal
        guard.set_session_turn_for_owner("alice", "sess-multi-turn", "turn-102");
        let t2_open = guard.begin_session_intent_for_owner(
            "alice",
            "sess-multi-turn",
            Some(&sess),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "module": "git", "placement": "side" }),
        );
        assert!(t2_open.executed);
        guard.finish_pane_intent_for_owner(
            "alice",
            &t2_open.intent_id,
            true,
            Some("allowed"),
            None,
        );
        let t2_refused = guard.evaluate_pane_intent_for_owner(
            "alice",
            "sess-multi-turn",
            "Claude",
            "active-turn",
            "otto.ui_db_export",
            "database",
            "Policy denied export in turn 2",
            true,
            false,
        );
        assert!(!t2_refused.executed);

        let groups = guard.activity_trail_for_owner("alice");
        assert_eq!(groups.len(), 2, "two turns must NOT merge: {groups:?}");
        assert_eq!(groups[0].turn_id, "turn-101");
        assert_eq!(groups[0].total_actions, 2);
        assert_eq!(groups[0].allowed_actions, 1);
        assert_eq!(groups[0].refused_actions, 1);
        assert_eq!(groups[1].turn_id, "turn-102");
        assert_eq!(groups[1].total_actions, 2);
        assert_eq!(groups[1].allowed_actions, 1);
        assert_eq!(groups[1].refused_actions, 1);

        // Owner isolation: clearing Alice's turn must NEVER inherit Bob's turn for the same session key.
        guard.set_session_turn_for_owner("bob", "sess-multi-turn", "bob-turn-999");
        guard.clear_session_turn_for_owner("alice", "sess-multi-turn");
        assert_eq!(
            guard.active_turn_for_session_for_owner("alice", "sess-multi-turn"),
            None
        );
        assert_eq!(
            guard
                .active_turn_for_session_for_owner("bob", "sess-multi-turn")
                .as_deref(),
            Some("bob-turn-999")
        );
        let alice_after_clear = guard.evaluate_pane_intent_for_owner(
            "alice",
            "sess-multi-turn",
            "Claude",
            "active-turn",
            "otto.ui_db_export",
            "database",
            "Refused after turn cleared",
            true,
            false,
        );
        assert!(!alice_after_clear.executed);
        let alice_groups = guard.activity_trail_for_owner("alice");
        assert!(
            alice_groups.iter().all(|g| g.turn_id != "bob-turn-999"),
            "Alice's trail must never inherit Bob's turn_id: {alice_groups:?}"
        );
    }

    /// OT-24.17 (post-R2): `ui_open` for `database` and `ui_focus` must resolve
    /// the real destination from arguments (never `"agents"`), publish the
    /// pending intent BEFORE dispatch, and clear it cleanly on refusal/completion.
    #[test]
    fn ot_24_17_ui_open_and_focus_resolve_destination_from_arguments_and_clear_on_refusal() {
        let guard = UiControlGuard::new();
        let sess = test_session("sess-open", "alice", "Claude", serde_json::json!({}));

        let open_intent = guard.begin_session_intent_for_owner(
            "alice",
            "sess-open",
            Some(&sess),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "route": "database", "placement": "side" }),
        );
        assert!(open_intent.executed);
        assert_eq!(open_intent.target_route, "/database");
        assert_eq!(open_intent.target_pane, "connections");
        assert_ne!(open_intent.target_pane, "agents");
        assert_eq!(open_intent.placement.as_deref(), Some("side"));
        assert!(open_intent.action_summary.contains("database"));

        // Visible BEFORE navigation completes
        let pending = guard
            .pending_intent_for_owner("alice")
            .expect("pending intent must be visible before navigation");
        assert_eq!(pending.target_route, "/database");
        assert_eq!(pending.target_pane, "connections");

        // Cleared on refusal/failure
        guard.finish_pane_intent_for_owner(
            "alice",
            &open_intent.intent_id,
            false,
            Some("cancelled_by_user"),
            Some("User declined navigation"),
        );
        assert!(guard.pending_intent_for_owner("alice").is_none());

        // `ui_focus` also resolves placement rather than `"agents"`
        let focus_intent = guard.begin_session_intent_for_owner(
            "alice",
            "sess-open",
            Some(&sess),
            "otto.ui_focus",
            "ui_focus",
            &serde_json::json!({ "pane": "main" }),
        );
        assert_eq!(focus_intent.target_pane, "main");
        assert_ne!(focus_intent.target_pane, "agents");
        guard.finish_pane_intent_for_owner(
            "alice",
            &focus_intent.intent_id,
            true,
            Some("allowed"),
            None,
        );
    }

    /// OT-24.19 (post-R2 BLOCKER): Session A opens a main pane and Session B
    /// opens a side pane via `ui_open` (even targeting the same or different
    /// modules). Neither entry overwrites the other; after both finish, reclaim
    /// from an idle window revokes BOTH A and B and blocks retries from BOTH.
    #[test]
    fn ot_24_19_two_sessions_using_ui_open_both_revoked_and_blocked_on_reclaim() {
        let guard = UiControlGuard::new();
        let sess_a = test_session("sess-a", "alice", "Agent A", serde_json::json!({}));
        let sess_b = test_session("sess-b", "alice", "Agent B", serde_json::json!({}));

        // Session A opens database in main pane and finishes
        let intent_a = guard.begin_session_intent_for_owner(
            "alice",
            "sess-a",
            Some(&sess_a),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "route": "database", "placement": "main" }),
        );
        assert!(intent_a.executed);
        guard.finish_pane_intent_for_owner(
            "alice",
            &intent_a.intent_id,
            true,
            Some("allowed"),
            None,
        );

        // Session B opens database (or git) in side pane and finishes
        let intent_b = guard.begin_session_intent_for_owner(
            "alice",
            "sess-b",
            Some(&sess_b),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "route": "database", "placement": "side" }),
        );
        assert!(intent_b.executed);
        guard.finish_pane_intent_for_owner(
            "alice",
            &intent_b.intent_id,
            true,
            Some("allowed"),
            None,
        );

        // BOTH sessions must still be tracked in driven_panes (no overwrite!)
        let driven = guard.driven_panes_for_owner("alice");
        assert_eq!(
            driven.len(),
            2,
            "both sessions must remain tracked: {driven:?}"
        );
        assert!(driven
            .iter()
            .any(|d| d.session_id == "sess-a" && d.placement.as_deref() == Some("main")));
        assert!(driven
            .iter()
            .any(|d| d.session_id == "sess-b" && d.placement.as_deref() == Some("side")));

        // Reclaim from a third idle window (no pending intent)
        let reclaimed = guard.reclaim_all_for_owner("alice", "alice");
        assert_eq!(reclaimed.reclaimed_count, 2);
        assert_eq!(
            reclaimed.revoked_sessions,
            vec!["sess-a".to_string(), "sess-b".to_string()],
            "reclaim must return BOTH A and B: {reclaimed:?}"
        );
        assert!(guard.driven_panes_for_owner("alice").is_empty());

        // Retries by BOTH session A and session B must be refused without execution
        let retry_a = guard.begin_session_intent_for_owner(
            "alice",
            "sess-a",
            Some(&sess_a),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "module": "git", "placement": "main" }),
        );
        assert!(!retry_a.executed);
        assert_eq!(retry_a.decision, "reclaimed_by_user");

        let retry_b = guard.begin_session_intent_for_owner(
            "alice",
            "sess-b",
            Some(&sess_b),
            "otto.ui_open",
            "ui_open",
            &serde_json::json!({ "module": "ide", "placement": "side" }),
        );
        assert!(!retry_b.executed);
        assert_eq!(retry_b.decision, "reclaimed_by_user");
    }
}
