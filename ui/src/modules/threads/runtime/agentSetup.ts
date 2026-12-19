import type { ProviderTurn, RuntimeAccessMode, RuntimeProvider, RuntimeSession, TurnItem } from '../../../lib/api/types';
import { formatEffortLabel } from '../../../lib/providerModels.ts';
import { harnessLabel, sessionProviderSlug } from '../../../lib/providerRegistry.ts';
import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
import { hasArmedSwitch } from './providerSwitch.ts';

// Use the actual driver for the protocol and the configured slug for the
// name. A custom provider may use a completely different name from its CLI.
export const TRANSPORT: Record<RuntimeProvider, string> = {
  claude: 'Stream JSON', codex: 'Codex app-server', pi: 'Pi RPC',
  gemini: 'ACP', grok: 'ACP', agy: 'ACP', opencode: 'ACP', muse: 'ACP',
};

export function effortName(effort: string | null | undefined): string {
  if (!effort) return 'Provider default';
  const label = formatEffortLabel(effort);
  return label === 'Default' ? effort : label;
}

/** Older reports may have neither field. Never substitute today's selection
 *  for an earlier turn, including a failed turn or a provider switch. */
export function turnSetup(turn: ProviderTurn | null): string {
  if (!turn) return 'No turn recorded';
  return [turn.model, turn.effort && effortName(turn.effort)].filter(Boolean).join(' · ') || 'Not reported';
}

/** Use the saved ordinal, never an index that changes as pages arrive. A
 *  selected turn can disappear if the live view trims a history page. */
export function setupHistory(turns: readonly ProviderTurn[], selectedId: string | null) {
  let latest: ProviderTurn | null = null;
  let selected: ProviderTurn | null = null;
  for (const turn of turns) {
    if (turn.id === selectedId) selected = turn;
    if (!latest || turn.ordinal > latest.ordinal) latest = turn;
  }
  if (!selectedId) selected = latest;
  let previous: ProviderTurn | null = null;
  let next: ProviderTurn | null = null;
  if (selected) for (const turn of turns) {
    if (turn.ordinal < selected.ordinal && (!previous || turn.ordinal > previous.ordinal)) previous = turn;
    if (turn.ordinal > selected.ordinal && (!next || turn.ordinal < next.ordinal)) next = turn;
  }
  return { selected, latest, previous, next };
}

/** The opening message owns this receipt. A later steer can have a different
 *  outcome, even after the initial prompt was successfully submitted. */
export function preparedInput(turn: ProviderTurn | null, items: readonly TurnItem[]) {
  const input = turn?.input;
  if (!turn || !input) return null;
  const opening = items.find(i => i.type === 'user_message' && i.id === turn.id + ':user' && i.turn_id === turn.id);
  const delivery = opening?.status === 'completed' ? 'Submitted'
    : opening?.status === 'pending' ? 'Waiting to send'
    : opening?.status === 'failed' ? 'Not sent'
    : opening?.status === 'interrupted' || opening?.status === 'cancelled' ? 'Interrupted'
    : 'Delivery unknown';
  const additions = [
    input.delegation_instructions && 'Subagent instructions',
    input.history_handoff && 'Conversation handoff',
    input.workspace_text && 'Workspace text',
  ].filter(Boolean).join(' · ');
  return { input, delivery, additions: additions || 'None' };
}

type Draft = Pick<RuntimeComposerDraft, 'pickedMode' | 'model' | 'effort' | 'provider' | 'accountId' | 'freshContext'>;
type Session = Pick<RuntimeSession, 'provider' | 'meta' | 'model' | 'effort' | 'access_mode'>;

/** Only unsent changes. No prompt, credentials or internal account identifiers
 *  are needed to compare the draft with the session actually answering. */
export function pendingSetup(
  session: Session, draft: Draft | undefined, plan: boolean,
  account: (id: string) => string, access: (mode: RuntimeAccessMode) => string,
): [string, string][] {
  const rows: [string, string][] = [];
  const provider = sessionProviderSlug(session);
  const switched = draft && hasArmedSwitch(draft, provider, session.meta?.account_id);
  if (switched) {
    rows.push(['Continue with', harnessLabel(draft.provider || provider) + ' · ' + account(draft.accountId || '')]);
  }
  if (switched || (draft?.model !== undefined && draft.model !== (session.model ?? null))) {
    rows.push(['Model', draft?.model || 'Provider default']);
  }
  if (switched || (draft?.effort != null && draft.effort !== (session.effort || ''))) {
    rows.push(['Reasoning', effortName(draft?.effort)]);
  }
  if (draft?.pickedMode && !session.meta?.read_only && draft.pickedMode !== session.access_mode) {
    rows.push(['Access', access(draft.pickedMode)]);
  }
  if (plan) rows.push(['Mode', 'Plan']);
  if (draft?.freshContext) rows.push(['Context', 'Start fresh']);
  return rows;
}
