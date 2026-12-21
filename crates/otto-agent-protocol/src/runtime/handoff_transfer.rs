//! Account-isolated handoff previews, labeled history export, and resumed
//! conversation account-lineage tracing (OT-04.04, OT-04.08, OT-04.24).
//!
//! Builds directly on [`super::handoff`] so every preview, export, and lineage
//! trace preserves strict isolation between named subscription accounts and
//! handles unavailable providers without leaking credentials or history across
//! profiles.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use otto_core::agent_runtime::{
    AttachmentKind, PlanArtifact, TurnItem, TurnItemKind, TurnItemStatus,
};
use serde::{Deserialize, Serialize};

use super::handoff::{
    self, BlockedImageReattach, DestinationTarget, HandoffBudgetReport, HandoffOptions,
    OmittedTurnPreview, PinnedDecision, ReattachedImageRef, TokenizerEstimate, TurnImageRef,
};
use super::reopen::RECOVERY_PREFIX;

/// Identity of an isolated provider account participating in a handoff,
/// export, or lineage trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIdentity {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_home: Option<String>,
    #[serde(default = "default_true")]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

fn default_true() -> bool {
    true
}

impl AccountIdentity {
    pub fn available_account(
        provider: impl Into<String>,
        account_id: Option<String>,
        label: impl Into<String>,
        profile_home: Option<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            account_id,
            label: label.into(),
            profile_home,
            available: true,
            unavailable_reason: None,
        }
    }

    pub fn unavailable_provider(
        provider: impl Into<String>,
        label: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            account_id: None,
            label: label.into(),
            profile_home: None,
            available: false,
            unavailable_reason: Some(reason.into()),
        }
    }

    /// Canonical key ensuring two accounts under the same provider stay distinct.
    pub fn isolation_key(&self) -> String {
        match self.account_id.as_deref() {
            Some(id) if !id.trim().is_empty() => format!("{}::{}", self.provider, id.trim()),
            _ => format!("{}::default", self.provider),
        }
    }

    /// Human-readable display tag (`"Claude (Work · acct-work)"` or `"Codex (Default)"`).
    pub fn display_tag(&self) -> String {
        match self.account_id.as_deref() {
            Some(id) if !id.trim().is_empty() => {
                format!("{} ({} · {})", self.provider, self.label, id.trim())
            }
            _ => format!("{} ({})", self.provider, self.label),
        }
    }
}

/// Request to preview exactly what a destination account will receive in a
/// handoff without mutating either account's history (OT-04.04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHandoffPreviewRequest {
    pub source_account: AccountIdentity,
    pub destination_account: AccountIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_model: Option<String>,
    #[serde(default)]
    pub incoming_prompt: String,
    #[serde(default)]
    pub pinned_decisions: Vec<PinnedDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_numbers: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reattach_image_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_supports_vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_handoff_tokens_override: Option<usize>,
}

/// Complete, read-only preview of what the destination account will receive
/// when switching or handing off a conversation (OT-04.04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHandoffPreview {
    pub source_account: AccountIdentity,
    pub destination_account: AccountIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_model: Option<String>,
    pub can_transfer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// True when source and destination resolve to distinct isolated homes/accounts.
    pub accounts_distinct: bool,
    /// Rendered handoff payload that will be prepended to the first prompt on
    /// the destination account (empty when transfer is blocked or paused).
    pub payload_text: String,
    pub tokenizer_estimate: TokenizerEstimate,
    pub budget_report: HandoffBudgetReport,
    pub available_images: Vec<TurnImageRef>,
    pub reattached_images: Vec<ReattachedImageRef>,
    pub blocked_image_reattachments: Vec<BlockedImageReattach>,
    pub excluded_turn_previews: Vec<OmittedTurnPreview>,
    pub omitted_turn_previews: Vec<OmittedTurnPreview>,
    pub isolation_notice: String,
}

/// Build a non-mutating preview of what `req.destination_account` will receive
/// from the conversation `items` / `plans` (OT-04.04).
pub fn preview_account_handoff<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    plans: impl Iterator<Item = &'a PlanArtifact>,
    req: &AccountHandoffPreviewRequest,
) -> AccountHandoffPreview {
    let dest_tok = handoff::resolve_destination_tokenizer(
        &req.destination_account.provider,
        req.destination_model.as_deref(),
    );
    let mut target = DestinationTarget::new(
        req.destination_account.provider.clone(),
        req.destination_model.clone(),
    );
    target.incoming_prompt_tokens =
        handoff::estimate_tokens_with_tokenizer(&req.incoming_prompt, dest_tok);
    target.max_handoff_tokens_override = req.max_handoff_tokens_override;

    let opts = HandoffOptions {
        destination: target,
        pinned_decisions: req.pinned_decisions.clone(),
        extract_inline_pins: true,
        max_pinned_tokens: None,
        overflow_policy: handoff::PinnedOverflowPolicy::PauseOnOverflow,
        excluded_turn_numbers: req.excluded_turn_numbers.clone(),
        excluded_turn_ids: req.excluded_turn_ids.clone(),
        reattach_image_ids: req.reattach_image_ids.clone(),
        target_supports_vision: req.target_supports_vision,
    };

    let plan = handoff::build_with_options(
        items,
        plans,
        &req.source_account.provider,
        &req.source_account.display_tag(),
        &req.destination_account.provider,
        &opts,
    );

    preview_from_plan(
        req.source_account.clone(),
        req.destination_account.clone(),
        req.destination_model.clone(),
        plan,
    )
}

/// Assemble an [`AccountHandoffPreview`] directly from a [`handoff::HandoffPlan`]
/// produced by the live send planner so preview and send share the exact same
/// options, sender label, budget, exclusions, and image selections (OT-04.04).
pub fn preview_from_plan(
    source_account: AccountIdentity,
    destination_account: AccountIdentity,
    destination_model: Option<String>,
    plan: handoff::HandoffPlan,
) -> AccountHandoffPreview {
    let accounts_distinct = source_account.isolation_key() != destination_account.isolation_key();

    let (can_transfer, blocked_reason, payload_text) = if !destination_account.available {
        let why = destination_account
            .unavailable_reason
            .clone()
            .unwrap_or_else(|| {
                format!(
                    "Destination provider '{}' is currently unavailable.",
                    destination_account.display_tag()
                )
            });
        (false, Some(why), String::new())
    } else if let Some(reason) = plan.pause_reason() {
        (false, Some(reason), String::new())
    } else {
        (true, None, plan.handoff.text.clone())
    };

    let tokenizer_estimate = handoff::estimate_tokens_for_destination(
        &payload_text,
        &destination_account.provider,
        destination_model.as_deref(),
    );

    let isolation_notice = if accounts_distinct {
        format!(
            "History stays isolated: {} receives only the budgeted handoff excerpt; {} keeps its native history intact.",
            destination_account.display_tag(),
            source_account.display_tag()
        )
    } else {
        format!(
            "Same account handoff within {} (fresh context).",
            source_account.display_tag()
        )
    };

    AccountHandoffPreview {
        source_account,
        destination_account,
        destination_model,
        can_transfer,
        blocked_reason,
        accounts_distinct,
        payload_text,
        tokenizer_estimate,
        available_images: plan.report.available_images.clone(),
        reattached_images: plan.report.reattached_images.clone(),
        blocked_image_reattachments: plan.report.blocked_image_reattachments.clone(),
        excluded_turn_previews: plan.report.excluded_turn_previews.clone(),
        omitted_turn_previews: plan.report.omitted_turn_previews.clone(),
        budget_report: plan.report,
        isolation_notice,
    }
}

/// Account-change marker emitted inside an exported conversation (OT-04.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedAccountLabel {
    pub boundary_item_id: String,
    pub ordinal: u32,
    pub from_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_account_id: Option<String>,
    pub from_account_label: String,
    pub to_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_account_id: Option<String>,
    pub to_account_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_model: Option<String>,
    pub kind: AccountHopKind,
    pub label_text: String,
}

/// One exported turn entry attributed to its exact isolated account (OT-04.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedTurnRecord {
    pub turn_number: u32,
    pub turn_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub account_label: String,
    pub user_messages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_message: Option<String>,
    pub image_count: u32,
    pub files_changed: Vec<String>,
}

/// Exported conversation history carrying explicit account-change labels and
/// per-account isolation boundaries (OT-04.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedConversationHistory {
    pub session_id: String,
    pub initial_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_account_id: Option<String>,
    pub initial_account_label: String,
    pub account_changes: Vec<ExportedAccountLabel>,
    pub turns: Vec<ExportedTurnRecord>,
    /// Distinct accounts that participated, mapped `isolation_key -> turn_count`.
    pub turns_by_account: BTreeMap<String, u32>,
    pub markdown: String,
}

fn resolve_account_label(
    provider: &str,
    account_id: Option<&str>,
    account_labels: &HashMap<String, String>,
) -> String {
    if let Some(id) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(lbl) = account_labels.get(id) {
            return format!("{provider} ({lbl} · {id})");
        }
        return format!("{provider} ({id})");
    }
    format!("{provider} (Default CLI)")
}

fn isolation_key_parts(provider: &str, account_id: Option<&str>) -> String {
    match account_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("{provider}::{id}"),
        None => format!("{provider}::default"),
    }
}

/// Kind of transition recorded in a conversation's account lineage (OT-04.08, OT-04.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountHopKind {
    AccountSwitch,
    ProviderSwitch,
    ProviderAndAccountSwitch,
    ResumeRecovery,
    FreshClear,
}

fn classify_hop(
    item_id: &str,
    from_provider: &str,
    from_account: Option<&str>,
    to_provider: &str,
    to_account: Option<&str>,
) -> AccountHopKind {
    if item_id.starts_with(RECOVERY_PREFIX) {
        return AccountHopKind::ResumeRecovery;
    }
    let provider_changed = from_provider != to_provider;
    let account_changed = from_account != to_account;
    match (provider_changed, account_changed) {
        (true, true) => AccountHopKind::ProviderAndAccountSwitch,
        (true, false) => AccountHopKind::ProviderSwitch,
        (false, true) => AccountHopKind::AccountSwitch,
        (false, false) => AccountHopKind::FreshClear,
    }
}

/// Export a conversation's history with explicit account-change labels and
/// per-turn isolated account attribution (OT-04.08).
pub fn export_conversation_history<'a>(
    session_id: impl Into<String>,
    initial_provider: &str,
    initial_account_id: Option<&str>,
    items: impl Iterator<Item = &'a TurnItem>,
    account_labels: &HashMap<String, String>,
) -> ExportedConversationHistory {
    let session_id = session_id.into();
    let mut sorted: Vec<&TurnItem> = items.collect();
    sorted.sort_by_key(|i| i.ordinal);

    let mut current_provider = initial_provider.to_string();
    let mut current_account: Option<String> = initial_account_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // If the first handoff names a different sender than the current session's
    // provider/account, seed the initial segment from that sender.
    if let Some((fp, fa)) = sorted.iter().find_map(|i| match &i.kind {
        TurnItemKind::SessionBoundary { handoff: Some(h) } => {
            Some((h.from_provider.clone(), h.from_account_id.clone()))
        }
        _ => None,
    }) {
        current_provider = fp;
        current_account = fa;
    }

    let initial_provider_resolved = current_provider.clone();
    let initial_account_resolved = current_account.clone();
    let initial_account_label = resolve_account_label(
        &initial_provider_resolved,
        initial_account_resolved.as_deref(),
        account_labels,
    );

    let mut account_changes: Vec<ExportedAccountLabel> = Vec::new();
    let mut turns: Vec<ExportedTurnRecord> = Vec::new();
    let mut turn_index: HashMap<String, usize> = HashMap::new();
    let mut md = String::with_capacity(512);

    let _ = writeln!(md, "# Conversation Export ({session_id})");
    let _ = writeln!(md, "Initial account: {initial_account_label}\n");

    let mut pending_change_before_turn: Vec<(usize, ExportedAccountLabel)> = Vec::new();

    for it in &sorted {
        if let TurnItemKind::SessionBoundary { handoff } = &it.kind {
            if let Some(h) = handoff {
                let kind = classify_hop(
                    &it.id,
                    &h.from_provider,
                    h.from_account_id.as_deref(),
                    &h.to_provider,
                    h.to_account_id.as_deref(),
                );
                let from_lbl = resolve_account_label(
                    &h.from_provider,
                    h.from_account_id.as_deref(),
                    account_labels,
                );
                let to_lbl = resolve_account_label(
                    &h.to_provider,
                    h.to_account_id.as_deref(),
                    account_labels,
                );
                let model_clause = match (h.from_model.as_deref(), h.to_model.as_deref()) {
                    (Some(fm), Some(tm)) if fm != tm => format!(" [model: {fm} → {tm}]"),
                    (None, Some(tm)) => format!(" [model: {tm}]"),
                    _ => String::new(),
                };
                let prefix = match kind {
                    AccountHopKind::AccountSwitch => "Account change",
                    AccountHopKind::ProviderSwitch => "Provider change",
                    AccountHopKind::ProviderAndAccountSwitch => "Provider & account change",
                    AccountHopKind::ResumeRecovery => "Resume recovery",
                    AccountHopKind::FreshClear => "Fresh context",
                };
                let label_text = format!("{prefix}: {from_lbl} → {to_lbl}{model_clause}");
                let entry = ExportedAccountLabel {
                    boundary_item_id: it.id.clone(),
                    ordinal: it.ordinal,
                    from_provider: h.from_provider.clone(),
                    from_account_id: h.from_account_id.clone(),
                    from_account_label: from_lbl,
                    to_provider: h.to_provider.clone(),
                    to_account_id: h.to_account_id.clone(),
                    to_account_label: to_lbl,
                    from_model: h.from_model.clone(),
                    to_model: h.to_model.clone(),
                    kind,
                    label_text,
                };
                account_changes.push(entry.clone());
                pending_change_before_turn.push((turns.len(), entry));
                current_provider = h.to_provider.clone();
                current_account = h.to_account_id.clone();
            }
            continue;
        }

        if it.parent_item_id.is_some() {
            continue;
        }
        let Some(tid) = it.turn_id.as_deref() else {
            continue;
        };
        let idx = *turn_index.entry(tid.to_string()).or_insert_with(|| {
            let number = (turns.len() + 1) as u32;
            let acct_lbl = resolve_account_label(
                &current_provider,
                current_account.as_deref(),
                account_labels,
            );
            turns.push(ExportedTurnRecord {
                turn_number: number,
                turn_id: tid.to_string(),
                provider: current_provider.clone(),
                account_id: current_account.clone(),
                account_label: acct_lbl,
                user_messages: Vec::new(),
                assistant_message: None,
                image_count: 0,
                files_changed: Vec::new(),
            });
            turns.len() - 1
        });
        let rec = &mut turns[idx];
        match &it.kind {
            TurnItemKind::UserMessage { text, attachments }
                if it.status == TurnItemStatus::Completed =>
            {
                rec.user_messages.push(text.clone());
                rec.image_count += attachments
                    .iter()
                    .filter(|a| a.kind == AttachmentKind::Image)
                    .count() as u32;
            }
            TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                rec.assistant_message = Some(text.clone());
            }
            TurnItemKind::FileChange { file_name, .. }
                if !rec.files_changed.contains(file_name) =>
            {
                rec.files_changed.push(file_name.clone());
            }
            _ => {}
        }
    }

    let mut turns_by_account: BTreeMap<String, u32> = BTreeMap::new();
    let mut change_cursor = 0usize;
    for (idx, turn) in turns.iter().enumerate() {
        while change_cursor < pending_change_before_turn.len()
            && pending_change_before_turn[change_cursor].0 <= idx
        {
            let ch = &pending_change_before_turn[change_cursor].1;
            let _ = writeln!(md, "--- {} ---\n", ch.label_text);
            change_cursor += 1;
        }
        let key = isolation_key_parts(&turn.provider, turn.account_id.as_deref());
        *turns_by_account.entry(key).or_insert(0) += 1;
        let _ = writeln!(md, "### Turn {} — {}", turn.turn_number, turn.account_label);
        for u in &turn.user_messages {
            let _ = writeln!(md, "**User:** {u}");
        }
        if turn.image_count > 0 {
            let _ = writeln!(md, "_({} image attachment(s))_", turn.image_count);
        }
        if !turn.files_changed.is_empty() {
            let _ = writeln!(md, "**Files:** {}", turn.files_changed.join(", "));
        }
        if let Some(a) = &turn.assistant_message {
            let _ = writeln!(md, "**Assistant:** {a}");
        }
        md.push('\n');
    }
    while change_cursor < pending_change_before_turn.len() {
        let ch = &pending_change_before_turn[change_cursor].1;
        let _ = writeln!(md, "--- {} ---\n", ch.label_text);
        change_cursor += 1;
    }

    ExportedConversationHistory {
        session_id,
        initial_provider: initial_provider_resolved,
        initial_account_id: initial_account_resolved,
        initial_account_label,
        account_changes,
        turns,
        turns_by_account,
        markdown: md,
    }
}

/// One contiguous segment of turns executed under a single isolated account
/// (OT-04.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHistorySegment {
    pub segment_index: u32,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub account_label: String,
    pub isolation_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub turn_ids: Vec<String>,
    pub turn_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_via: Option<AccountHopKind>,
}

/// One account or provider hop along a resumed conversation's lineage (OT-04.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHop {
    pub hop_index: u32,
    pub boundary_item_id: String,
    pub ordinal: u32,
    pub kind: AccountHopKind,
    pub from_isolation_key: String,
    pub from_account_label: String,
    pub to_isolation_key: String,
    pub to_account_label: String,
    pub turns_handed_over: u32,
    pub turns_omitted: u32,
}

/// Complete lineage trace of a resumed conversation back through all prior
/// account changes, confirming each account's turn slice stays distinct (OT-04.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLineageTrace {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_native_thread_id: Option<String>,
    pub current_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_account_id: Option<String>,
    pub current_account_label: String,
    pub segments: Vec<AccountHistorySegment>,
    pub hops: Vec<AccountHop>,
    pub distinct_accounts: Vec<String>,
    pub has_account_changes: bool,
    pub summary: String,
}

/// Reconstruct the complete account-change lineage of a resumed session
/// (OT-04.24).
pub fn trace_account_lineage<'a>(
    session_id: impl Into<String>,
    resumed_native_thread_id: Option<String>,
    current_provider: &str,
    current_account_id: Option<&str>,
    current_model: Option<&str>,
    items: impl Iterator<Item = &'a TurnItem>,
    account_labels: &HashMap<String, String>,
) -> AccountLineageTrace {
    let session_id = session_id.into();
    let mut sorted: Vec<&TurnItem> = items.collect();
    sorted.sort_by_key(|i| i.ordinal);

    let (init_provider, init_account, init_model) = sorted
        .iter()
        .find_map(|i| match &i.kind {
            TurnItemKind::SessionBoundary { handoff: Some(h) } => Some((
                h.from_provider.clone(),
                h.from_account_id.clone(),
                h.from_model.clone(),
            )),
            _ => None,
        })
        .unwrap_or_else(|| {
            (
                current_provider.to_string(),
                current_account_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                current_model.map(str::to_string),
            )
        });

    let mut segments: Vec<AccountHistorySegment> = vec![AccountHistorySegment {
        segment_index: 0,
        provider: init_provider.clone(),
        account_id: init_account.clone(),
        account_label: resolve_account_label(
            &init_provider,
            init_account.as_deref(),
            account_labels,
        ),
        isolation_key: isolation_key_parts(&init_provider, init_account.as_deref()),
        model: init_model,
        turn_ids: Vec::new(),
        turn_count: 0,
        entered_via: None,
    }];
    let mut hops: Vec<AccountHop> = Vec::new();

    for it in &sorted {
        if let TurnItemKind::SessionBoundary { handoff } = &it.kind {
            if let Some(h) = handoff {
                let kind = classify_hop(
                    &it.id,
                    &h.from_provider,
                    h.from_account_id.as_deref(),
                    &h.to_provider,
                    h.to_account_id.as_deref(),
                );
                let from_key = isolation_key_parts(&h.from_provider, h.from_account_id.as_deref());
                let to_key = isolation_key_parts(&h.to_provider, h.to_account_id.as_deref());
                let from_lbl = resolve_account_label(
                    &h.from_provider,
                    h.from_account_id.as_deref(),
                    account_labels,
                );
                let to_lbl = resolve_account_label(
                    &h.to_provider,
                    h.to_account_id.as_deref(),
                    account_labels,
                );
                hops.push(AccountHop {
                    hop_index: hops.len() as u32,
                    boundary_item_id: it.id.clone(),
                    ordinal: it.ordinal,
                    kind,
                    from_isolation_key: from_key,
                    from_account_label: from_lbl,
                    to_isolation_key: to_key.clone(),
                    to_account_label: to_lbl.clone(),
                    turns_handed_over: h.turns,
                    turns_omitted: h.omitted_turns,
                });
                let next_idx = segments.len() as u32;
                segments.push(AccountHistorySegment {
                    segment_index: next_idx,
                    provider: h.to_provider.clone(),
                    account_id: h.to_account_id.clone(),
                    account_label: to_lbl,
                    isolation_key: to_key,
                    model: h.to_model.clone(),
                    turn_ids: Vec::new(),
                    turn_count: 0,
                    entered_via: Some(kind),
                });
            }
            continue;
        }
        if it.parent_item_id.is_some() {
            continue;
        }
        if let Some(tid) = it.turn_id.as_deref() {
            if let Some(seg) = segments.last_mut() {
                if !seg.turn_ids.iter().any(|existing| existing == tid) {
                    seg.turn_ids.push(tid.to_string());
                    seg.turn_count = seg.turn_ids.len() as u32;
                }
            }
        }
    }

    let mut distinct_accounts: Vec<String> = Vec::new();
    for seg in &segments {
        if !distinct_accounts.contains(&seg.isolation_key) {
            distinct_accounts.push(seg.isolation_key.clone());
        }
    }

    let has_account_changes = hops.iter().any(|h| {
        matches!(
            h.kind,
            AccountHopKind::AccountSwitch
                | AccountHopKind::ProviderSwitch
                | AccountHopKind::ProviderAndAccountSwitch
        )
    });

    let current_account_label =
        resolve_account_label(current_provider, current_account_id, account_labels);

    let chain: Vec<&str> = segments.iter().map(|s| s.account_label.as_str()).collect();
    let summary = if hops.is_empty() {
        format!(
            "Single-account history on {current_account_label} ({} turn(s)).",
            segments.first().map_or(0, |s| s.turn_count)
        )
    } else {
        format!(
            "Traced {} hop(s) across {} distinct account(s): {}",
            hops.len(),
            distinct_accounts.len(),
            chain.join(" → ")
        )
    };

    AccountLineageTrace {
        session_id,
        resumed_native_thread_id,
        current_provider: current_provider.to_string(),
        current_account_id: current_account_id.map(str::to_string),
        current_account_label,
        segments,
        hops,
        distinct_accounts,
        has_account_changes,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::item;
    use otto_core::agent_runtime::{Attachment, ContextHandoff, TurnItem};

    fn make_item(ordinal: u32, turn_id: Option<&str>, kind: TurnItemKind) -> TurnItem {
        let mut it = item(
            format!("it-{ordinal}"),
            TurnItemStatus::Completed,
            None,
            kind,
        );
        it.ordinal = ordinal;
        it.turn_id = turn_id.map(str::to_string);
        it
    }

    fn user_item(ordinal: u32, turn_id: &str, text: &str, images: Vec<Attachment>) -> TurnItem {
        make_item(
            ordinal,
            Some(turn_id),
            TurnItemKind::UserMessage {
                text: text.into(),
                attachments: images,
            },
        )
    }

    fn assistant_item(ordinal: u32, turn_id: &str, text: &str) -> TurnItem {
        make_item(
            ordinal,
            Some(turn_id),
            TurnItemKind::AssistantMessage {
                message_id: format!("m-{ordinal}"),
                text: text.into(),
                streaming: false,
            },
        )
    }

    #[test]
    fn ot_04_04_and_04_12_preview_account_handoff_isolates_accounts_and_handles_unavailable_provider(
    ) {
        let work = AccountIdentity::available_account(
            "claude",
            Some("acct-work".into()),
            "Work",
            Some("/data/profiles/claude-work".into()),
        );
        let personal = AccountIdentity::available_account(
            "codex",
            Some("acct-personal".into()),
            "Personal",
            Some("/data/profiles/codex-personal".into()),
        );
        let unavailable_grok = AccountIdentity::unavailable_provider(
            "grok",
            "Grok CLI",
            "CLI binary 'grok' not found on PATH",
        );

        let items = [
            user_item(
                1,
                "t1",
                "DECISION: Keep billing isolated per account.",
                vec![],
            ),
            assistant_item(2, "t1", "Acknowledged; isolated billing preserved."),
            user_item(3, "t2", "Draft API handler for accounts.", vec![]),
            assistant_item(4, "t2", "Implemented handler in routes/accounts.rs."),
        ];

        let req = AccountHandoffPreviewRequest {
            source_account: work.clone(),
            destination_account: personal.clone(),
            destination_model: Some("gpt-5-codex".into()),
            incoming_prompt: "Continue reviewing routes/accounts.rs".into(),
            pinned_decisions: vec![],
            excluded_turn_numbers: vec![],
            excluded_turn_ids: vec![],
            reattach_image_ids: vec![],
            target_supports_vision: None,
            max_handoff_tokens_override: None,
        };
        let preview = preview_account_handoff(items.iter(), std::iter::empty(), &req);
        assert!(preview.can_transfer);
        assert!(preview.accounts_distinct);
        assert!(preview.blocked_reason.is_none());
        assert!(preview
            .payload_text
            .contains("Keep billing isolated per account."));
        assert!(!preview.tokenizer_estimate.exact_match);
        assert!(preview.tokenizer_estimate.is_estimate);
        assert_eq!(
            preview.tokenizer_estimate.tokenizer_name,
            "openai:o200k_base (fallback estimate)"
        );
        assert!(preview.tokenizer_estimate.tokens > 0);
        assert!(preview.isolation_notice.contains("acct-work"));
        assert!(preview.isolation_notice.contains("acct-personal"));

        // Unavailable third provider is blocked cleanly without producing a payload.
        let unavail_req = AccountHandoffPreviewRequest {
            destination_account: unavailable_grok,
            destination_model: Some("grok-3".into()),
            ..req
        };
        let blocked = preview_account_handoff(items.iter(), std::iter::empty(), &unavail_req);
        assert!(!blocked.can_transfer);
        assert!(blocked.payload_text.is_empty());
        assert!(blocked
            .blocked_reason
            .as_deref()
            .unwrap()
            .contains("not found"));
    }

    #[test]
    fn ot_04_05_and_04_13_explicit_image_reattach_vision_gate_and_turn_exclusion() {
        let img1 = Attachment {
            id: "img-arch".into(),
            kind: AttachmentKind::Image,
            mime: "image/png".into(),
            name: Some("architecture.png".into()),
        };
        let img2 = Attachment {
            id: "img-scratch".into(),
            kind: AttachmentKind::Image,
            mime: "image/png".into(),
            name: Some("scratchpad.png".into()),
        };
        let items = [
            user_item(1, "t1", "Old exploratory turn to exclude", vec![img2]),
            assistant_item(2, "t1", "Exploratory notes."),
            user_item(3, "t2", "Review this diagram carefully", vec![img1]),
            assistant_item(4, "t2", "Diagram reviewed."),
        ];

        let work =
            AccountIdentity::available_account("claude", Some("acct-work".into()), "Work", None);
        let personal = AccountIdentity::available_account(
            "claude",
            Some("acct-personal".into()),
            "Personal",
            None,
        );

        // Exclude turn 1 and explicitly reattach img-arch onto a vision-capable model.
        let req_vision = AccountHandoffPreviewRequest {
            source_account: work.clone(),
            destination_account: personal.clone(),
            destination_model: Some("claude-sonnet-4".into()),
            incoming_prompt: "Check diagram".into(),
            pinned_decisions: vec![],
            excluded_turn_numbers: vec![1],
            excluded_turn_ids: vec![],
            reattach_image_ids: vec!["img-arch".into()],
            target_supports_vision: Some(true),
            max_handoff_tokens_override: None,
        };
        let p = preview_account_handoff(items.iter(), std::iter::empty(), &req_vision);
        assert!(p.can_transfer);
        assert_eq!(p.budget_report.turns_excluded, 1);
        assert_eq!(p.excluded_turn_previews.len(), 1);
        assert_eq!(p.excluded_turn_previews[0].turn_number, 1);
        assert!(!p.payload_text.contains("Old exploratory turn to exclude"));
        assert!(p.payload_text.contains("Review this diagram carefully"));
        assert_eq!(p.reattached_images.len(), 1);
        assert_eq!(p.reattached_images[0].attachment_id, "img-arch");
        assert!(p.blocked_image_reattachments.is_empty());
        assert!(p.payload_text.contains("architecture.png"));

        // Text-only target blocks image reattachment cleanly.
        let req_text_only = AccountHandoffPreviewRequest {
            destination_model: Some("deepseek-coder".into()),
            target_supports_vision: Some(false),
            ..req_vision
        };
        let blocked = preview_account_handoff(items.iter(), std::iter::empty(), &req_text_only);
        assert!(blocked.reattached_images.is_empty());
        assert_eq!(blocked.blocked_image_reattachments.len(), 1);
        assert!(blocked.blocked_image_reattachments[0]
            .reason
            .contains("does not support vision"));
    }

    #[test]
    fn ot_04_08_and_04_24_export_labels_and_resumed_lineage_keep_accounts_distinct() {
        let mut labels = HashMap::new();
        labels.insert("acct-work".into(), "Work".into());
        labels.insert("acct-personal".into(), "Personal".into());

        let items = [
            user_item(1, "t1", "Start architecture on Work account", vec![]),
            assistant_item(2, "t1", "Created work draft."),
            make_item(
                3,
                Some("t2"),
                TurnItemKind::SessionBoundary {
                    handoff: Some(ContextHandoff {
                        from_provider: "claude".into(),
                        to_provider: "claude".into(),
                        from_account_id: Some("acct-work".into()),
                        to_account_id: Some("acct-personal".into()),
                        from_model: Some("claude-sonnet-4".into()),
                        to_model: Some("claude-opus-4".into()),
                        turns: 1,
                        omitted_turns: 0,
                        images_omitted: 0,
                        text: "handoff".into(),
                    }),
                },
            ),
            user_item(4, "t2", "Continue review on Personal account", vec![]),
            assistant_item(5, "t2", "Personal account review finished."),
        ];

        let exported = export_conversation_history(
            "sess-1",
            "claude",
            Some("acct-personal"),
            items.iter(),
            &labels,
        );
        assert_eq!(exported.account_changes.len(), 1);
        assert_eq!(
            exported.account_changes[0].kind,
            AccountHopKind::AccountSwitch
        );
        assert!(exported.markdown.contains(
            "Account change: claude (Work · acct-work) → claude (Personal · acct-personal)"
        ));
        assert_eq!(exported.turns.len(), 2);
        assert_eq!(exported.turns[0].account_id.as_deref(), Some("acct-work"));
        assert_eq!(
            exported.turns[1].account_id.as_deref(),
            Some("acct-personal")
        );
        assert_eq!(exported.turns_by_account.get("claude::acct-work"), Some(&1));
        assert_eq!(
            exported.turns_by_account.get("claude::acct-personal"),
            Some(&1)
        );

        let lineage = trace_account_lineage(
            "sess-1",
            Some("native-thread-99".into()),
            "claude",
            Some("acct-personal"),
            Some("claude-opus-4"),
            items.iter(),
            &labels,
        );
        assert!(lineage.has_account_changes);
        assert_eq!(lineage.hops.len(), 1);
        assert_eq!(lineage.segments.len(), 2);
        assert_eq!(lineage.segments[0].turn_ids, vec!["t1"]);
        assert_eq!(lineage.segments[1].turn_ids, vec!["t2"]);
        assert_eq!(
            lineage.distinct_accounts,
            vec!["claude::acct-work", "claude::acct-personal"]
        );
        assert_eq!(
            lineage.resumed_native_thread_id.as_deref(),
            Some("native-thread-99")
        );
    }
}
