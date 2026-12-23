// Minimal fetch wrapper for /api/v1 + WS URL helper.

import type {
  Problem, ImportReq, ImportResult, DbAssistReq, DbAssistResp, DbAssistSummaryResp, DbCloseResp,
  ImportSource, SourceStatus, ImportScanResult, ImportCreateReq, ImportCreateResult,
  Finding, FindingDetail, FindingActionResp, RepoRule, ReviewProofPack, ReviewProofPackExport,
} from './types';
import { apiComponent, clientSpanName, startMeasurement, type SpanParent } from '../telemetry';
import { daemonReads } from '../daemonReads';
import { serviceHealth } from '../stores/serviceHealth.svelte';
import { inheritedLane, type Lane } from './lane';
import { withOrigin } from './origin';
import { lsGet, lsRemove, lsSet, ssGet, ssRemove, ssSet } from '../storage';
import { safeJsonParseObject, safeJsonParseResult } from '../safeJson.ts';

export class ApiError extends Error {
  code: string;
  status: number;
  constructor(status: number, problem: Problem) {
    super(problem.message);
    this.code = problem.code;
    this.status = status;
  }
}

/** Remote git provider endpoints (GitHub/Bitbucket/GitLab) — the only 5xx allowed to raise the global outage banner. */
function isProviderPath(path: string): boolean {
  return /\/repos\/[^/]+\/(prs|collaborators)([/?]|$)/.test(path);
}

function defaultBase(): string {
  // Remote Otto can serve its own UI on any port, including Vite's default.
  // Never point that page's sign-in or sockets at the visiting computer.
  const localDev = location.port === '5173' && location.protocol === 'http:' &&
    ['localhost', '127.0.0.1', '[::1]'].includes(location.hostname);
  if (localDev || location.protocol === 'tauri:' || location.protocol === 'file:') {
    return 'http://127.0.0.1:7700';
  }
  return location.origin;
}

const IMP_TOKEN_KEY = 'otto_imp_token';
// Cache token and base URL to avoid WebStorage IPC. Setters and cross-tab storage events invalidate them.
let cachedBaseUrl: string | undefined;
let cachedToken: string | null | undefined;
let impTokenMem: string | null | undefined;

if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
  window.addEventListener('storage', (e: StorageEvent) => {
    if (e.key === null || e.key === 'otto_base') cachedBaseUrl = undefined;
    if (e.key === null || e.key === 'otto_token') cachedToken = undefined;
    if (e.key === null || e.key === IMP_TOKEN_KEY) impTokenMem = undefined;
  });
}

export function baseUrl(): string {
  // Native app + remote browser both talk to the daemon. When the SPA is
  // served BY the daemon, same-origin works; the localStorage override is for
  // dev mode (vite on :5173, daemon on :7700).
  if (cachedBaseUrl === undefined) cachedBaseUrl = lsGet('otto_base') ?? defaultBase();
  return cachedBaseUrl;
}

/** Show the destination even before /meta replies. A development override
 *  may include a path or userinfo, neither belongs in the UI or a cache key. */
export function daemonOrigin(): string {
  try {
    return new URL(baseUrl(), location.href).origin;
  } catch {
    return '';
  }
}

export function setBaseUrl(url: string | null): void {
  if (url === null) lsRemove('otto_base');
  else lsSet('otto_base', url);
  cachedBaseUrl = url ?? defaultBase();
}

/** This tab's impersonation bearer, or null when not impersonating (S13-303). */
export function getImpersonationToken(): string | null {
  if (impTokenMem === undefined) impTokenMem = ssGet(IMP_TOKEN_KEY);
  return impTokenMem;
}

/** Start (token) or end (null) THIS tab's impersonation without touching `otto_token`. */
export function setImpersonationToken(token: string | null): void {
  impTokenMem = token;
  if (token === null) ssRemove(IMP_TOKEN_KEY);
  else ssSet(IMP_TOKEN_KEY, token);
  if (typeof window !== 'undefined' && typeof Event === 'function') window.dispatchEvent(new Event('otto:auth-changed'));
}

/** Bearer every request sends: this tab's impersonation token, else the shared sign-in token. */
export function getToken(): string | null {
  const imp = getImpersonationToken();
  if (imp !== null) return imp;
  if (cachedToken === undefined) cachedToken = lsGet('otto_token');
  return cachedToken;
}

export function setToken(token: string | null): void {
  cachedToken = token;
  if (token === null) lsRemove('otto_token');
  else lsSet('otto_token', token);
  if (typeof window !== 'undefined' && typeof Event === 'function') window.dispatchEvent(new Event('otto:auth-changed'));
}

/** Window event fired when a request with a stored token returns 401 (auth store confirms via /auth/me). */
export const UNAUTHORIZED_EVENT = 'otto:unauthorized';

// Request lanes (TRANSPORT_PLAN §3d/§4): `bg`/`long` ride `alt_loopback_base` when advertised,
// leaving `127.0.0.1` free for `int` (interactive). `bg` is capped per doc (`BG_MAX`) and app-wide.

export type { Lane } from './lane';

/** Paths that hold a socket for seconds (matched against the `/api/v1`-relative path). */
export const LONG_PATHS: readonly RegExp[] = [
  /^\/repos\/[^/]+\/(fetch|pull|push|prs|collaborators|overview|stashes|push-target|pull-mode|push-outlook|commits|log|refs|status|commit|merge|checkout|stash|blame|rebase-preview|rebase|bisect|reflog|submodules|worktrees)([/?]|$)/,
  /^\/git\/focus\/prs([/?]|$)/,
  /^\/auth\/provider-accounts\/[^/]+\/status([/?]|$)/,
  /^\/sessions\/[^/]+\/wait([/?]|$)/,
  /(^|\/)(k8s|aws)\//,
  /^\/brokers\/clusters\/[^/]+\/[^?]/,
  /^\/connections\/[^/]+\/db\/(capabilities|query|nl-to-sql|assist|explain|test|search-objects|schema|schema\/children|schema\/counts|object|schema-graph|completion|query-status|processes|export|import|multirun)([/?]|$)/,
  /^\/connections\/[^/]+\/(open|test|sftp)([/?]|$)/,
  /^\/db\/widgets\/[^/]+\/run([/?]|$)/,
  /^\/workspaces\/[^/]+\/(api-client\/execute|search|vault\/vaults\/[^/]+\/search)([/?]|$)/,
  /^\/(issue|usage)\//,
  /^\/(telemetry\/navigation|mcp\/approvals|admin\/secrets\/status|plugins|security-posture)([/?]|$)/,
];

export function isLongPath(path: string): boolean {
  return LONG_PATHS.some((re) => re.test(path));
}

// ---- Alias host (suspended on network failure, re-probed with 5s→60s backoff) ----

const ALT_RETRY_MIN_MS = 5_000;
const ALT_RETRY_MAX_MS = 60_000;
let altBase: string | null = null;
let altSuspended = false;
let altRetryMs = ALT_RETRY_MIN_MS;
let altProbeTimer: ReturnType<typeof setTimeout> | null = null;

function clearAltProbe(): void {
  if (altProbeTimer !== null) clearTimeout(altProbeTimer);
  altProbeTimer = null;
}

/** Adopt (or drop) the daemon's advertised second loopback base. Accepted only
 *  when the interactive base is the loopback IP, the alias is a loopback host
 *  on the SAME port and a DIFFERENT host (else it is not a separate pool).
 *  Re-arming clears any suspension and its backoff. */
export function setAltLoopbackBase(alt: string | null | undefined): void {
  clearAltProbe();
  altBase = null;
  altSuspended = false;
  altRetryMs = ALT_RETRY_MIN_MS;
  if (!alt) return;
  try {
    const b = new URL(baseUrl());
    const a = new URL(alt);
    // A daemon-served page allows 'self' and a specific localhost alias
    // (otto-server/spa.rs). On a custom port the browser blocks that second
    // origin, including background writes that cannot safely be replayed.
    if (location.origin === b.origin && a.origin !== 'http://localhost:7700') return;
    const loopback = ['localhost', '127.0.0.1', '[::1]'];
    if (
      a.protocol === b.protocol &&
      b.hostname === '127.0.0.1' &&
      loopback.includes(a.hostname) &&
      a.hostname !== b.hostname &&
      a.port === b.port
    ) {
      altBase = `${a.protocol}//${a.host}`;
    }
  } catch {
    /* malformed — single-host transport */
  }
}

/** Stop using the alias until a probe (`probeAfterMs`) or a re-arm restores
 *  it. The events client calls this when its socket drops: the daemon may be
 *  restarting, and the next one may not hold the alias. */
export function suspendAltLoopback(probeAfterMs?: number): void {
  if (!altBase) return;
  altSuspended = true;
  clearAltProbe();
  if (probeAfterMs !== undefined) scheduleAltProbe(probeAfterMs);
}

/** Same daemon is back (socket reconnected, unchanged boot id): probe the
 *  alias now instead of waiting out its backoff. */
export function resumeAltLoopback(): void {
  if (altBase && altSuspended) scheduleAltProbe(0);
}

/** `active` | `suspended` | `none` (diagnostics / tests). */
export function altLoopbackState(): 'active' | 'suspended' | 'none' {
  return altBase ? (altSuspended ? 'suspended' : 'active') : 'none';
}

function scheduleAltProbe(ms: number): void {
  clearAltProbe();
  altProbeTimer = setTimeout(() => void probeAlt(), ms);
}

async function probeAlt(): Promise<void> {
  altProbeTimer = null;
  const alt = altBase;
  if (!alt || !altSuspended) return;
  let ok = false;
  try {
    const resp = await fetch(`${alt}/api/v1/health`, { cache: 'no-store' });
    ok = resp.ok && ((await resp.json()) as { ok?: unknown } | null)?.ok === true;
  } catch {
    ok = false;
  }
  // Re-armed / dropped meanwhile: that decision wins.
  if (alt !== altBase || !altSuspended) return;
  if (ok) {
    altSuspended = false;
  } else {
    scheduleAltProbe(altRetryMs);
    altRetryMs = Math.min(altRetryMs * 2, ALT_RETRY_MAX_MS);
  }
}

function altNetworkFailure(alt: string): void {
  if (alt !== altBase || altSuspended) return;
  altSuspended = true;
  scheduleAltProbe(altRetryMs);
  // A flapping alias backs off further each time; a request that succeeds on
  // it resets this (see laneFetch).
  altRetryMs = Math.min(altRetryMs * 2, ALT_RETRY_MAX_MS);
}

/** The base a lane's requests go to (exported for tests / diagnostics). */
export function laneBase(lane: Lane): string {
  return lane !== 'int' && altBase && !altSuspended ? altBase : baseUrl();
}

type SpanCtx = { parent?: SpanParent; queue?: { start: number; elapsed: number } };
const isTimeoutReason = (s?: AbortSignal | null): boolean => s?.reason instanceof DOMException && s.reason.name === 'TimeoutError';

/** `fetch(<lane base>/api/v1<path>)` with fail-soft alias fallback on network
 *  errors (GET/HEAD only) and OTel client span tracking. */
export function laneFetch(lane: Lane, path: string, init: RequestInit = {}, spanCtx?: SpanCtx): Promise<Response> {
  if (!/^(get|head)$/i.test(init.method ?? 'GET')) return laneFetchOnce(lane, path, withOrigin(init), spanCtx);
  const token = getToken(), origin = baseUrl();
  return daemonReads.read(path, init.signal, () => token === getToken() && origin === baseUrl(), () => laneFetchOnce(lane, path, init, spanCtx));
}
async function laneFetchOnce(lane: Lane, path: string, init: RequestInit, spanCtx?: SpanCtx): Promise<Response> {
  const base = laneBase(lane);
  const comp = !path.startsWith('/telemetry') ? apiComponent(path) : '';
  const measured = comp ? startMeasurement('http.client', comp, 'client') : null;
  if (measured) {
    const parent: SpanParent = { traceId: measured.traceId, spanId: measured.spanId };
    if (spanCtx) spanCtx.parent = parent;
    if (spanCtx?.queue) {
      startMeasurement('ui.request.queue', comp, 'internal', spanCtx.queue.start, parent)
        ?.finish('ok', { 'otto.duration_ms': spanCtx.queue.elapsed });
    }
    const h = init.headers;
    if (h instanceof Headers) h.set('traceparent', measured.traceparent);
    else if (Array.isArray(h)) h.push(['traceparent', measured.traceparent]);
    else if (h) (h as Record<string, string>)['traceparent'] = measured.traceparent;
    else init.headers = { traceparent: measured.traceparent };
  }
  let status = 0;
  let route: string | null = null;
  let aborted = false;
  try {
    const resp = await fetch(`${base}/api/v1${path}`, init);
    if (base !== baseUrl()) altRetryMs = ALT_RETRY_MIN_MS;
    status = resp.status;
    route = resp.headers.get('x-otto-route');
    return resp;
  } catch (e) {
    if (isAbortError(e)) {
      if (!isTimeoutReason(init.signal)) aborted = true;
      throw e;
    }
    if (base === baseUrl()) throw e;
    altNetworkFailure(base);
    const method = (init.method ?? 'GET').toUpperCase();
    if (method !== 'GET' && method !== 'HEAD') throw e;
    try {
      const resp = await fetch(`${baseUrl()}/api/v1${path}`, init);
      status = resp.status;
      route = resp.headers.get('x-otto-route');
      return resp;
    } catch (retryErr) {
      if (isAbortError(retryErr) && !isTimeoutReason(init.signal)) aborted = true;
      throw retryErr;
    }
  } finally {
    const method = (init.method ?? 'GET').toUpperCase();
    const spanStatus = aborted ? 'canceled' : status > 0 && (status < 400 || status === 404) ? 'ok' : 'error';
    measured?.finish(spanStatus, { 'http.request.method': method, ...(status ? { 'http.response.status_code': status } : {}), 'otto.lane': lane }, clientSpanName(method, route));
  }
}

const noop = (): void => {};

/** Default deadline for an `int` / `bg` READ (S13-05). Writes, `long` lane, and raw streams get none. */
export const READ_DEADLINE_MS = 20_000;

/** `caller` combined with a `ms` deadline. Short-circuits pre-aborted signals without allocating timers. */
export function withDeadline(
  ms: number,
  caller?: AbortSignal,
): { signal: AbortSignal; timedOut: () => boolean; done: () => void } {
  if (caller?.aborted) {
    return { signal: caller, timedOut: () => false, done: noop };
  }
  const ctl = new AbortController();
  let fired = false;
  const timer = setTimeout(() => {
    fired = true;
    ctl.abort(new DOMException('The request timed out.', 'TimeoutError'));
  }, ms);
  const onAbort = (): void => ctl.abort(caller?.reason);
  caller?.addEventListener('abort', onAbort, { once: true });
  return {
    signal: ctl.signal,
    timedOut: () => fired && !caller?.aborted,
    done: () => {
      clearTimeout(timer);
      caller?.removeEventListener('abort', onAbort);
    },
  };
}

/** The ApiError a deadline expiry surfaces as (status 0, code `timeout`). */
function timeoutError(): ApiError {
  return new ApiError(0, { code: 'timeout', message: 'The Otto daemon didn’t answer in time.' } as Problem);
}

function resolveLane(path: string, signal: AbortSignal | undefined, lane: Lane | undefined): Lane {
  return lane ?? inheritedLane(signal) ?? (isLongPath(path) ? 'long' : 'int');
}

async function request<T>(
  method: string,
  path: string,
  body: unknown,
  signal: AbortSignal | undefined,
  lane: Lane,
  cond?: ConditionalOpts,
  queue?: { start: number; elapsed: number },
  onBodyDone?: () => void,
): Promise<T> {
  const isRead = method === 'GET' || method === 'HEAD';
  if (!isRead || lane === 'long') return requestOnce<T>(method, path, body, signal, lane, cond, queue, onBodyDone);
  const deadline = withDeadline(READ_DEADLINE_MS, signal);
  try {
    return await requestOnce<T>(method, path, body, deadline.signal, lane, cond, queue, onBodyDone);
  } catch (e) {
    if (deadline.timedOut()) throw timeoutError();
    throw e;
  } finally {
    deadline.done();
  }
}

/** Shared auth + 401 + provider-health handling for every daemon call that
 *  goes through `fetch` (S13-10): the JSON `request` and the raw helpers
 *  (text / blob / ndjson). Returns the Response when it is OK; throws the
 *  parsed Problem as an `ApiError` otherwise. */
export async function rawRequest(
  lane: Lane,
  path: string,
  init: { method?: string; body?: BodyInit | null; contentType?: string; accept?: string; signal?: AbortSignal; headers?: Record<string, string>; cache?: RequestCache } = {},
): Promise<Response> {
  const headers: Record<string, string> = { ...(init.headers ?? {}) };
  const token = getToken();
  if (token) headers['Authorization'] = `Bearer ${token}`;
  if (init.contentType) headers['Content-Type'] = init.contentType;
  if (init.accept) headers['Accept'] = init.accept;
  const resp = await laneFetch(lane, path, { method: init.method ?? 'GET', headers, body: init.body, signal: init.signal, ...(init.cache && { cache: init.cache }) });
  if (isProviderPath(path)) serviceHealth.report(resp.status);
  if (resp.status === 401 && token && typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(UNAUTHORIZED_EVENT, { detail: { token } }));
  }
  if (!resp.ok) throw await problemOf(resp);
  return resp;
}

/** Longest plain-text error body kept as the message — an Axum extractor
 *  rejection is one line; anything longer is a page, not a reason. */
const PLAIN_ERROR_MAX = 300;

/** The `ApiError` for a non-OK response: the JSON Problem body; else the
 *  body's own text (Axum answers an extractor rejection — "Failed to
 *  deserialize the JSON body into the target type: unknown variant …" — as
 *  text/plain, and that reason is what the person needs after a UI/daemon
 *  version skew); else statusText. The body is read ONCE. */
async function problemOf(resp: Response): Promise<ApiError> {
  let text = '';
  try {
    text = await resp.text();
  } catch {
    // unreadable body — fall through to statusText
  }
  const parsed = safeJsonParseObject<Problem | null>(text, null);
  if (parsed) return new ApiError(resp.status, parsed);
  const plain = text.trim();
  if (plain && !/^<(?:!doctype|html)\b/i.test(plain)) {
    const message = plain.length > PLAIN_ERROR_MAX ? `${plain.slice(0, PLAIN_ERROR_MAX)}…` : plain;
    return new ApiError(resp.status, { code: resp.status >= 500 ? 'internal' : 'invalid', message });
  }
  return new ApiError(resp.status, { code: 'internal', message: resp.statusText });
}

async function requestOnce<T>(
  method: string,
  path: string,
  body: unknown,
  signal: AbortSignal | undefined,
  lane: Lane,
  cond?: ConditionalOpts,
  queue?: { start: number; elapsed: number },
  onBodyDone?: () => void,
): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) headers['Authorization'] = `Bearer ${token}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  if (cond?.ifNoneMatch) headers['If-None-Match'] = cond.ifNoneMatch;
  const spanCtx: SpanCtx = queue ? { queue } : {};
  const resp = await laneFetch(lane, path, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
    signal,
  }, spanCtx);
  if (isProviderPath(path)) serviceHealth.report(resp.status);
  if (resp.status === 401 && token && typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(UNAUTHORIZED_EVENT, { detail: { token } }));
  }
  if (cond) cond.headers = resp.headers;
  if (cond && 'ifNoneMatch' in cond) {
    cond.status = resp.status;
    cond.etag = resp.headers.get('ETag');
    if (resp.status === 304) {
      onBodyDone?.();
      return undefined as T;
    }
  }
  if (!resp.ok) {
    const err = await problemOf(resp);
    onBodyDone?.();
    throw err;
  }
  if (resp.status === 204 || resp.headers.get('content-length') === '0') {
    onBodyDone?.();
    return undefined as T;
  }
  const decodeStart = performance.now();
  try {
    const ct = resp.headers.get('content-type') ?? '';
    let result: T;
    if (ct.includes('json') && typeof resp.json === 'function') {
      // Parse non-empty JSON bodies directly without an intermediate resp.text() string copy.
      result = (await resp.json()) as T;
      onBodyDone?.();
    } else {
      const text = await resp.text();
      // Network transfer finished — release the concurrency slot / Web Lock
      // before synchronous JSON.parse so queued requests don't stall behind decode.
      onBodyDone?.();
      if (text.trim() === '') result = undefined as T;
      else { const parsed = safeJsonParseResult<T>(text); if (!parsed.ok) throw parsed.error; result = parsed.value; }
    }
    const decodeElapsed = performance.now() - decodeStart;
    if (!path.startsWith('/telemetry') && decodeElapsed >= 5) {
      startMeasurement('ui.response.decode', apiComponent(path), 'internal', decodeStart, spanCtx.parent)
        ?.finish('ok', { 'otto.duration_ms': decodeElapsed });
    }
    return result;
  } catch (error) {
    onBodyDone?.();
    if (!path.startsWith('/telemetry') && !isAbortError(error)) {
      startMeasurement('ui.response.decode', apiComponent(path), 'internal', decodeStart, spanCtx.parent)
        ?.finish('error', { 'otto.duration_ms': performance.now() - decodeStart });
    }
    throw error;
  }
}

// Background-request lane: BG_MAX per document (separate fast/slow pools) and
// app-wide Web Locks split into fast (`otto-bg-fast-0..2`) vs slow
// (`otto-bg-slow-0..1`), racing available locks to avoid head-of-line blocking.
const BG_MAX = 2;
const BG_GLOBAL_FAST = 3;
const BG_GLOBAL_SLOW = 2;
type BgWaiter = { go: () => void; priority: number };
const bgPool = { active: 0, waiters: [] as BgWaiter[] };
const slowBgPool = { active: 0, waiters: [] as BgWaiter[] };
// Local fallback queues enforce the per-document BG_MAX cap when Web Locks are
// unavailable or fail, without ever handing out an unbounded no-op bypass.
const fallbackFastPool = { active: 0, waiters: [] as BgWaiter[] };
const fallbackSlowPool = { active: 0, waiters: [] as BgWaiter[] };

function enqueueWaiter(pool: { waiters: BgWaiter[] }, entry: BgWaiter): void {
  // Lower priority number runs first (0 = visible/foreground bg work, 1 = hidden/speculative).
  let idx = pool.waiters.length;
  while (idx > 0 && pool.waiters[idx - 1].priority > entry.priority) idx--;
  pool.waiters.splice(idx, 0, entry);
}

function abortError(): DOMException {
  return new DOMException('The operation was aborted.', 'AbortError');
}

async function acquireLocalSlot(pool: { active: number; waiters: BgWaiter[] }, cap: number, signal: AbortSignal | undefined, priority = 0): Promise<{ release: () => void; waited: boolean }> {
  if (signal?.aborted) throw abortError();
  let waited = false;
  if (pool.active < cap) {
    pool.active += 1;
  } else {
    waited = true;
    await new Promise<void>((resolve, reject) => {
      const entry: BgWaiter = { priority, go: () => { signal?.removeEventListener('abort', onAbort); resolve(); } };
      const onAbort = (): void => {
        const i = pool.waiters.indexOf(entry);
        if (i >= 0) pool.waiters.splice(i, 1);
        reject(abortError());
      };
      signal?.addEventListener('abort', onAbort, { once: true });
      enqueueWaiter(pool, entry);
    });
  }
  let released = false;
  return {
    waited,
    release: (): void => {
      if (released) return;
      released = true;
      const next = pool.waiters.shift();
      if (next) next.go(); else pool.active -= 1;
    },
  };
}

type LockManagerLike = { request(name: string, opts: { ifAvailable?: boolean; signal?: AbortSignal }, cb: (lock: unknown) => unknown): Promise<unknown> };

function webLocks(): LockManagerLike | null {
  const n = typeof navigator !== 'undefined' ? (navigator as unknown as { locks?: LockManagerLike }) : null;
  return n?.locks && typeof n.locks.request === 'function' ? n.locks : null;
}

function holdLock(locks: LockManagerLike, name: string, opts: { ifAvailable?: boolean; signal?: AbortSignal }): Promise<(() => void) | null> {
  return new Promise((resolve, reject) => {
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    locks.request(name, opts, (lock) => { if (!lock) { resolve(null); return undefined; } resolve(release); return held; }).catch(reject);
  });
}

/** One app-wide Web Lock slot (abortable bounded queue; never times out into an unbounded no-op). Falls back to a local BG_MAX cap if Web Locks fail/are absent. */
async function globalBgSlot(signal: AbortSignal | undefined, slow: boolean, priority = 0): Promise<{ release: () => void; waited: boolean }> {
  if (signal?.aborted) throw abortError();
  const fallbackPool = slow ? fallbackSlowPool : fallbackFastPool;
  const locks = webLocks();
  if (!locks) return acquireLocalSlot(fallbackPool, BG_MAX, signal, priority);
  const count = slow ? BG_GLOBAL_SLOW : BG_GLOBAL_FAST;
  const prefix = slow ? 'otto-bg-slow' : 'otto-bg-fast';
  const first = Math.floor(Math.random() * count);
  try {
    for (let k = 0; k < count; k++) {
      const rel = await holdLock(locks, `${prefix}-${(first + k) % count}`, { ifAvailable: true });
      if (rel) return { release: rel, waited: false };
    }
    if (signal?.aborted) throw abortError();
    const ctl = new AbortController();
    const onAbort = (): void => ctl.abort();
    signal?.addEventListener('abort', onAbort, { once: true });
    try {
      const release = await new Promise<() => void>((resolve, reject) => {
        let settled = false;
        let remaining = count;
        const finish = (rel: () => void): void => { if (settled) { rel(); return; } settled = true; ctl.abort(); resolve(rel); };
        const fail = (err: unknown): void => { if (--remaining === 0 && !settled) { settled = true; reject(err); } };
        for (let k = 0; k < count && !settled; k++) {
          holdLock(locks, `${prefix}-${(first + k) % count}`, { signal: ctl.signal }).then((rel) => (rel ? finish(rel) : fail(abortError())), fail);
        }
      });
      return { release, waited: true };
    } finally {
      signal?.removeEventListener('abort', onAbort);
    }
  } catch (e) {
    if (signal?.aborted || isAbortError(e)) throw abortError();
    return acquireLocalSlot(fallbackPool, BG_MAX, signal, priority);
  }
}

async function withBgSlot<T>(run: (waited: boolean, releaseSlot: () => void) => Promise<T>, signal?: AbortSignal, pool = bgPool, slow = false, priority = typeof document !== 'undefined' && document.hidden ? 1 : 0): Promise<T> {
  const local = await acquireLocalSlot(pool, BG_MAX, signal, priority);
  let releaseGlobal = noop;
  let slotReleased = false;
  const releaseSlot = (): void => {
    if (slotReleased) return;
    slotReleased = true;
    const rel = releaseGlobal; releaseGlobal = noop;
    rel(); local.release();
  };
  try {
    const slot = await globalBgSlot(signal, slow, priority);
    releaseGlobal = slot.release;
    return await run(local.waited || slot.waited, releaseSlot);
  } finally {
    releaseSlot();
  }
}

export interface GetOptions {
  /** Skip in-flight GET coalescing for this call. */
  noDedupe?: boolean;
  /** Called on a successful GET for each live caller, including shared reads. */
  onHeaders?: (headers: Headers) => void;
}

interface InFlightGet {
  ctl: AbortController;
  refs: number;
  joined: number;
  queued: boolean;
  promise: Promise<{ value: unknown; meta: ConditionalOpts }>;
}

const inFlightGets = new Map<string, InFlightGet>();

function cloneJson<T>(v: T): T {
  if (v === null || typeof v !== 'object') return v;
  if (Array.isArray(v)) return v.map(cloneJson) as unknown as T;
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(v)) out[k] = cloneJson((v as Record<string, unknown>)[k]);
  return out as T;
}

function runSingleGet<T>(
  path: string,
  signal: AbortSignal | undefined,
  eff: Lane,
  cond?: ConditionalOpts,
  onDequeued?: () => void,
): Promise<T> {
  if (eff === 'bg') {
    const slow = isLongPath(path);
    const queueStart = performance.now();
    const priority = (typeof document !== 'undefined' && document.hidden) || slow ? 1 : 0;
    return withBgSlot((waited, releaseSlot) => {
      onDequeued?.();
      const elapsed = performance.now() - queueStart;
      return requestOnce<T>('GET', path, undefined, signal, 'bg', cond, waited || elapsed >= 5 ? { start: queueStart, elapsed } : undefined, releaseSlot);
    }, signal, slow ? slowBgPool : bgPool, slow, priority);
  }
  return requestOnce<T>('GET', path, undefined, signal, eff, cond);
}

/** Coalesce concurrent identical GETs behind one underlying fetch with a ref-counted AbortController. */
async function coalescedGet<T>(
  path: string,
  signal: AbortSignal | undefined,
  eff: Lane,
  cond?: ConditionalOpts,
  opts?: GetOptions,
): Promise<T> {
  if (signal?.aborted) throw signal.reason ?? abortError();
  const deadline = eff === 'long' ? null : withDeadline(READ_DEADLINE_MS, signal);
  const callerSig = deadline ? deadline.signal : signal;
  if (opts?.noDedupe) {
    try {
      const meta: ConditionalOpts = cond ?? {};
      const result = await runSingleGet<T>(path, callerSig, eff, meta);
      if (meta.headers) opts.onHeaders?.(meta.headers);
      return result;
    } catch (e) {
      if (deadline?.timedOut()) throw timeoutError();
      throw e;
    } finally {
      deadline?.done();
    }
  }

  const key = `${laneBase(eff)}\0${path}\0${getToken() ?? ''}\0${cond ? `c:${cond.ifNoneMatch ?? ''}` : 'p'}`;
  let entry = inFlightGets.get(key);
  // Don't let an interactive/long caller wait behind a queued bg request.
  if (entry && entry.queued && eff !== 'bg') entry = undefined;

  let waiterIdx: number;
  if (entry) {
    entry.refs += 1;
    entry.joined += 1;
    waiterIdx = entry.joined;
  } else {
    const ctl = new AbortController();
    const meta: ConditionalOpts = cond ? { ifNoneMatch: cond.ifNoneMatch } : {};
    const created: InFlightGet = {
      ctl, refs: 1, joined: 1, queued: eff === 'bg',
      promise: null as unknown as InFlightGet['promise'],
    };
    const clear = (): void => {
      if (inFlightGets.get(key) === created) inFlightGets.delete(key);
    };
    created.promise = runSingleGet<unknown>(path, ctl.signal, eff, meta, () => { created.queued = false; }).then(
      (value) => { clear(); return { value, meta }; },
      (err) => { clear(); throw err; },
    );
    created.promise.catch(noop);
    inFlightGets.set(key, created);
    entry = created;
    waiterIdx = 1;
  }

  const active = entry;
  let settled = false;
  try {
    const res = await new Promise<Awaited<InFlightGet['promise']>>((resolve, reject) => {
      const onAbort = (): void => {
        if (settled) return;
        settled = true;
        active.refs -= 1;
        if (active.refs <= 0) {
          if (inFlightGets.get(key) === active) inFlightGets.delete(key);
          active.ctl.abort(callerSig?.reason ?? abortError());
        }
        reject(deadline?.timedOut() ? timeoutError() : (callerSig?.reason ?? abortError()));
      };
      if (callerSig?.aborted) {
        onAbort();
        return;
      }
      callerSig?.addEventListener('abort', onAbort, { once: true });
      active.promise.then(
        (out) => {
          if (settled) return;
          settled = true;
          callerSig?.removeEventListener('abort', onAbort);
          resolve(out);
        },
        (err) => {
          if (settled) return;
          settled = true;
          callerSig?.removeEventListener('abort', onAbort);
          reject(err);
        },
      );
    });
    if (cond) Object.assign(cond, res.meta);
    if (res.meta.headers) opts?.onHeaders?.(res.meta.headers);
    return (waiterIdx === 1 ? res.value : cloneJson(res.value)) as T;
  } finally {
    deadline?.done();
  }
}

/** Issue a request on its effective lane (resolved synchronously for `inLane`); `bg` uses slot caps. */
function send<T>(method: string, path: string, body: unknown, signal: AbortSignal | undefined, lane?: Lane, opts?: GetOptions): Promise<T> {
  const eff = resolveLane(path, signal, lane);
  if (method === 'GET' && body === undefined) {
    return coalescedGet<T>(path, signal, eff, undefined, opts);
  }
  if (eff === 'bg') {
    const slow = isLongPath(path);
    const queueStart = performance.now();
    const priority = (typeof document !== 'undefined' && document.hidden) || slow ? 1 : 0;
    return withBgSlot((waited, releaseSlot) => {
      const elapsed = performance.now() - queueStart;
      return request<T>(method, path, body, signal, 'bg', undefined, waited || elapsed >= 5 ? { start: queueStart, elapsed } : undefined, releaseSlot);
    }, signal, slow ? slowBgPool : bgPool, slow, priority);
  }
  return request<T>(method, path, body, signal, eff);
}

// --- perf K8s: conditional GET (If-None-Match → 304) -------------------------
interface ConditionalOpts { headers?: Headers; ifNoneMatch?: string | null; status?: number; etag?: string | null }
export type Conditional<T> = { notModified: true; etag: string | null } | { notModified: false; etag: string | null; data: T };

function sendConditional<T>(path: string, ifNoneMatch: string | null | undefined, signal: AbortSignal | undefined, lane?: Lane, opts?: GetOptions): Promise<Conditional<T>> {
  const eff = resolveLane(path, signal, lane);
  const cond: ConditionalOpts = { ifNoneMatch };
  return coalescedGet<T>(path, signal, eff, cond, opts).then((data) =>
    cond.status === 304
      ? { notModified: true as const, etag: cond.etag ?? ifNoneMatch ?? null }
      : { notModified: false as const, etag: cond.etag ?? null, data },
  );
}

export const api = {
  /** Conditional GET (perf K8s): sends `If-None-Match` and resolves `{ notModified: true }` on 304. */
  getConditional: <T>(path: string, ifNoneMatch: string | null | undefined, signal?: AbortSignal, opts?: GetOptions) =>
    sendConditional<T>(path, ifNoneMatch, signal, undefined, opts),
  /** Background (poll) lane — see {@link withBgSlot}. */
  bg: {
    get: <T>(path: string, signal?: AbortSignal, opts?: GetOptions) => send<T>('GET', path, undefined, signal, 'bg', opts),
    /** A background WRITE that tolerates delay (a keep-alive ping). */
    post: <T>(path: string, body?: unknown, signal?: AbortSignal) => send<T>('POST', path, body, signal, 'bg'),
  },
  /** Known-slow lane (remote calls, dials, infra sweeps): alias host when advertised, never queued in JS. */
  long: {
    get: <T>(path: string, signal?: AbortSignal, opts?: GetOptions) => send<T>('GET', path, undefined, signal, 'long', opts),
    post: <T>(path: string, body?: unknown, signal?: AbortSignal) => send<T>('POST', path, body, signal, 'long'),
  },
  get: <T>(path: string, signal?: AbortSignal, opts?: GetOptions) => send<T>('GET', path, undefined, signal, undefined, opts),
  post: <T>(path: string, body?: unknown, signal?: AbortSignal) => send<T>('POST', path, body, signal),
  patch: <T>(path: string, body?: unknown) => send<T>('PATCH', path, body, undefined),
  put: <T>(path: string, body?: unknown) => send<T>('PUT', path, body, undefined),
  del: <T>(path: string) => send<T>('DELETE', path, undefined, undefined),
};

/** True for the daemon's 409 "working tree in the way" git refusals a stash can fix. */
export function isDirtyGitRefusal(e: unknown): boolean {
  return e instanceof ApiError && e.status === 409 && /overwritten|commit your changes|stash|unstaged changes/i.test(e.message);
}

/** The API client's `409 needs_confirm=new_host` refusal: returns the unbound host (or `''`), else `null`. */
export function newHostConfirmHost(e: unknown): string | null {
  if (!(e instanceof ApiError) || e.status !== 409 || !e.message.includes('needs_confirm=new_host')) return null;
  return /host '([^']*)'/.exec(e.message)?.[1] ?? '';
}

/** True when an error is a fetch abort (caller cancelled via AbortSignal). */
export function isAbortError(e: unknown): boolean {
  return e instanceof DOMException && e.name === 'AbortError';
}

/** `fetch(/api/v1<path>)` with Bearer auth, lane fallback, 401 re-auth event, and typed ApiError on non-2xx. */
export function authedResponse(
  path: string,
  init: { method?: string; body?: BodyInit | null; contentType?: string; accept?: string; signal?: AbortSignal; headers?: Record<string, string> } = {},
): Promise<Response> {
  return rawRequest('int', path, init);
}

/** Fetch a text resource from /api/v1<path> with Bearer auth (throws ApiError on non-2xx). */
export async function authedText(path: string): Promise<string> {
  return (await rawRequest('int', path)).text();
}

/** Fetch a binary resource from /api/v1<path> and return a revocable object URL (caller calls URL.revokeObjectURL). */
export const authedBlobUrl = async (path: string): Promise<string> => URL.createObjectURL(await authedBlob(path));
/** The bytes themselves. `cache: 'no-cache'` asks the daemon even about a copy kept as immutable. */
export const authedBlob = async (path: string, cache?: RequestCache): Promise<Blob> => (await rawRequest('int', path, { cache })).blob();

/** POST a raw binary Blob to /api/v1<path> and parse the JSON reply (no base64 overhead). */
export async function postBlob<T>(path: string, body: Blob, contentType: string): Promise<T> {
  const resp = await rawRequest('int', path, { method: 'POST', body, contentType });
  return (await resp.json()) as T;
}

/** POST a JSON body (or a Blob, sent raw) to /api/v1<path> and stream parsed NDJSON lines on the `long` lane. */
export async function postNdjsonStream(
  path: string,
  body: unknown,
  onLine: (obj: unknown) => void,
  signal?: AbortSignal,
): Promise<void> {
  const blob = body instanceof Blob;
  const resp = await rawRequest('long', path, {
    method: 'POST', signal,
    body: blob ? body : JSON.stringify(body),
    contentType: blob ? body.type || 'application/octet-stream' : 'application/json',
  });
  if (!resp.body) throw new ApiError(resp.status, { code: 'internal', message: 'empty response stream' } as Problem);
  const reader = resp.body.getReader(), decoder = new TextDecoder();
  let buf = '', finished = false;
  const drain = (chunk: string): void => {
    buf += chunk;
    let nl: number;
    while ((nl = buf.indexOf('\n')) >= 0) { const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1); if (line) { const parsed = safeJsonParseResult<unknown>(line); if (!parsed.ok) throw parsed.error; onLine(parsed.value); } }
  };
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      drain(decoder.decode(value, { stream: true }));
    }
    finished = true;
    drain(decoder.decode());
    const tail = buf.trim();
    if (tail) { const parsed = safeJsonParseResult<unknown>(tail); if (!parsed.ok) throw parsed.error; onLine(parsed.value); }
  } finally {
    if (!finished) void reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

/** Import a local file into a SQL table (`POST …/db/import`) via streamed NDJSON. */
export async function dbImport(connId: string, body: ImportReq, onLine?: (line: ImportResult) => void): Promise<ImportResult> {
  let last: ImportResult = {};
  await postNdjsonStream(`/connections/${encodeURIComponent(connId)}/db/import`, body, (msg) => {
    const line = msg as ImportResult;
    last = line;
    onLine?.(line);
  });
  return last;
}

// --- DB Assistant, connection import & review findings wrappers --------------
export const dbAssistStart = (connId: string, body: DbAssistReq, signal?: AbortSignal): Promise<DbAssistResp> => api.post<DbAssistResp>(`/connections/${encodeURIComponent(connId)}/db/assist`, body, signal);
export const dbAssistSummary = (connId: string, assistId: string): Promise<DbAssistSummaryResp> => api.post<DbAssistSummaryResp>(`/connections/${encodeURIComponent(connId)}/db/assist/${encodeURIComponent(assistId)}/summary`, {});
export const dbAssistClose = (connId: string, assistId: string): Promise<void> => api.del<void>(`/connections/${encodeURIComponent(connId)}/db/assist/${encodeURIComponent(assistId)}`);
export const dbCloseConnection = (connId: string): Promise<DbCloseResp> => api.post<DbCloseResp>(`/connections/${encodeURIComponent(connId)}/db/close`, {});

export const importSources = (wsId: string): Promise<SourceStatus[]> => api.get<SourceStatus[]>(`/workspaces/${encodeURIComponent(wsId)}/connections/import/sources`);
export const importScan = (wsId: string, source: ImportSource | { content: string }): Promise<ImportScanResult> => api.post<ImportScanResult>(`/workspaces/${encodeURIComponent(wsId)}/connections/import/scan`, typeof source === 'string' ? { source } : source);
export const importCreate = (wsId: string, body: ImportCreateReq): Promise<ImportCreateResult> => api.post<ImportCreateResult>(`/workspaces/${encodeURIComponent(wsId)}/connections/import/create`, body);

export const listFindings = (reviewId: string): Promise<Finding[]> => api.get<Finding[]>(`/reviews/${encodeURIComponent(reviewId)}/findings`);
export const getFinding = (id: string): Promise<FindingDetail> => api.get<FindingDetail>(`/findings/${encodeURIComponent(id)}`);
export const acceptFinding = (id: string): Promise<Finding> => api.post<Finding>(`/findings/${encodeURIComponent(id)}/accept`);
export const waiveFinding = (id: string, reason?: string): Promise<Finding> => api.post<Finding>(`/findings/${encodeURIComponent(id)}/waive`, { reason });
export const falsePositiveFinding = (id: string, reason?: string): Promise<Finding> => api.post<Finding>(`/findings/${encodeURIComponent(id)}/false-positive`, { reason });
export const requireApprovalFinding = (id: string): Promise<Finding> => api.post<Finding>(`/findings/${encodeURIComponent(id)}/require-approval`);
export const approveFinding = (id: string, decision: 'approve' | 'reject', note?: string): Promise<Finding> =>
  api.post<Finding>(`/findings/${encodeURIComponent(id)}/approve`, { decision, note });
export const findingToJira = (id: string, body: { project_key: string; issue_type?: string; account_id?: string }): Promise<Finding> =>
  api.post<Finding>(`/findings/${encodeURIComponent(id)}/jira`, body);
export const findingToRepoRule = (id: string, body?: { title?: string; body?: string; glob?: string }): Promise<RepoRule> =>
  api.post<RepoRule>(`/findings/${encodeURIComponent(id)}/repo-rule`, body ?? {});
export const fixFinding = (id: string): Promise<FindingActionResp> => api.post<FindingActionResp>(`/findings/${encodeURIComponent(id)}/fix`);
export const verifyFinding = (id: string): Promise<FindingActionResp> => api.post<FindingActionResp>(`/findings/${encodeURIComponent(id)}/verify`);
export const regressionTestFinding = (id: string): Promise<FindingActionResp> => api.post<FindingActionResp>(`/findings/${encodeURIComponent(id)}/regression-test`);
export const getProofPack = (reviewId: string): Promise<ReviewProofPack> => api.get<ReviewProofPack>(`/reviews/${encodeURIComponent(reviewId)}/proof-pack`);
export const exportProofPack = (reviewId: string, format?: string): Promise<ReviewProofPackExport> =>
  api.post<ReviewProofPackExport>(`/reviews/${encodeURIComponent(reviewId)}/proof-pack/export`, { format });

/** Build a daemon WS URL (never carries the token — use {@link wsConnect} / `otto-bearer` subprotocol). */
export function wsUrl(path: string): string {
  const fallback = typeof location !== 'undefined' && location?.href ? location.href : 'http://127.0.0.1:7700';
  let base: URL;
  try { base = new URL(baseUrl(), fallback); } catch { base = new URL('http://127.0.0.1:7700'); }
  return `${base.protocol === 'https:' ? 'wss:' : 'ws:'}//${base.host}${path}`;
}

/** Fixed first subprotocol paired with the bearer token on auth-by-subprotocol WebSockets. */
export const WS_BEARER_SUBPROTOCOL = 'otto-bearer';

/** Open a WebSocket whose bearer token travels in `Sec-WebSocket-Protocol` (`[WS_BEARER_SUBPROTOCOL, token]`). */
export function wsConnect(path: string): WebSocket {
  const url = wsUrl(path);
  const token = getToken();
  return token ? new WebSocket(url, [WS_BEARER_SUBPROTOCOL, token]) : new WebSocket(url);
}
