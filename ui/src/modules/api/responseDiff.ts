// Pure response-diff helpers for API Client ("Pin baseline" & "Diff vs previous").
// Formats JSON with canonical alphabetical key ordering so structural API
// regressions stand out immediately without noisy key-order churn.

import { parseResponsePath } from './responseSearch.ts';
import { formatResponseTextSize } from './responseKind.ts';
import { safeJsonParseResult } from '../../lib/safeJson.ts';

export interface ResponseSnapshot {
  status: number;
  status_text: string;
  duration_ms: number;
  size_bytes: number;
  content_type: string | null;
  body: string;
  truncated?: boolean;
  too_large?: boolean;
  label: string;
  capturedAt: number;
  timings?: { label: string; ms: number }[];
}

export const DIFF_MAX_CHARS = 256 * 1024;

/** Recursively sort object keys alphabetically while preserving array order. */
export function canonicalizeJson(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonicalizeJson);
  if (value !== null && typeof value === 'object') {
    const src = value as Record<string, unknown>;
    const out: Record<string, unknown> = {};
    for (const k of Object.keys(src).sort()) out[k] = canonicalizeJson(src[k]);
    return out;
  }
  return value;
}

/** Lossless-number JSON AST so object keys can be canonicalized without losing
 *  64-bit integer IDs (`9007199254740993` vs `9007199254740992`) or decimal
 *  formatting (`1.10` vs `1.1`) through IEEE-754 `JSON.parse`. Strings and
 *  keys are re-encoded from their decoded value and a duplicate key keeps its
 *  last value (as `JSON.parse` does), so semantically equal bodies (`"\u0041"`
 *  vs `"A"`) don't diff. */
type JsonNode =
  | { kind: 'raw'; raw: string }
  | { kind: 'array'; items: JsonNode[] }
  | { kind: 'object'; entries: [string, JsonNode][] }; // [decodedKey, val]

const MAX_DIFF_JSON_DEPTH = 64;
const MAX_DIFF_FORMAT_CHARS = 2 * 1024 * 1024;

function parseJsonLossless(src: string): JsonNode | null {
  let i = 0;
  const len = src.length;
  const skipWs = (): void => {
    while (i < len && (src[i] === ' ' || src[i] === '\t' || src[i] === '\r' || src[i] === '\n')) i++;
  };
  const parseStringToken = (): string | null => {
    if (src[i] !== '"') return null;
    const start = i++;
    while (i < len) {
      const c = src[i++];
      if (c === '\\') {
        if (i >= len) return null;
        if (src[i] === 'u') {
          if (i + 5 > len) return null;
          i += 5;
        } else {
          i++;
        }
      } else if (c === '"') {
        const parsed = safeJsonParseResult<string>(src.slice(start, i));
        return parsed.ok ? parsed.value : null;
      } else if (c.charCodeAt(0) < 0x20) {
        return null;
      }
    }
    return null;
  };
  const parseValue = (depth: number): JsonNode | null => {
    skipWs();
    if (i >= len || depth > MAX_DIFF_JSON_DEPTH) return null;
    const ch = src[i];
    if (ch === '"') {
      const s = parseStringToken();
      return s === null ? null : { kind: 'raw', raw: JSON.stringify(s) };
    }
    if (ch === '{') {
      i++;
      skipWs();
      const entries: [string, JsonNode][] = [];
      const at = new Map<string, number>();
      if (src[i] === '}') { i++; return { kind: 'object', entries }; }
      while (i < len) {
        skipWs();
        const k = parseStringToken();
        if (k === null) return null;
        skipWs();
        if (src[i] !== ':') return null;
        i++;
        const v = parseValue(depth + 1);
        if (!v) return null;
        const dup = at.get(k);
        if (dup === undefined) { at.set(k, entries.length); entries.push([k, v]); }
        else entries[dup] = [k, v];
        skipWs();
        if (src[i] === ',') { i++; continue; }
        if (src[i] === '}') { i++; return { kind: 'object', entries }; }
        return null;
      }
      return null;
    }
    if (ch === '[') {
      i++;
      skipWs();
      const items: JsonNode[] = [];
      if (src[i] === ']') { i++; return { kind: 'array', items }; }
      while (i < len) {
        const v = parseValue(depth + 1);
        if (!v) return null;
        items.push(v);
        skipWs();
        if (src[i] === ',') { i++; continue; }
        if (src[i] === ']') { i++; return { kind: 'array', items }; }
        return null;
      }
      return null;
    }
    if (src.startsWith('true', i)) { i += 4; return { kind: 'raw', raw: 'true' }; }
    if (src.startsWith('false', i)) { i += 5; return { kind: 'raw', raw: 'false' }; }
    if (src.startsWith('null', i)) { i += 4; return { kind: 'raw', raw: 'null' }; }
    // Number token (exact JSON grammar)
    const m = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(src.slice(i));
    if (m) {
      i += m[0].length;
      return { kind: 'raw', raw: m[0] };
    }
    return null;
  };
  const root = parseValue(0);
  if (!root) return null;
  skipWs();
  return i === len ? root : null;
}

function formatJsonNode(node: JsonNode, canonicalJson: boolean, maxOut = MAX_DIFF_FORMAT_CHARS): string | null {
  const parts: string[] = [];
  let outLen = 0;
  const push = (s: string): boolean => {
    outLen += s.length;
    if (outLen > maxOut) return false;
    parts.push(s);
    return true;
  };
  const emit = (n: JsonNode, depth: number): boolean => {
    if (n.kind === 'raw') return push(n.raw);
    if (n.kind === 'array') {
      if (n.items.length === 0) return push('[]');
      if (!push('[\n')) return false;
      const pad = '  '.repeat(depth + 1);
      for (let idx = 0; idx < n.items.length; idx++) {
        if (!push(pad) || !emit(n.items[idx], depth + 1)) return false;
        if (!push(idx + 1 < n.items.length ? ',\n' : '\n')) return false;
      }
      return push(`${'  '.repeat(depth)}]`);
    }
    if (n.entries.length === 0) return push('{}');
    const entries = canonicalJson
      ? [...n.entries].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
      : n.entries;
    if (!push('{\n')) return false;
    const pad = '  '.repeat(depth + 1);
    for (let idx = 0; idx < entries.length; idx++) {
      const [key, val] = entries[idx];
      if (!push(`${pad}${JSON.stringify(key)}: `) || !emit(val, depth + 1)) return false;
      if (!push(idx + 1 < entries.length ? ',\n' : '\n')) return false;
    }
    return push(`${'  '.repeat(depth)}}`);
  };
  return emit(node, 0) ? parts.join('') : null;
}

/** Format a response body for line/word/split diffing. When `canonicalJson` is
 *  enabled and the body parses as JSON (within `maxChars`), keys are sorted
 *  recursively while preserving exact numeric tokens (including 64-bit IDs). */
export function formatForDiff(
  body: string,
  contentType: string | null,
  canonicalJson = true,
  maxChars = DIFF_MAX_CHARS,
): { text: string; isJson: boolean; truncated: boolean } {
  if (body.length > maxChars) {
    // The cap counts UTF-16 units. Back up if it cuts a surrogate pair in half.
    const splitsPair = (body.codePointAt(maxChars - 1) ?? 0) > 0xffff;
    const prefix = body.slice(0, splitsPair ? maxChars - 1 : maxChars);
    return {
      text: `${prefix}\n… (truncated at ${formatResponseTextSize(prefix)} for diff)`,
      isJson: false,
      truncated: true,
    };
  }
  const t = body.trim();
  const maybeJson =
    (contentType != null && /\bjson\b/i.test(contentType)) ||
    (t.startsWith('{') && t.endsWith('}')) ||
    (t.startsWith('[') && t.endsWith(']'));
  if (maybeJson && t.length > 0) {
    const ast = parseJsonLossless(t);
    if (ast) {
      const formatted = formatJsonNode(ast, canonicalJson);
      if (formatted !== null) {
        return { text: formatted, isJson: true, truncated: false };
      }
    }
  }
  return { text: body, isJson: false, truncated: false };
}

/** Redact exact paths in a fresh, lossless tree. Refuse the entire copy when
 *  a requested path cannot be resolved or formatting exceeds its budget. */
export function redactedExcerpt(body: string, paths: string[]): string | null {
  if (!paths.length) return null;
  const root = parseJsonLossless(body);
  if (!root) return null;
  const targets: JsonNode[] = [];
  for (const path of paths) {
    let target: JsonNode | undefined = root;
    for (const part of parseResponsePath(path)) {
      if (typeof part === 'number') target = target.kind === 'array' ? target.items[part] : undefined;
      else target = target.kind === 'object' ? target.entries.find(([key]) => key === part)?.[1] : undefined;
      if (!target) return null;
    }
    targets.push(target);
  }
  for (const target of targets) Object.assign(target, { kind: 'raw', raw: '"[REDACTED]"' });
  return formatJsonNode(root, false);
}

export interface FormattedDiffBody {
  text: string;
  isJson: boolean;
  truncated: boolean;
}

export interface ResponseDelta {
  statusChanged: boolean;
  statusFrom: number;
  statusTo: number;
  durationDeltaMs: number;
  sizeDeltaBytes: number;
  identical: boolean;
  /** True when either response was already truncated by the daemon/history or
   *  cut at `DIFF_MAX_CHARS`, so matching text only proves equality of the
   *  compared prefix (UX #77). */
  comparedTruncated: boolean;
}

/** Compute compact status, latency, size, and formatted-body equality deltas.
 *  Accepts pre-formatted bodies so callers avoid running `formatForDiff` twice. */
export function summarizeResponseDelta(
  before: ResponseSnapshot,
  after: ResponseSnapshot,
  canonicalJson = true,
  preformatted?: { before: FormattedDiffBody; after: FormattedDiffBody },
): ResponseDelta {
  const b = preformatted?.before ?? formatForDiff(before.body, before.content_type, canonicalJson);
  const a = preformatted?.after ?? formatForDiff(after.body, after.content_type, canonicalJson);
  const comparedTruncated = Boolean(before.truncated || after.truncated || b.truncated || a.truncated);
  return {
    statusChanged: before.status !== after.status,
    statusFrom: before.status,
    statusTo: after.status,
    durationDeltaMs: after.duration_ms - before.duration_ms,
    sizeDeltaBytes: after.size_bytes - before.size_bytes,
    identical: !before.too_large && !after.too_large && b.text === a.text,
    comparedTruncated,
  };
}

/** Create a comparable snapshot from an API response object. */
export function snapshotFromResponse(
  r: {
    status: number;
    status_text: string;
    duration_ms: number;
    size_bytes: number;
    content_type: string | null;
    body: string;
    truncated?: boolean;
    too_large?: boolean;
    trace?: { label: string; ms: number | null; level: string }[];
  },
  label: string,
  capturedAt = Date.now(),
): ResponseSnapshot {
  return {
    status: r.status,
    status_text: r.status_text,
    duration_ms: r.duration_ms,
    size_bytes: r.size_bytes,
    content_type: r.content_type,
    body: r.body,
    truncated: r.truncated,
    too_large: r.too_large,
    label,
    capturedAt,
    timings: r.trace?.flatMap(t => t.level === 'timing' && t.ms != null ? [{ label: t.label, ms: t.ms }] : []),
  };
}

export function compareTimings(before: ResponseSnapshot, after: ResponseSnapshot) {
  const phases = ['DNS', 'Connection', 'Connection + TLS', 'Waiting (TTFB)', 'Downloaded',
    'DNS (reported)', 'Connection (reported)', 'TLS (reported)', 'Server (reported)'];
  return phases.map(label => {
    const previous = before.timings?.find(t => t.label === label)?.ms;
    const current = after.timings?.find(t => t.label === label)?.ms;
    return { label, previous, current, delta: previous == null || current == null ? null : current - previous };
  }).filter(row => row.previous != null || row.current != null || ['DNS','Connection','TLS (reported)','Server (reported)'].includes(row.label));
}

interface HistoryIdentity {
  method: string;
  url: string;
  requestId?: string | null;
  recordedAt?: string;
  workspaceId?: string;
  before: number;
}
interface HistoryCandidate {
  method: string;
  url: string;
  request_id: string | null;
  executed_at: string;
  status: number | null;
  workspace_id: string;
}

/** Newest-first history summaries. A recorded failure is its own anchor,
 * including its original workspace and resolved URL. Never use a newer send,
 * a different saved request or a similar-looking endpoint. */
export function previousSuccessfulRequest<T extends HistoryCandidate>(rows: T[], identity: HistoryIdentity): T | undefined {
  const sameMethod = (r: T) => r.method.toUpperCase() === identity.method.toUpperCase();
  const anchors = identity.recordedAt ? rows.filter(r => sameMethod(r) && r.executed_at === identity.recordedAt) : [];
  if (anchors.length > 1) return undefined;
  const anchor = anchors[0];
  const requestId = anchor?.request_id ?? identity.requestId;
  const before = identity.recordedAt ? Date.parse(identity.recordedAt) : identity.before;
  const url = anchor?.url ?? identity.url;
  return rows.find(row => {
    if (identity.workspaceId && row.workspace_id !== identity.workspaceId) return false;
    if (row.status == null || row.status < 200 || row.status >= 300 || !sameMethod(row)) return false;
    if (!(Date.parse(row.executed_at) < before) || (anchor && anchor.workspace_id !== row.workspace_id)) return false;
    if (row.request_id) return row.request_id === requestId;
    return row.url === url;
  });
}

export interface TabDiffState {
  lastSuccess: ResponseSnapshot | null;
  latest: ResponseSnapshot | null;
  previous: ResponseSnapshot | null;
  pinned: ResponseSnapshot | null;
}

/** Bounded per-tab tracker for previous and pinned baseline responses. */
export class ResponseDiffHistory {
  private readonly map = new Map<string, TabDiffState>();
  private readonly maxTabs: number;

  constructor(maxTabs = 24) {
    this.maxTabs = maxTabs;
  }

  private ensure(tabKey: string): TabDiffState {
    let entry = this.map.get(tabKey);
    if (!entry) {
      entry = { latest: null, previous: null, pinned: null, lastSuccess: null };
      this.map.set(tabKey, entry);
      if (this.map.size > this.maxTabs) {
        const oldest = this.map.keys().next().value;
        if (oldest !== undefined) this.map.delete(oldest);
      }
    }
    return entry;
  }

  /** Record a response observation for `tabKey`. If `ref` is a new response
   *  object (distinct from the previous observation), shifts prior `latest`
   *  into `previous`. Returns the updated state. */
  observe(tabKey: string, snap: ResponseSnapshot, live = true): TabDiffState {
    const st = this.ensure(tabKey);
    if (st.latest && st.latest !== snap) {
      st.previous = { ...st.latest, label: 'Previous' };
    }
    if (live && snap.status >= 200 && snap.status < 300) {
      st.lastSuccess = { ...snap, label: 'Last success in this tab' };
    }
    st.latest = snap;
    return st;
  }

  pin(tabKey: string, snap: ResponseSnapshot): TabDiffState {
    const st = this.ensure(tabKey);
    st.pinned = { ...snap, label: 'Pinned baseline' };
    return st;
  }

  unpin(tabKey: string): TabDiffState {
    const st = this.ensure(tabKey);
    st.pinned = null;
    return st;
  }

  get(tabKey: string): TabDiffState {
    return this.map.get(tabKey) ?? { latest: null, previous: null, pinned: null, lastSuccess: null };
  }

  /** Drop tabs that are no longer open so closed tabs do not retain large bodies. */
  prune(liveTabKeys: ReadonlySet<string>): void {
    for (const k of this.map.keys()) {
      if (!liveTabKeys.has(k)) this.map.delete(k);
    }
  }
}
