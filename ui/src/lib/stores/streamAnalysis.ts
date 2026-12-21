import { safeJsonParse } from '../safeJson.ts';

export const MAX_EXCERPT = 100;
const MAX_PENDING = 500;

export interface StreamReading {
  number?: number;
  replyTo?: number;
  latencyMs?: number;
  note?: string;
  clipped?: boolean;
}

interface NumberedRow extends StreamReading {
  kind: string;
  dir?: 'in' | 'out';
  t: number;
  data: string;
  binary?: boolean;
}

// Positive allowlist. Neither arbitrary keys nor string values are safe to
// export. This also excludes event IDs, URL/auth metadata and raw frames.
function summary(row: NumberedRow): Record<string, number | boolean> | undefined {
  if (row.binary || row.clipped) return;
  const parsed = safeJsonParse<unknown>(row.data, null);
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return;
  const result: Record<string, number | boolean> = {};
  for (const key of ['count', 'seq', 'sequence', 'size', 'duration_ms', 'ok', 'success', 'status', 'code']) {
    const value = (parsed as Record<string, unknown>)[key];
    if (typeof value === 'boolean' || (typeof value === 'number' && Number.isSafeInteger(value))) result[key] = value;
  }
  return Object.keys(result).length ? result : undefined;
}

export function excerptRows(items: readonly NumberedRow[], from: number, to: number) {
  if (!Number.isSafeInteger(from) || !Number.isSafeInteger(to) || from < 1 || to < from || to - from >= MAX_EXCERPT) return [];
  const rows = new Map(items.map((it) => [it.number, it]));
  return Array.from({ length: to - from + 1 }, (_, i) => {
    const number = from + i;
    const row = rows.get(number);
    if (!row) return { number, unavailable: true };
    return {
      number, time: new Date(row.t).toISOString(), kind: row.kind, direction: row.dir,
      clipped: row.clipped, binary: row.binary, replyTo: row.replyTo, latencyMs: row.latencyMs,
      summary: summary(row),
    };
  });
}
export type StreamExcerpt = ReturnType<typeof excerptRows>;

export function validCorrelation(path: string): boolean {
  return path.length <= 128 && path.split('.').every((p) => /^[\w$-]+$/.test(p));
}

function fieldKey(data: string, field: string): string | null {
  let value = safeJsonParse<unknown>(data, null);
  for (const part of field.split('.')) {
    if (!value || typeof value !== 'object' || !Object.hasOwn(value, part)) return null;
    value = (value as Record<string, unknown>)[part];
  }
  if (typeof value === 'string' && value && value.length <= 256) return 's:' + value;
  return Number.isSafeInteger(value) ? 'n:' + String(value) : null;
}

export type PendingReplies = Map<string, { number: number; at: number } | null>;

// Outbound frames are acknowledged by the daemon only after a successful
// write. Pair by typed value, never FIFO, and refuse ambiguous duplicates.
export function correlate(
  pending: PendingReplies, field: string, data: string, direction: 'in' | 'out',
  number: number, at: number,
): StreamReading {
  const key = fieldKey(data, field);
  if (!key) return { note: 'No usable correlation value' };
  if (direction === 'out') {
    if (pending.has(key)) {
      pending.set(key, null);
      return { note: 'Duplicate correlation value' };
    }
    const evicted = pending.size >= MAX_PENDING;
    if (evicted) pending.delete(pending.keys().next().value!);
    pending.set(key, { number, at });
    return evicted ? { note: 'Oldest pending match expired' } : {};
  }
  const sent = pending.get(key);
  if (sent === null) return { note: 'Ambiguous reply' };
  if (!sent || at < sent.at) return { note: 'Unmatched reply' };
  pending.delete(key);
  return { replyTo: sent.number, latencyMs: Math.round((at - sent.at) * 100) / 100 };
}

// Mirror the relay's header bound. Avoid encoding a potentially huge ID,
// or allocating a byte array for the common short ASCII cursor.
export function validResumeId(id: string): boolean {
  if (!id || id.length > 4096 || id.trim() !== id || /\p{Cc}/u.test(id)) return false;
  return id.length <= 1024 || new TextEncoder().encode(id).length <= 4096;
}

export function continuity(previous: string, next: string): string {
  if (!next) return 'Missing event ID · continuity unknown';
  if (previous === next) return 'Repeated event ID';
  if (!/^\d{1,40}$/.test(previous) || !/^\d{1,40}$/.test(next)) return 'Opaque IDs · continuity unknown';
  const start = BigInt(previous) + 1n;
  const end = BigInt(next) - 1n;
  if (end < start - 1n) return 'Event ID moved backwards';
  if (end < start) return '';
  return 'Possible gap · missing ID' + (end === start ? ' ' + start : 's ' + start + '–' + end);
}
