import type { GroupDetail, GroupOffset, TopicPartition } from '../../lib/api/types';

export const partitionKey = (o: TopicPartition) => o.topic + '\0' + o.partition;
export interface Snapshot {
  at: number;
  total: number;
  state: string;
  rebalancing: boolean;
  partitions: Map<string, GroupOffset>;
  owners: Map<string, string>;
}

export function snapshot(group: GroupDetail, at: number): Snapshot {
  const owners = new Map<string, string>();
  for (const member of group.members) {
    for (const part of member.assignments) owners.set(partitionKey(part), member.member_id);
  }
  return {
    at, total: group.total_lag, state: group.state,
    rebalancing: /rebalanc|assigning|reconciling/i.test(group.state),
    partitions: new Map(group.offsets.map(o => [partitionKey(o), o])), owners,
  };
}

function duration(seconds: number) {
  if (seconds < 60) return Math.ceil(seconds) + ' s';
  if (seconds < 3600) return Math.ceil(seconds / 60) + ' min';
  if (seconds < 86400) return Math.ceil(seconds / 3600) + ' h';
  return Math.ceil(seconds / 86400) + ' d';
}

/** Offset deltas are estimates. Resets, ownership changes, unobserved long
 * gaps and rebalances break the run. Never project across a discontinuity. */
export function analyze(history: Snapshot[], o: GroupOffset) {
  const key = partitionKey(o);
  const owner = history.at(-1)?.owners.get(key);
  const before = history.findLast(s => s.owners.has(key) && s.owners.get(key) !== owner);
  const lost = o.low_watermark != null && o.current_offset >= 0 && o.low_watermark > o.current_offset;
  const rates: { incoming: number; committed: number; net: number; erosion: number | null }[] = [];
  for (let i = history.length - 1; i > 0 && rates.length < 5; i--) {
    const prev = history[i - 1], cur = history[i];
    const a = prev.partitions.get(key), b = cur.partitions.get(key);
    const dt = (cur.at - prev.at) / 1000;
    if (!a || !b || dt < 1 || dt > 90 || prev.rebalancing || cur.rebalancing ||
        prev.owners.get(key) !== owner || cur.owners.get(key) !== owner ||
        a.current_offset < 0 || b.current_offset < a.current_offset || b.high_watermark < a.high_watermark) break;
    const incoming = (b.high_watermark - a.high_watermark) / dt;
    const committed = (b.current_offset - a.current_offset) / dt;
    const erosion = b.low_watermark != null && a.low_watermark != null && b.low_watermark >= a.low_watermark
      ? (b.low_watermark - a.low_watermark) / dt - committed : null;
    rates.push({ incoming, committed, net: committed - incoming, erosion });
  }
  const incoming = rates.reduce((s, r) => s + r.incoming, 0) / rates.length;
  const committed = rates.reduce((s, r) => s + r.committed, 0) / rates.length;
  const enough = rates.length >= 2;
  const recovery = enough && o.lag > 0 && !lost && rates.every(r => r.net > 0)
    ? rates.map(r => o.lag / r.net) : [];
  const risk = enough && !lost && o.low_watermark != null && rates.every(r => r.erosion != null && r.erosion > 0)
    ? duration((o.current_offset - o.low_watermark) / (rates.reduce((sum, r) => sum + r.erosion!, 0) / rates.length)) : null;
  return {
    owner, before: before?.owners.get(key), beforeLag: before?.partitions.get(key)?.lag,
    lost, risk,
    trend: history.map(s => s.partitions.get(key)?.lag ?? '–').join(' → '),
    rates: rates.length ? `${incoming.toFixed(2)} / ${committed.toFixed(2)}` : '—',
    outcome: lost ? `Lost offsets ${o.current_offset}–${o.low_watermark! - 1}`
      : history.at(-1)?.rebalancing ? 'Rebalancing' : !o.lag ? 'Caught up'
      : !enough ? 'Measuring' : committed === 0 ? 'Stalled commits'
      : recovery.length ? `Catch up in ~${duration(Math.min(...recovery))}–${duration(Math.max(...recovery))}`
      : incoming > committed ? 'Growing' : incoming === committed ? 'Steady' : 'Shrinking',
  };
}
