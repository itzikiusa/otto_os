import { formatDateTime, getNumberFormat } from '../../lib/intlCache.ts';
import { plural } from '../../lib/plural.ts';
// Pure helpers extracted from GroupsTab.svelte (state badge class + offset
// reset payload/label formatting + incremental lag delta application).
import type { GroupOffset, GroupSummary } from '../../lib/api/types';
import type { DryRunResp, GroupLagDeltasResp } from './types';

export type ResetMode = 'earliest' | 'latest' | 'offset' | 'timestamp';

export function groupStateClass(s: string): string {
  const v = s.toLowerCase();
  if (v.includes('stable')) return 'ok';
  if (v.includes('empty') || v.includes('dead')) return 'dim';
  return 'warn';
}

export function buildResetBody(opts: {
  mode: ResetMode;
  offset: number;
  ts: string;
  topic: string;
  confirm: boolean;
}): Record<string, unknown> {
  let body: Record<string, unknown>;
  if (opts.mode === 'offset') {
    body = { mode: 'offset', offset: Number(opts.offset), confirm: opts.confirm };
  } else if (opts.mode === 'timestamp') {
    body = { mode: 'timestamp', timestamp_ms: new Date(opts.ts).getTime(), confirm: opts.confirm };
  } else {
    body = { mode: opts.mode, confirm: opts.confirm };
  }
  if (opts.topic) body['topic'] = opts.topic;
  return body;
}

export function resetTargetText(mode: ResetMode, offset: number, ts: string): string {
  if (mode === 'offset') return `to offset ${Number(offset)}`;
  if (mode === 'timestamp') return `to ${formatDateTime(ts)}`;
  return `to ${mode}`;
}

/** Apply incremental lag deltas onto an existing group catalog without re-fetching metadata. */
export function applyGroupLagDeltas(
  groups: GroupSummary[],
  resp: GroupLagDeltasResp,
): GroupSummary[] {
  const byId = new Map(resp.deltas.map((d) => [d.group_id, d]));
  let changed = false;
  const next = groups.map((g) => {
    const delta = byId.get(g.group_id);
    if (delta) {
      if (g.total_lag !== delta.total_lag || g.lag_pending !== delta.lag_pending) {
        changed = true;
        return { ...g, total_lag: delta.total_lag, lag_pending: delta.lag_pending };
      }
      return g;
    }
    if (!resp.lag_pending && g.lag_pending) {
      changed = true;
      return { ...g, lag_pending: false };
    }
    return g;
  });
  return changed ? next : groups;
}

export function filterGroupList(
  groups: GroupSummary[],
  query: string,
  onlyWithLag: boolean,
): GroupSummary[] {
  const q = query.trim().toLowerCase();
  return groups.filter((g) => {
    if (onlyWithLag && !((g.total_lag ?? 0) > 0)) return false;
    if (q && !g.group_id.toLowerCase().includes(q) && !g.state.toLowerCase().includes(q)) return false;
    return true;
  });
}

export function computeTopicSubtotals(
  offsets: { topic: string; lag: number }[] | undefined,
): [string, number][] {
  if (!offsets) return [];
  const m = new Map<string, number>();
  for (const o of offsets) {
    m.set(o.topic, (m.get(o.topic) ?? 0) + o.lag);
  }
  return [...m.entries()].sort((a, b) => b[1] - a[1]);
}

export function validateResetInput(
  resetMode: ResetMode,
  resetOffset: number,
  resetTs: string,
): string | null {
  if (resetMode === 'timestamp' && (!resetTs || !Number.isFinite(new Date(resetTs).getTime()))) {
    return 'Choose a valid target time';
  }
  if (resetMode === 'offset' && (!Number.isSafeInteger(resetOffset) || resetOffset < 0)) {
    return 'Offset must be a non-negative whole number';
  }
  return null;
}

/** The offsets table's rows: as sent (topic, partition) or the largest lag first. */
export function sortOffsets(offsets: readonly GroupOffset[] | undefined, byLag: boolean): GroupOffset[] {
  const rows = [...(offsets ?? [])];
  return byLag ? rows.sort((a, b) => b.lag - a.lag) : rows;
}

/** What a reset does, for its confirm: the target and the previewed change. */
export function resetSummary(target: string, preview: DryRunResp | null): string {
  const n = getNumberFormat();
  const change = preview
    ? `${plural(preview.partitions.length, 'partition')} · lag ${n.format(preview.total_lag_before)} → ${n.format(preview.total_lag_after)}`
    : 'Not previewed — use Preview to see the per-partition change first.';
  return `Reset ${target} · ${change}`;
}
