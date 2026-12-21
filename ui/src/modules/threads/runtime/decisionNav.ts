// OT-03.13: Jump between decisions without scrolling through noisy command
// output. Extracts decision anchors (assistant decisions, plan revisions,
// approval resolutions, user direction changes), tracks skipped command-output
// items between decisions, and supports keyboard prev/next navigation per thread.
import type { ProviderTurn, TurnItem } from '../../../lib/api/types';

export type DecisionAnchorKind = 'assistant_decision' | 'approval_decision' | 'plan_milestone' | 'user_direction';

export interface DecisionAnchor {
  id: string;
  threadId: string;
  turnId: string | null;
  turnNumber: number | null;
  kind: DecisionAnchorKind;
  label: string;
  /** How many command/tool output items were skipped immediately before this decision. */
  skippedCommandOutputs: number;
}

const NOISE_TYPES: ReadonlySet<TurnItem['type']> = new Set([
  'command_execution',
  'file_change',
  'web_search',
  'dynamic_tool',
  'reasoning',
]);

const DECISION_SIGNAL_RE = /\b(?:decid(?:e|ed|ing)|decision|choose|chose|chosen|adopted|agreed|plan|approv(?:ed|al)|switching\s+to|will\s+use|going\s+with|conclu(?:sion|ded)|recommend(?:ed|ation)?|instead\s+of)\b/i;

function firstCleanLine(text: string, maxLen = 96): string {
  const line = text
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/^#+\s*|^\*{1,2}|\*{1,2}$/g, '').trim())
    .find((l) => l.length > 0) ?? '';
  if (!line) return 'Decision';
  return line.length > maxLen ? `${line.slice(0, maxLen - 1).trimEnd()}…` : line;
}

/** Extract navigable decision anchors for `threadId`, completely skipping
 *  command execution & tool output rows while recording how many were bypassed. */
export function extractDecisionAnchors(
  threadId: string,
  items: readonly TurnItem[],
  turns: readonly ProviderTurn[] = [],
): DecisionAnchor[] {
  const turnOrdinalById = new Map(turns.map((t) => [t.id, t.ordinal] as const));
  const anchors: DecisionAnchor[] = [];
  let skipped = 0;

  for (const item of items) {
    if (item.parent_item_id) continue;
    if (NOISE_TYPES.has(item.type)) {
      skipped++;
      continue;
    }

    const turnNumber = item.turn_id ? (turnOrdinalById.get(item.turn_id) ?? null) : null;

    if (item.type === 'approval_request' && item.status !== 'pending') {
      const extra = item as typeof item & { decision?: string; command?: string; kind?: string };
      const subject = item.title || extra.command || item.prompt || item.reason || extra.kind || item.request_kind || '';
      anchors.push({
        id: item.id,
        threadId,
        turnId: item.turn_id ?? null,
        turnNumber,
        kind: 'approval_decision',
        label: `${extra.decision ?? item.status}: ${firstCleanLine(subject, 72)}`,
        skippedCommandOutputs: skipped,
      });
      skipped = 0;
      continue;
    }

    if (item.type === 'assistant_message') {
      const clean = item.text.trim();
      if (!clean) continue;
      // Treat completed assistant answers (or explicit decision prose) as navigable decisions.
      if (item.status === 'completed' || DECISION_SIGNAL_RE.test(clean)) {
        anchors.push({
          id: item.id,
          threadId,
          turnId: item.turn_id ?? null,
          turnNumber,
          kind: 'assistant_decision',
          label: firstCleanLine(clean),
          skippedCommandOutputs: skipped,
        });
        skipped = 0;
      }
      continue;
    }

    if (item.type === 'user_message' && DECISION_SIGNAL_RE.test(item.text)) {
      anchors.push({
        id: item.id,
        threadId,
        turnId: item.turn_id ?? null,
        turnNumber,
        kind: 'user_direction',
        label: firstCleanLine(item.text),
        skippedCommandOutputs: skipped,
      });
      skipped = 0;
    }
  }

  return anchors;
}

/** Step forward or backward across decision anchors for the active thread. */
export function stepDecisionAnchor(
  anchors: readonly DecisionAnchor[],
  currentAnchorId: string | null,
  direction: 'next' | 'prev' | 'first' | 'last',
): DecisionAnchor | null {
  if (anchors.length === 0) return null;
  if (direction === 'first') return anchors[0];
  if (direction === 'last') return anchors[anchors.length - 1];
  const idx = currentAnchorId ? anchors.findIndex((a) => a.id === currentAnchorId) : -1;
  if (idx < 0) return direction === 'next' ? anchors[0] : anchors[anchors.length - 1];
  const nextIdx = direction === 'next'
    ? Math.min(anchors.length - 1, idx + 1)
    : Math.max(0, idx - 1);
  return anchors[nextIdx];
}
