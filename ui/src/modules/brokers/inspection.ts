import { safeJsonParseResult } from '../../lib/safeJson.ts';
import type { BrokerNode, NamedMetric, KafkaMessage, TopicConfigEntry } from '../../lib/api/types';

export function summarizeSample(messages: KafkaMessage[], now: number) {
  const parts = new Map<number, { ages: number[]; keys: Set<string>; missing: number; count: number }>();
  const errors = new Map<number, number>();
  for (const m of messages.slice(0, 5000)) {
    let part = parts.get(m.partition);
    if (!part) {
      part = { ages: [0, 0, 0, 0, 0], keys: new Set(), missing: 0, count: 0 };
      parts.set(m.partition, part);
    }
    part.count++;
    const age = m.timestamp_ms == null ? -1 : now - m.timestamp_ms;
    part.ages[age < 0 ? 4 : age < 60000 ? 0 : age < 3600000 ? 1 : age < 86400000 ? 2 : 3]++;
    if (m.key == null) part.missing++;
    else part.keys.add(m.key.raw_base64 ?? m.key.text);
    for (const field of [m.key, m.value]) {
      if (field?.schema_id != null && field.notice?.includes('decoding failed')) {
        errors.set(field.schema_id, (errors.get(field.schema_id) ?? 0) + 1);
      }
    }
  }
  return { parts: [...parts].sort(([a],[b]) => a - b), errors: [...errors] };
}

export function timestampLabel(type: KafkaMessage['timestamp_type']) {
  if (type === 'CreateTime') return 'CreateTime · assigned by the producer, subject to its clock.';
  if (type === 'LogAppendTime') return 'LogAppendTime · assigned by the broker when appended.';
  return 'Timestamp source unavailable.';
}

export function maskValue(text: string, paths: string) {
  const parsed = safeJsonParseResult(text);
  if (!parsed.ok) throw parsed.error;
  const data = parsed.value;
  const pointers = paths.split('\n').map(s => s.trim()).filter(Boolean);
  if (!pointers.length) throw new Error('Enter a JSON Pointer, such as /customer/email.');
  for (const path of pointers) {
    if (!path.startsWith('/') || /~(?![01])/.test(path)) throw new Error('Use /field or /object/field.');
    const keys = path.slice(1).split('/').map(k => k.replace(/~1/g, '/').replace(/~0/g, '~'));
    let parent = data;
    for (const [i, key] of keys.entries()) {
      if (!parent || typeof parent !== 'object' || !Object.hasOwn(parent, key)) throw new Error('Path not found. Nothing copied.');
      const fields = parent as Record<string, unknown>;
      if (i === keys.length - 1) fields[key] = '[masked]';
      else parent = fields[key];
    }
  }
  return JSON.stringify(data, null, 2);
}

export function retainWindow(rows: KafkaMessage[], start: number, end: number) {
  return rows.filter(m => m.timestamp_ms != null && m.timestamp_ms >= start && m.timestamp_ms < end);
}

export function matchHeaders(rows: KafkaMessage[], query: string) {
  const needle = query.trim().toLowerCase();
  return rows.flatMap(m => m.headers.filter(h => (h.key + ': ' + h.value).toLowerCase().includes(needle))
    .map(h => ({ partition: m.partition, offset: m.offset, ...h })));
}

/** Allowlist view metadata. Never serialize a Kafka message or query text. */
export function inspectionView(start: number, end: number, headers: boolean, rows: KafkaMessage[]) {
  return JSON.stringify({ start, end, headers, offsets: rows.slice(0, 250).map(({ partition, offset }) => ({ partition, offset })) });
}

export function retentionChange(configs: TopicConfigEntry[], name: string, proposed: string, rows: KafkaMessage[], now: number) {
  if (name !== 'retention.ms' && name !== 'retention.bytes') return '';
  const current = configs.find(c => c.name === name)?.value;
  if (!proposed || !/^(?:-1|\d+)$/.test(proposed) || !Number.isSafeInteger(Number(proposed))) return 'Enter -1 or a nonnegative whole number.';
  const value = Number(proposed);
  const prefix = `${name} · ${current ?? 'unknown'} → ${value}.`;
  if (value === -1) return prefix + ' Removes this limit. Other cleanup policies still apply.';
  const policy = configs.find(c => c.name === 'cleanup.policy')?.value;
  if (!policy?.includes('delete')) return prefix + ' Delete policy is disabled or unknown. No deletion estimate.';
  if (name === 'retention.bytes') return prefix + ' Per partition. Actual storage also depends on compression and segment boundaries.';
  const known = rows.filter(r => r.timestamp_ms != null);
  const affected = known.filter(r => now - r.timestamp_ms! > value && (current === '-1' || (current != null && now - r.timestamp_ms! <= Number(current))));
  return prefix + (known.length && current != null ? ` ${affected.length} of ${known.length} timestamped samples newly beyond the proposed threshold.` : ' No timestamped comparison available.') +
    ' Kafka deletes eligible closed segments. Actual loss depends on segment timestamps and cleanup timing.';
}

export function accessFailure(message: string) {
  if (/socks|ssh tunnel|bastion/i.test(message)) return 'Tunnel transport failed. ' + message;
  if (/kafka:|kafka broker/i.test(message)) return 'Kafka transport failed. ' + message;
  if (/daemon|session expired/i.test(message)) return message;
  return 'Schema Registry access failed. ' + message;
}

export function tunnelDial(dial: BrokerNode['tunnel_dial']) {
  switch (dial) {
    case 'connected': return 'Last tunnel dial connected';
    case 'socks_timeout': return 'Bastion dial timed out';
    case 'socks_failed': return 'Bastion dial failed';
    case 'tls_failed': return 'TLS handshake failed';
    case 'tls_timeout': return 'TLS handshake timed out';
    default: return 'No tunnel dial observed';
  }
}

export function compressionSamples(metrics: NamedMetric[]) {
  const ratios = metrics.filter(m => /^kafka_producer_(producer_metrics_)?compression_rate_avg$/.test(m.name) &&
    Number.isFinite(m.value) && m.value >= 0).map(m => m.value);
  if (!ratios.length) return null;
  const lo = ratios.reduce((a,b) => Math.min(a,b));
  const hi = ratios.reduce((a,b) => Math.max(a,b));
  return lo === hi ? lo.toFixed(3) : lo.toFixed(3) + '–' + hi.toFixed(3);
}
