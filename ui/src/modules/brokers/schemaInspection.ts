import type { KafkaMessage, ProduceReq } from '../../lib/api/types';

export function topicSubject(name: string) {
  const match = /^(.+)-(key|value)$/.exec(name);
  return match ? { topic: match[1], field: match[2] as 'key' | 'value' } : null;
}

export function sampledSchemas(rows: KafkaMessage[], field: 'key' | 'value') {
  const counts = new Map<number, number>();
  const seen = new Set<string>();
  for (const m of rows) {
    const key = m.partition + ':' + m.offset;
    if (seen.has(key)) continue;
    seen.add(key);
    const id = m[field]?.schema_id;
    if (id != null) counts.set(id, (counts.get(id) ?? 0) + 1);
  }
  return counts;
}

export function correlation(req: ProduceReq) {
  const matching = req.headers?.filter(h => /^(x-)?correlation[-_]id$/i.test(h.key) && h.value.trim());
  return matching?.length === 1 ? matching[0] : null;
}

export function reconcile(req: ProduceReq, rows: KafkaMessage[]) {
  const id = correlation(req);
  if (!id) return 'Unresolved. A single correlation ID is required.';
  const hits = rows.filter(m => (req.partition == null || m.partition === req.partition) &&
    m.headers.some(h => h.key === id.key && h.value === id.value));
  if (hits.length !== 1) return `Unresolved. ${hits.length} matching records in this sample.`;
  return `One matching correlation ID at P${hits[0].partition} offset ${hits[0].offset}. Delivery is still unconfirmed. Verify before resending.`;
}
