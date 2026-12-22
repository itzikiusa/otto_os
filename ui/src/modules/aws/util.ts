import { getCollator, getNumberFormat } from '../../lib/intlCache.ts';
import { safeJsonParseResult } from '../../lib/safeJson.ts';
// Small formatting helpers shared by the AWS console views.

import type { AwsIdentity, S3ListObjectsResp, S3Object } from '../../lib/api/types';
import { formatBytes } from '../../lib/metric-format';
import { rel } from '../../lib/stores/now.svelte';

/** Cached locale collator & integer formatter shared across AWS views (avoids per-render Intl allocations). */
export const AWS_COLLATOR = getCollator();
export const AWS_INT_FMT = getNumberFormat();

/** The accounts' sign-in check: past the daemon's 10-minute snapshot even with
 *  the poller's -10% jitter, and no slower than that while it fails. */
export const SIGN_IN_POLL = { ms: 11.5 * 60_000, immediate: false, maxBackoff: 1 };

/** 1234567 → "1.2 MB" — the shared formatter (lib/metric-format). */
export const fmtBytes = (n: number | null | undefined): string => formatBytes(n);

/** ISO timestamp → "3m ago" / "2d ago" — the shared reactive `rel()` (falls
 *  back to the date for old items); "—" when unknown, the raw text when
 *  unparseable. */
export function fmtAgo(iso: string | null | undefined): string {
  if (!iso) return '—';
  return Number.isNaN(Date.parse(iso)) ? iso : rel(iso);
}

/** ISO → local "YYYY-MM-DD HH:MM". */
export function fmtDate(iso: string | null | undefined): string {
  if (!iso) return '—';
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return iso;
  const d = new Date(t);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

export function fmtLogTimestamp(ms: number): string {
  const d = new Date(ms);
  const p = (n: number, w = 2) => String(n).padStart(w, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

export function formatLogMessage(msg: string): { json: boolean; text: string } {
  const t = msg.trim();
  if (t.startsWith('{') || t.startsWith('[')) {
    const parsed = safeJsonParseResult(t);
    if (parsed.ok) return { json: true, text: JSON.stringify(parsed.value, null, 2) };
    // not JSON — show as-is
  }
  return { json: false, text: msg };
}

/** ms → "1.2 s" / "340 ms". */
export function fmtMs(ms: number | null | undefined): string {
  if (ms == null) return '—';
  return ms >= 1000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.round(ms)} ms`;
}

/** Athena pricing: $5 per TB scanned (10 MB minimum per query). */
export function athenaCostUsd(bytes: number | null | undefined): string {
  if (bytes == null) return '—';
  const billed = Math.max(bytes, 10 * 1024 * 1024);
  const usd = (billed / 1024 ** 4) * 5;
  return usd < 0.01 ? `<$0.01` : `$${usd.toFixed(usd < 1 ? 3 : 2)}`;
}

/** The role / user name out of a caller ARN
 *  (`arn:aws:sts::123:assumed-role/Admin/session` → `Admin`). */
export function roleFromArn(identity: AwsIdentity | null | undefined): string {
  const arn = identity?.arn ?? '';
  const tail = arn.split(':').pop() ?? '';
  const parts = tail.split('/');
  if (parts[0] === 'assumed-role' || parts[0] === 'role' || parts[0] === 'user') {
    return parts[1] ?? tail;
  }
  return tail || '—';
}

/** Pretty-print JSON text when it parses; otherwise return it unchanged. */
export function prettyJson(text: string): string {
  const parsed = safeJsonParseResult(text);
  return parsed.ok ? JSON.stringify(parsed.value, null, 2) : text;
}

/** Build the S3 object-browser route, placing the prefix in its own encoded
 *  segment so `&`, `?`, `=` and `/` inside folder names never collide with
 *  query delimiters after router segment decoding. */
export function s3Route(accountId: string, bucket: string, prefix = ''): string {
  if (!bucket) return `aws/${encodeURIComponent(accountId)}/s3`;
  const base = `aws/${encodeURIComponent(accountId)}/s3/${encodeURIComponent(bucket)}`;
  return prefix ? `${base}/${encodeURIComponent(prefix)}` : base;
}

function safeDecodeSeg(seg: string): string {
  try {
    return decodeURIComponent(seg);
  } catch {
    return seg;
  }
}

/** Parse the `?prefix=` deep-link tail out of a legacy bucket segment.
 *  When `rawHash` is supplied (the undecoded `window.location.hash`), query
 *  delimiters are split BEFORE decoding so legacy links containing `%26` (`&`)
 *  still resolve to the exact prefix. */
export function splitBucketSegment(seg: string | undefined, rawHash?: string): [string, string] {
  if (rawHash) {
    const rawParts = rawHash.replace(/^#\/?/, '').split('/');
    if (rawParts[0] === 'aws' && rawParts[2] === 's3') {
      if (rawParts.length >= 5 && rawParts[4] !== '') {
        return [safeDecodeSeg(rawParts[3] ?? ''), safeDecodeSeg(rawParts[4])];
      }
      const rawSeg = rawParts[3] ?? '';
      const rq = rawSeg.indexOf('?');
      if (rq >= 0) {
        const b = safeDecodeSeg(rawSeg.slice(0, rq));
        const params = new URLSearchParams(rawSeg.slice(rq + 1));
        return [b, params.get('prefix') ?? ''];
      }
    }
  }
  if (!seg) return ['', ''];
  const q = seg.indexOf('?');
  if (q < 0) return [seg, ''];
  const bucket = seg.slice(0, q);
  const query = seg.slice(q + 1);
  // `prefix` is the sole query param on legacy S3 routes; if already decoded
  // without `rawHash`, keep any embedded `&` that isn't another param.
  if (query.startsWith('prefix=')) return [bucket, query.slice('prefix='.length)];
  const m = /(?:^|&)prefix=([^&]*)/.exec(query);
  return [bucket, m ? m[1] : ''];
}

/** Resolve `[bucket, prefix]` from router segments, preferring the dedicated
 *  prefix segment (`parts[4]`) and falling back to legacy `?prefix=` links. */
export function parseS3Route(parts: readonly string[], rawHash?: string): [string, string] {
  if (parts[4]) return [parts[3] ?? '', parts[4]];
  return splitBucketSegment(parts[3], rawHash);
}

/** A daemon/CLI error made readable for an inline error state: drops the
 *  daemon's error-kind prefix ("invalid: ") and the CLI's "An error occurred
 *  (Code) when calling the Op operation:" boilerplate, keeps the code, and
 *  points credential failures at the fix. Display only — `isLoginRequired`
 *  still reads the raw text. */
export function awsErrorText(raw: string | null | undefined): string {
  let s = (raw ?? '').trim().replace(/^[a-z_]+:\s+/, '');
  const m = /An error occurred \(([^)]+)\) when calling the (\w+) operation:\s*([\s\S]*)/.exec(s);
  if (m) {
    const code = m[1];
    s = `${m[3].trim().replace(/\.?$/, '.')} (${code})`;
    if (/InvalidAccessKeyId|AuthFailure|InvalidClientTokenId|SignatureDoesNotMatch|UnrecognizedClient/.test(code)) {
      s += ' Check this account’s access keys: right-click it in the list and choose Edit account…';
    } else if (/ExpiredToken/.test(code)) {
      s += ' The session expired: sign in again.';
    }
  }
  return s;
}


/** Merge a freshly re-read FIRST page of an S3 listing over what is loaded
 *  (first page plus any "Load more" pages), so an auto-refresh updates the
 *  head without dropping the pages the user paged in (I9). S3 lists keys and
 *  common prefixes in one lexicographic order, so the fresh page is
 *  authoritative up to its last key; loaded entries past that are kept. A
 *  complete fresh page (not truncated) replaces everything. */
export function mergeS3Head(
  loaded: { prefixes: string[]; objects: S3Object[] },
  fresh: S3ListObjectsResp,
): { prefixes: string[]; objects: S3Object[] } {
  if (!fresh.is_truncated) return { prefixes: fresh.prefixes, objects: fresh.objects };
  let edge = '';
  for (const p of fresh.prefixes) if (p > edge) edge = p;
  for (const o of fresh.objects) if (o.key > edge) edge = o.key;
  const seenP = new Set(fresh.prefixes);
  const seenO = new Set(fresh.objects.map((o) => o.key));
  return {
    prefixes: fresh.prefixes.concat(loaded.prefixes.filter((p) => p > edge && !seenP.has(p))),
    objects: fresh.objects.concat(loaded.objects.filter((o) => o.key > edge && !seenO.has(o.key))),
  };
}

/** Route to the CloudWatch Logs view, optionally preselecting a log group (or,
 *  with a trailing `/`, a group-name prefix) in a region:
 *  `#/aws/<id>/logs/<group>/<region>` (the group is one encoded segment). */
export function logsRoute(accountId: string, group?: string, region?: string): string {
  let r = `aws/${accountId}/logs`;
  if (group) r += `/${encodeURIComponent(group)}`;
  if (group && region) r += `/${encodeURIComponent(region)}`;
  return r;
}

/** Activate and focus enabled service tabs (shared roving-tabindex keyboard). */
export { onTabKey as serviceTabKey } from '../../lib/tabKeys';
