// OT-03.12: Compare actual tool access on consecutive turns after a permission
// or access-mode change. Strictly scoped per thread so sibling threads never
// pollute each other's permission deltas.
import type { RuntimeAccessMode } from '../../../lib/api/types';

export type ToolAccessMode = RuntimeAccessMode | 'supervised' | 'workspace-write';

export type ToolAccessOutcome = 'allowed' | 'failed' | 'denied' | 'blocked';

export interface TurnToolCallRecord {
  toolName: string;
  outcome: ToolAccessOutcome;
  category?: 'read' | 'write' | 'exec' | 'mcp' | 'network';
}

export interface TurnToolAccessSnapshot {
  threadId: string;
  turnId: string;
  turnNumber: number;
  accessMode: ToolAccessMode;
  policyVersion?: string | null;
  calls: readonly TurnToolCallRecord[];
}

export interface ConsecutiveTurnAccessDiff {
  threadId: string;
  fromTurnId: string;
  fromTurnNumber: number;
  fromMode: ToolAccessMode;
  toTurnId: string;
  toTurnNumber: number;
  toMode: ToolAccessMode;
  permissionChanged: boolean;
  /** Tools that succeeded on the newer turn but were not allowed/used on the previous turn. */
  newlyAllowedTools: string[];
  /** Tools allowed on the previous turn that were denied/blocked on the newer turn. */
  newlyDeniedTools: string[];
  /** Tools allowed previously that did not run on the newer turn (dropped/unused). */
  noLongerUsedTools: string[];
  /** Tools allowed on both consecutive turns. */
  unchangedAllowedTools: string[];
  /** Write/exec tools that still succeeded even after downgrading to a stricter mode. */
  unexpectedAllowedTools: string[];
  summary: string;
}

const MODE_RANK: Record<ToolAccessMode, number> = {
  'approval-required': 0,
  supervised: 0,
  'auto-accept-edits': 1,
  'workspace-write': 1,
  'full-access': 2,
};

function uniqueSorted(values: Iterable<string>): string[] {
  return [...new Set(values)].sort((a, b) => a.localeCompare(b));
}

function summarizeCalls(calls: readonly TurnToolCallRecord[]): {
  allowed: Set<string>;
  denied: Set<string>;
  mutatingAllowed: Set<string>;
} {
  const allowed = new Set<string>();
  const denied = new Set<string>();
  const mutatingAllowed = new Set<string>();
  const isMutating = (c: TurnToolCallRecord, name: string): boolean =>
    c.category === 'write' || c.category === 'exec' || /^(?:write|edit|apply_patch|bash|shell|command|delete|rm)/i.test(name);
  for (const c of calls) {
    const name = c.toolName.trim();
    if (!name) continue;
    if (c.outcome === 'denied' || c.outcome === 'blocked') {
      denied.add(name);
    } else if (c.outcome === 'allowed') {
      allowed.add(name);
      if (isMutating(c, name)) mutatingAllowed.add(name);
    }
  }
  for (const c of calls) {
    const name = c.toolName.trim();
    if (!name || c.outcome !== 'failed' || denied.has(name)) continue;
    // Authorized execution that exited nonzero (`failed`) is NOT a permission denial (OT-03.12).
    allowed.add(name);
    if (isMutating(c, name)) mutatingAllowed.add(name);
  }
  return { allowed, denied, mutatingAllowed };
}

/** Compare actual tool access across consecutive turns of `threadId`.
 *  By default returns only consecutive pairs where permission/access mode
 *  changed (or set `includeUnchanged: true` to inspect all consecutive pairs). */
export function compareConsecutiveTurnToolAccess(
  threadId: string,
  turns: readonly TurnToolAccessSnapshot[],
  opts?: { includeUnchanged?: boolean },
): ConsecutiveTurnAccessDiff[] {
  const own = turns
    .filter((t) => t.threadId === threadId)
    .slice()
    .sort((a, b) => a.turnNumber - b.turnNumber);

  const diffs: ConsecutiveTurnAccessDiff[] = [];
  for (let i = 1; i < own.length; i++) {
    const prev = own[i - 1];
    const curr = own[i];
    const permissionChanged =
      prev.accessMode !== curr.accessMode ||
      (prev.policyVersion ?? null) !== (curr.policyVersion ?? null);

    if (!permissionChanged && !opts?.includeUnchanged) continue;

    const p = summarizeCalls(prev.calls);
    const c = summarizeCalls(curr.calls);

    const newlyAllowedTools = uniqueSorted([...c.allowed].filter((t) => !p.allowed.has(t)));
    const newlyDeniedTools = uniqueSorted([...c.denied].filter((t) => !p.denied.has(t) || p.allowed.has(t)));
    const noLongerUsedTools = uniqueSorted([...p.allowed].filter((t) => !c.allowed.has(t) && !c.denied.has(t)));
    const unchangedAllowedTools = uniqueSorted([...c.allowed].filter((t) => p.allowed.has(t)));

    const downgraded = MODE_RANK[curr.accessMode] < MODE_RANK[prev.accessMode];
    const isStrict = curr.accessMode === 'supervised' || curr.accessMode === 'approval-required';
    const unexpectedAllowedTools = downgraded && isStrict
      ? uniqueSorted(c.mutatingAllowed)
      : [];

    const parts: string[] = [];
    if (permissionChanged) parts.push(`${prev.accessMode} → ${curr.accessMode}`);
    if (newlyAllowedTools.length) parts.push(`+${newlyAllowedTools.length} allowed`);
    if (newlyDeniedTools.length) parts.push(`${newlyDeniedTools.length} denied`);
    if (unexpectedAllowedTools.length) parts.push(`${unexpectedAllowedTools.length} unexpected`);
    if (parts.length === 0) parts.push('No tool access delta');

    diffs.push({
      threadId,
      fromTurnId: prev.turnId,
      fromTurnNumber: prev.turnNumber,
      fromMode: prev.accessMode,
      toTurnId: curr.turnId,
      toTurnNumber: curr.turnNumber,
      toMode: curr.accessMode,
      permissionChanged,
      newlyAllowedTools,
      newlyDeniedTools,
      noLongerUsedTools,
      unchangedAllowedTools,
      unexpectedAllowedTools,
      summary: parts.join(' · '),
    });
  }

  return diffs;
}
