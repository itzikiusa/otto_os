// Pre-send provider/account switch preview & transfer confirmation helpers
// shared between RuntimeThread, RuntimeSwitchConfirmModal, and unit tests
// (OT-04.04, OT-04.09, OT-04.13, OT-04.25).

import type { ProviderTurn, RuntimeDraftContent, TurnItem } from '../../../lib/api/types.ts';

export interface SwitchTransferPayload {
  excluded_turn_numbers?: number[];
  excluded_turn_ids?: string[];
  reattach_image_ids?: string[];
  confirmed_effort?: string;
}

export interface SwitchPreviewEffortProposal {
  requested_effort: string;
  target_provider: string;
  target_account_id?: string | null;
  target_model?: string | null;
  supported_efforts: string[];
  suggested_effort?: string | null;
  direction?: string;
  requires_confirmation: boolean;
  explanation: string;
}

export interface SwitchPreviewResponse {
  handoff: {
    source_account: { provider: string; account_id?: string | null; label: string; available: boolean };
    destination_account: { provider: string; account_id?: string | null; label: string; available: boolean; unavailable_reason?: string | null };
    destination_model?: string | null;
    summary?: string;
    plan?: {
      text?: string;
      report?: {
        destination_window_tokens?: number;
        budget_tokens?: number;
        used_tokens?: number;
        omitted_turns?: Array<{ turn_number: number; excerpt: string }>;
        omitted_pinned_decisions?: Array<{ id: string; text: string }>;
        blocked_images?: Array<{ id: string; name: string; reason: string }>;
      };
    };
  };
  control_check: {
    outcome: 'compatible' | 'blocked_missing_controls' | 'needs_effort_confirmation' | string;
    unmet_controls?: Array<{ kind: string; reason: string }>;
    effort_proposal?: SwitchPreviewEffortProposal | null;
    summary?: string;
  };
  billing_flag: {
    severity: 'none' | 'info' | 'warning' | 'blocked' | string;
    requires_warning: boolean;
    headline: string;
    detail: string;
  };
  workspace_pin_decision?: {
    selectable: boolean;
    verdict: string;
    reason: string;
  } | null;
}

export interface SwitchTurnOption {
  turnId: string;
  turnNumber: number;
  preview: string;
}

/** Extract user-selectable turns from live projection items so the author can
 *  exclude sensitive/private turns before switching accounts (OT-04.13). */
export function collectSwitchableTurns(
  items: readonly TurnItem[],
  turns: readonly ProviderTurn[],
): SwitchTurnOption[] {
  const ordById = new Map<string, number>();
  turns.forEach((t, idx) => ordById.set(t.id, t.ordinal ?? idx + 1));
  const byTurn = new Map<string, SwitchTurnOption>();
  let fallbackOrd = 0;

  for (const it of items) {
    if (it.parent_item_id) continue;
    if (it.type !== 'user_message' && it.type !== 'assistant_message') continue;
    const turnId = it.turn_id ?? it.id;
    const existing = byTurn.get(turnId);
    if (!existing) {
      fallbackOrd++;
      const text = it.text.replace(/\s+/g, ' ').trim();
      byTurn.set(turnId, {
        turnId,
        turnNumber: ordById.get(turnId) ?? fallbackOrd,
        preview: text.length > 90 ? `${text.slice(0, 89).trimEnd()}…` : text || `Turn ${fallbackOrd}`,
      });
    } else if (it.type === 'user_message' && it.text.trim()) {
      const text = it.text.replace(/\s+/g, ' ').trim();
      existing.preview = text.length > 90 ? `${text.slice(0, 89).trimEnd()}…` : text;
    }
  }
  return [...byTurn.values()].sort((a, b) => a.turnNumber - b.turnNumber);
}

/** Build the exact `POST /runtime-sessions/{id}/switch-preview` request body. */
export function buildSwitchPreviewRequest(params: {
  provider?: string;
  account_id?: string;
  model?: string;
  effort?: string | null;
  incomingText: string;
  excludedTurnIds?: readonly string[];
  excludedTurnNumbers?: readonly number[];
  confirmedEffort?: string | null;
}): Record<string, unknown> {
  const transfer: SwitchTransferPayload = {};
  if (params.excludedTurnIds?.length) transfer.excluded_turn_ids = [...params.excludedTurnIds];
  if (params.excludedTurnNumbers?.length) transfer.excluded_turn_numbers = [...params.excludedTurnNumbers];
  if (params.confirmedEffort?.trim()) transfer.confirmed_effort = params.confirmedEffort.trim();

  return {
    ...(params.provider ? { provider: params.provider } : {}),
    ...(params.account_id !== undefined ? { account_id: params.account_id } : {}),
    ...(params.model ? { model: params.model } : {}),
    ...(params.effort ? { effort: params.effort } : {}),
    incoming_text: params.incomingText,
    transfer,
  };
}

/** Build the extra prompt fields carried into `POST /runtime-sessions/{id}/prompt`
 *  after the user confirms the switch preview (OT-04.09, OT-04.13). */
export function buildConfirmedSwitchPromptFields(opts: {
  excludedTurnIds?: readonly string[];
  excludedTurnNumbers?: readonly number[];
  confirmedEffort?: string | null;
}): SwitchTransferPayload {
  const out: SwitchTransferPayload = {};
  if (opts.excludedTurnIds?.length) out.excluded_turn_ids = [...opts.excludedTurnIds];
  if (opts.excludedTurnNumbers?.length) out.excluded_turn_numbers = [...opts.excludedTurnNumbers];
  if (opts.confirmedEffort?.trim()) out.confirmed_effort = opts.confirmedEffort.trim();
  return out;
}

/** Evaluate whether a switch preview can be confirmed right now, accounting for
 *  destination availability, workspace pin policy, and required effort selection. */
export function canConfirmSwitchPreview(
  preview: SwitchPreviewResponse | null,
  selectedEffort: string | null,
): { allowed: boolean; blockReason: string | null } {
  if (!preview) return { allowed: false, blockReason: 'Loading switch preview…' };
  if (!preview.handoff.destination_account.available) {
    return {
      allowed: false,
      blockReason: preview.handoff.destination_account.unavailable_reason ?? 'Destination provider or account is unavailable.',
    };
  }
  if (preview.workspace_pin_decision && !preview.workspace_pin_decision.selectable) {
    return { allowed: false, blockReason: preview.workspace_pin_decision.reason };
  }
  const prop = preview.control_check.effort_proposal;
  if (prop?.requires_confirmation) {
    const chosen = selectedEffort?.trim() ?? '';
    if (!chosen || !prop.supported_efforts.includes(chosen)) {
      return {
        allowed: false,
        blockReason: prop.explanation || 'Select a supported reasoning effort level before continuing.',
      };
    }
  }
  if (preview.control_check.outcome === 'blocked_missing_controls' && !prop?.requires_confirmation) {
    return {
      allowed: false,
      blockReason: preview.control_check.summary || 'Destination lacks required active controls.',
    };
  }
  return { allowed: true, blockReason: null };
}

/** Fetch read-only switch preview from the daemon (performs ZERO state mutation). */
export async function fetchSwitchPreview(
  sessionId: string,
  body: Record<string, unknown>,
  poster: <T>(path: string, payload?: unknown) => Promise<T>,
): Promise<SwitchPreviewResponse> {
  return poster<SwitchPreviewResponse>(
    `/runtime-sessions/${encodeURIComponent(sessionId)}/switch-preview`,
    body,
  );
}

export interface PendingSwitchDispatch {
  text: string;
  submitted: RuntimeDraftContent;
  usedExternal: boolean;
  finalPrompt: string;
  reuseSubmissionId?: string;
  provider?: string;
  accountId?: string;
  model?: string;
  effort?: string | null;
}
