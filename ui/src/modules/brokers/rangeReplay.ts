import type { BrokerReplayResp, ConsumeResp } from '../../lib/api/types';

export type Range = { type: 'offset_range'; partition: number; from: number; to: number };
export interface ReplayLine {
  offset: number;
  result: 'pending' | 'skipped' | 'uncertain' | 'acknowledged' | 'unread';
  note: string;
}

export function rehearse(range: Range, sample: ConsumeResp): ReplayLine[] {
  const { partition, from, to } = range;
  const bounds = sample.partitions.find(p => p.partition === partition);
  if (!bounds) throw new Error('Partition metadata unavailable. Retry preview.');
  const present = new Map(sample.messages.filter(m => m.partition === partition).map(m => [m.offset, m.size_bytes]));
  const next = sample.next_offsets?.find(p => p.partition === partition)?.offset;
  return Array.from({ length: to - from + 1 }, (_, i) => {
    const offset = from + i;
    if (present.has(offset)) return { offset, result: 'pending', note: present.get(offset) + ' B' };
    if (offset < bounds.low || offset >= bounds.high) return { offset, result: 'skipped', note: 'Outside retained range' };
    if (sample.truncated && (next == null || offset >= next)) return { offset, result: 'unread', note: 'Incomplete preview' };
    return { offset, result: 'skipped', note: 'No record' };
  });
}

/** A pending row becomes uncertain before dispatch, so even an interrupted
 * request cannot be resent on Resume. Never resume an unconfirmed offset. */
export async function publishRange(
  lines: ReplayLine[], partition: number, active: () => boolean,
  send: (selector: Range) => Promise<BrokerReplayResp>,
) {
  for (const row of lines) {
    if (!active()) break;
    if (row.result !== 'pending') continue;
    row.result = 'uncertain';
    row.note = 'Waiting for acknowledgement';
    try {
      const reply = await send({ type: 'offset_range', partition, from: row.offset, to: row.offset });
      const ack = reply.evidence.find(e => e.offset === row.offset && e.partition === partition);
      if (ack) {
        row.result = 'acknowledged';
        row.note = `P${ack.target_partition} @ ${ack.target_offset} · ${reply.replay_id}`;
      } else if (!reply.error && !reply.count) {
        row.result = 'skipped';
        row.note = 'No longer retained';
      } else row.note = 'Unconfirmed. Verify before replaying separately.';
      if (reply.error || !reply.evidence_saved || !ack && reply.count) {
        row.note += ' · ' + (reply.error || 'Evidence incomplete');
        break;
      }
    } catch {
      row.note = 'No acknowledgement. Verify before replaying separately.';
      break;
    }
  }
}
