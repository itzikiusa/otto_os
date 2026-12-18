// Pure helpers for TopicDetail.svelte (scoped shortcuts, exact export
// hydration, produce draft revision comparison, and live-tail partition checks).
import { safeJsonParseResult } from '../../lib/safeJson.ts';
import type { KafkaMessage, MessageHeader } from '../../lib/api/types';

export interface ProduceDraftSnapshot {
  keyMode: 'absent' | 'value' | 'empty';
  key: string;
  keyBase64: boolean;
  valueMode: 'payload' | 'empty' | 'tombstone';
  value: string;
  valueBase64: boolean;
  partition: number | '';
  headers: MessageHeader[];
}

export function cloneProduceDraft(d: ProduceDraftSnapshot): ProduceDraftSnapshot {
  return {
    ...d,
    headers: d.headers.map((h) => ({ key: h.key, value: h.value })),
  };
}

export function produceDraftMatches(
  a: ProduceDraftSnapshot,
  b: ProduceDraftSnapshot,
): boolean {
  if (
    a.keyMode !== b.keyMode ||
    a.key !== b.key ||
    a.keyBase64 !== b.keyBase64 ||
    a.valueMode !== b.valueMode ||
    a.value !== b.value ||
    a.valueBase64 !== b.valueBase64 ||
    a.partition !== b.partition ||
    a.headers.length !== b.headers.length
  ) {
    return false;
  }
  for (let i = 0; i < a.headers.length; i++) {
    if (a.headers[i].key !== b.headers[i].key || a.headers[i].value !== b.headers[i].value) {
      return false;
    }
  }
  return true;
}

/** True only when ⌘Enter / Ctrl+Enter originates inside the active Produce form
 *  and is not already handled, repeated, or part of an IME composition. */
export function isScopedProduceShortcut(
  e: {
    metaKey: boolean;
    ctrlKey: boolean;
    altKey: boolean;
    key: string;
    defaultPrevented: boolean;
    repeat: boolean;
    isComposing: boolean;
    keyCode?: number;
  },
  insideForm: boolean,
): boolean {
  if (!insideForm) return false;
  if (e.defaultPrevented || e.repeat || e.isComposing || e.keyCode === 229) return false;
  return (e.metaKey || e.ctrlKey) && !e.altKey && e.key === 'Enter';
}

/** Freeze exact `(partition, offset)` coordinates for messages whose values were
 *  truncated in list preview mode so export hydrates those exact records. */
export function truncatedExportCoords(
  messages: KafkaMessage[],
): { partition: number; offset: number }[] {
  const seen = new Set<string>();
  const coords: { partition: number; offset: number }[] = [];
  for (const m of messages) {
    if (!m.value?.truncated) continue;
    const key = `${m.partition}:${m.offset}`;
    if (seen.has(key)) continue;
    seen.add(key);
    coords.push({ partition: m.partition, offset: m.offset });
  }
  return coords;
}

/** Merge hydrated full records back into the frozen displayed snapshot order. */
export function mergeHydratedExportMessages(
  snapshot: KafkaMessage[],
  hydrated: KafkaMessage[],
): { messages: KafkaMessage[]; missingTruncated: number } {
  const byCoord = new Map<string, KafkaMessage>();
  for (const m of hydrated) {
    byCoord.set(`${m.partition}:${m.offset}`, m);
  }
  let missingTruncated = 0;
  const messages = snapshot.map((m) => {
    if (!m.value?.truncated) return m;
    const full = byCoord.get(`${m.partition}:${m.offset}`);
    if (!full || full.value?.truncated) {
      missingTruncated++;
      return full ?? m;
    }
    return full;
  });
  return { messages, missingTruncated };
}

/** True when `tailOffsets` actually covers the currently selected partition filter
 *  (so switching to a partition with no cursor or back to All does not claim active). */
export function tailCoversSelection(
  partition: number | '',
  tailOffsets: ReadonlyMap<number, number>,
  seededPartition: number | '' | null,
  detailPartitions?: readonly { id: number }[],
): boolean {
  if (tailOffsets.size === 0) return false;
  if (partition !== '') {
    return tailOffsets.has(Number(partition));
  }
  if (seededPartition !== null && seededPartition !== '') {
    return false;
  }
  if (detailPartitions && detailPartitions.length > 0) {
    return detailPartitions.every((p) => tailOffsets.has(p.id));
  }
  return true;
}

export function parseSelectedJson(
  txt: string | undefined,
): { ok: true; value: unknown } | { ok: false } {
  if (!txt) return { ok: false };
  const trimmed = txt.trimStart();
  if (!trimmed) return { ok: false };
  const c = trimmed.charCodeAt(0);
  // Fast-path reject payloads that cannot be JSON before invoking JSON.parse.
  if (
    c !== 123 &&
    c !== 91 &&
    c !== 34 &&
    c !== 116 &&
    c !== 102 &&
    c !== 110 &&
    c !== 45 &&
    (c < 48 || c > 57)
  ) {
    return { ok: false };
  }
  const parsed = safeJsonParseResult(txt);
  return parsed.ok ? { ok: true, value: parsed.value } : { ok: false };
}

/** Strip ASCII whitespace and normalize URL-safe base64 (`-`/`_`) to standard (`+`/`/`). */
function normalizeBase64(b64: string): string {
  return b64.replace(/\s+/g, '').replace(/-/g, '+').replace(/_/g, '/');
}

/** Count decoded bytes without allocating a second copy of a large payload. */
export function base64ByteLength(b64: string): number {
  const clean = normalizeBase64(b64);
  if (!clean) return 0;
  const pad = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0;
  const unpadded = clean.length - pad;
  return Math.max(0, Math.floor((unpadded * 3) / 4));
}

/** Recover bytes from a hex display when the daemon omits raw_base64. */
export function decodeHexBytes(hex: string): Uint8Array | undefined {
  if (hex.length % 2 !== 0 || !/^[0-9a-f]+$/i.test(hex)) return undefined;
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return bytes;
}

export function formatHexDump(m: KafkaMessage): string {
  const val = m.value;
  if (!val) return '∅ (null / tombstone)';
  const MAX_HEX_BYTES = 4096;
  const MAX_B64_CHARS = 5464;
  let bytes: Uint8Array | undefined;
  let totalBytes = 0;
  // Above 256 KiB the daemon omits raw_base64. For binary formats the
  // display text still contains the bytes, encoded in the selected format.
  const b64 = val.raw_base64 ?? (val.format === 'base64' ? val.text : undefined);
  if (b64) {
    try {
      const clean = normalizeBase64(b64);
      totalBytes = base64ByteLength(clean);
      let slice = clean.length > MAX_B64_CHARS ? clean.slice(0, MAX_B64_CHARS) : clean;
      const rem = slice.length % 4;
      if (rem === 2) slice += '==';
      else if (rem === 3) slice += '=';
      const bin = atob(slice);
      const take = Math.min(bin.length, MAX_HEX_BYTES);
      bytes = new Uint8Array(take);
      for (let i = 0; i < take; i++) bytes[i] = bin.charCodeAt(i);
    } catch {
      // Fall back to display text for malformed input.
    }
  } else if (val.format === 'hex' && val.text.length % 2 === 0) {
    bytes = decodeHexBytes(val.text.slice(0, MAX_HEX_BYTES * 2));
    if (bytes) totalBytes = val.text.length / 2;
  }
  if (!bytes) {
    // Include a possible trailing surrogate pair and count the rest without
    // allocating an encoded copy of the whole message.
    const encoded = new TextEncoder().encode(val.text.slice(0, MAX_HEX_BYTES + 1));
    bytes = encoded.subarray(0, MAX_HEX_BYTES);
    totalBytes = encoded.length;
    if (val.text.length > MAX_HEX_BYTES + 1) {
      totalBytes = 0;
      for (const ch of val.text) {
        const code = ch.codePointAt(0)!;
        totalBytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
      }
    }
  }
  if (bytes.length === 0) return '(0 bytes)';
  const maxBytes = Math.min(bytes.length, MAX_HEX_BYTES);
  const lines: string[] = [];
  for (let off = 0; off < maxBytes; off += 16) {
    const addr = off.toString(16).padStart(6, '0');
    const hexParts: string[] = [];
    let ascii = '';
    for (let j = 0; j < 16; j++) {
      if (off + j < maxBytes) {
        const b = bytes[off + j];
        hexParts.push(b.toString(16).padStart(2, '0'));
        ascii += b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : '.';
      } else {
        hexParts.push('  ');
        ascii += ' ';
      }
    }
    lines.push(
      `${addr}  ${hexParts.slice(0, 8).join(' ')}  ${hexParts.slice(8).join(' ')}  |${ascii}|`,
    );
  }
  if (totalBytes > maxBytes) {
    lines.push(`… (${totalBytes - maxBytes} more bytes truncated in hex view)`);
  }
  return lines.join('\n');
}

export function validateConsumeInputs(
  limit: number,
  startMode: 'latest' | 'beginning' | 'offset' | 'timestamp',
  startOffset: number,
  startTs: string,
): string {
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > 5000) {
    return 'Choose a whole message limit from 1 to 5000.';
  }
  if (startMode === 'offset' && (!Number.isSafeInteger(startOffset) || startOffset < 0)) {
    return 'Enter a nonnegative whole offset.';
  }
  if (startMode === 'timestamp' && (!startTs || !Number.isFinite(new Date(startTs).getTime()))) {
    return 'Choose a valid start time.';
  }
  return '';
}

export function getProduceJsonState(
  pValueMode: 'payload' | 'empty' | 'tombstone',
  pValueBase64: boolean,
  pValue: string,
): 'none' | 'valid' | 'invalid' {
  if (pValueMode !== 'payload' || pValueBase64) return 'none';
  const t = pValue.trim();
  if (!t) return 'none';
  if (!t.startsWith('{') && !t.startsWith('[') && !t.startsWith('"')) {
    return safeJsonParseResult(t).ok ? 'valid' : 'none';
  }
  return safeJsonParseResult(t).ok ? 'valid' : 'invalid';
}
