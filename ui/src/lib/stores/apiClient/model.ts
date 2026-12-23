// The API client's model: the request draft the builder edits, the per-tab
// response slot, and the pure helpers both the store and its parts use
// (draft ⇄ persisted extras, tab-blob sanitising, history → response). Split
// out of apiClient.svelte.ts (arch-6-03), which re-exports every public name,
// so importers keep `from '…/stores/apiClient.svelte'`.

import { confirmer } from '../../confirm.svelte';
import type {
  ApiAuth, ApiBodyMode, ApiEnvironment, ApiHistoryEntry, ApiKeyVal, ApiOverviewRequest, ApiRequest, ApiRequestItem,
  ApiRequestExtras, ApiResponse, ApiSavedLinks, ApiSecretable, Id, K8sRoute,
  MessageSettings, ScriptLang,
} from '../../api/types';
import { isSecretRef } from '../../api/types';
import type { TestResult } from '../../api/scripts';
import type { LostCredential } from '../../api/apiSecretShapes';
import { asRoute } from '../../api/k8sRoute';
import { scriptLang, storedScripts } from '../../api/scriptLangs';
import { isBlankMessage, messageColumns, sanitizeMessage } from '../../api/messageShape';
import { newId } from '../../id';

/** Request transport: classic HTTP, server-sent events, WebSocket, gRPC, or a
 *  message to a broker. */
export type ApiRequestKind = 'http' | 'sse' | 'websocket' | 'grpc' | 'message';

/** Per-request execution settings (Settings tab). */
export interface ApiSettings {
  /** Request timeout in ms; null = daemon default (60s). */
  timeout_ms: number | null;
  follow_redirects: boolean;
  /** Verify TLS certificates (off = accept self-signed / invalid). */
  verify_ssl: boolean;
  /** Send directly although the environment names a Kubernetes route. */
  send_direct?: boolean;
}

export function defaultSettings(): ApiSettings {
  return { timeout_ms: null, follow_redirects: true, verify_ssl: true };
}

/** A cookie from the daemon-global jar. */
export interface ApiCookie {
  name: string;
  value: string;
  domain: string;
  path: string;
}

/** The saved version a tab was loaded from: its `updated_at` and name, and
 *  fingerprints of the rest (./revisions.ts). */
export interface SavedBase {
  version: string;
  name: string;
  auth: string;
  body: string;
  bodyLength: number;
  rest: string;
}

/** The editable request the builder/panel work on (a request not yet saved). */
export interface ApiDraft {
  /** Stable local ownership key, independent of the saved request id. */
  tabId?: string;
  /** When the draft came from a saved request, its id (for "Save" = update). */
  requestId: Id | null;
  /** The version of it this tab came from. Absent with a `requestId`: a tab
   *  stored before versions were remembered. */
  base?: SavedBase;
  /** Credentials this tab was stored without (which, not their values). */
  lostCredentials?: LostCredential[];
  name: string;
  /** Transport kind (UI-only; HTTP executes via /execute, others stream). */
  kind: ApiRequestKind;
  method: string;
  url: string;
  headers: ApiKeyVal[];
  query: ApiKeyVal[];
  body_mode: ApiBodyMode;
  body: string;
  auth: ApiAuth;
  /** gRPC: the uploaded .proto source (parsed by the daemon on demand). */
  proto?: string;
  /** gRPC: selected "package.Service/Method". */
  grpc_method?: string;
  /** Kind `message`: all of it but the body. `method` and `url` follow from it,
   *  so change it with `withMessage`. */
  message?: MessageSettings;
  /** Per-request execution settings (optional; defaults applied when absent). */
  settings?: ApiSettings;
  /** Route the request through this `ssh`-kind connection (SOCKS5 over SSH),
   * so it egresses from the bastion's whitelisted IP. null = send directly. */
  ssh_connection_id?: Id | null;
  /** Send the request into a Kubernetes cluster by port-forward; never together
   *  with `ssh_connection_id`. null = the environment's route, if it has one. */
  k8s_route?: K8sRoute | null;
  /** Pre-request script (runs before send; can mutate request + set variables). */
  pre_request_script?: string;
  /** Post-response script (runs after; reads response, sets variables, tests). */
  post_response_script?: string;
  /** Their languages; absent = JavaScript. */
  pre_lang?: ScriptLang;
  post_lang?: ScriptLang;
  /** GraphQL variables (JSON) — combined with the query body when body_mode=graphql. */
  graphql_variables?: string;
  /** The saved login, header groups and scripts it uses (lib/api/savedParts.ts). */
  saved?: ApiSavedLinks;
  /** Free-form Markdown documentation for this request. */
  docs?: string;
  /** UI-only: the collection a new draft was started in ("New request here"),
   *  preselected by the save sheet. Never sent to the daemon. */
  collectionHint?: Id | null;
  /** Incomplete historical input is not a runnable/savable request. */
  historyReplay?: { reason: string; body?: string; requestId?: Id };
}

export const HTTP_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];

export function blankDraft(): ApiDraft {
  return {
    tabId: newId(),
    requestId: null,
    name: '',
    kind: 'http',
    method: 'GET',
    url: '',
    headers: [],
    query: [],
    body_mode: 'none',
    body: '',
    auth: { type: 'none' },
    proto: '',
    grpc_method: '',
  };
}

/** `d` as a message with these settings. */
export function withMessage(d: ApiDraft, message: MessageSettings): ApiDraft {
  return { ...d, kind: 'message', message, ...messageColumns(message) };
}

/** An unsaved tab worth preserving, even before it has a URL. */
export function hasDraftInput(d: ApiDraft): boolean {
  if (d.kind === 'message') return Boolean(d.name.trim() || d.body.trim() || d.docs?.trim() || (d.message && !isBlankMessage(d.message)));
  return Boolean(
    d.name.trim() || d.method !== 'GET' || d.body_mode !== 'none' || d.ssh_connection_id || d.k8s_route ||
    d.url.trim() || d.body.trim() || d.headers.length || d.query.length ||
    d.auth.type !== 'none' || Object.keys(draftToExtras(d)).length > 1,
  );
}

/** What a send would carry, for the new-host confirmation. */
export interface NewHostContext {
  method?: string;
  url?: string;
  /** Plain-language names of the stored secrets involved. */
  secrets?: string[];
}

/** Ask the person whether a stored secret may go to `host` (the daemon's
 *  `409 needs_confirm=new_host`). Only a person can confirm — agents can't.
 *  Says WHERE (host + method/URL), WHAT (which stored secret) and the risk. */
export function confirmNewHost(host: string, ctx: NewHostContext = {}): Promise<boolean> {
  const where = host || 'this host';
  const lines = [
    `${where} hasn’t received this stored secret before. Secrets are bound to the hosts of the requests they were saved with.`,
    '',
  ];
  if (ctx.method || ctx.url) lines.push(`Request: ${[ctx.method, ctx.url].filter(Boolean).join(' ')}`);
  lines.push(`Secret sent: ${ctx.secrets?.length ? ctx.secrets.join(', ') : 'a Keychain credential or a secret environment variable'}`);
  lines.push('', `Only continue if you trust ${where}: it will be able to read and reuse the secret.`);
  return confirmer.ask(lines.join('\n'), {
    title: 'Send a secret to a new host?',
    confirmLabel: 'Send anyway',
    danger: true,
  });
}

/** Auth secret members in plain words. */
export const SECRET_LABELS: Record<string, string> = {
  token: 'bearer token', password: 'password', value: 'API key', client_secret: 'client secret',
  refresh_token: 'refresh token', access_token: 'access token', signing_key: 'signing key',
};

/** Stored secrets a draft would send: Keychain-backed auth members plus
 *  secret environment variables it references (names only, never values). */
export function draftSecrets(d: ApiDraft, env: ApiEnvironment | null): string[] {
  const out: string[] = [];
  const auth = d.auth as unknown as Record<string, unknown>;
  for (const [k, v] of Object.entries(auth)) {
    // `saved` is the daemon's own mark beside a saved login, no credential.
    if (k !== 'saved' && isSecretRef(v as ApiSecretable)) out.push(`the saved ${SECRET_LABELS[k] ?? k} (Keychain)`);
  }
  if (env?.secret_keys.length) {
    const text = [d.url, d.body, JSON.stringify(d.message ?? ''), ...d.headers.map((h) => h.value), ...d.query.map((q) => q.value),
      ...Object.values(auth).filter((v): v is string => typeof v === 'string')].join('\n');
    for (const k of env.secret_keys) if (text.includes(`{{${k}}}`)) out.push(`{{${k}}} from “${env.name}”`);
  }
  return out;
}

/** Drop empty/disabled key-vals before sending; keep enabled (default true). */
export function liveKv(rows: ApiKeyVal[]): ApiKeyVal[] {
  return rows.filter((r) => r.enabled !== false && r.key.trim() !== '');
}

/** Masked rendering for exports/snippets: markers become `***`. */
export function secretMasked(v: ApiSecretable | undefined | null): string {
  if (isSecretRef(v)) return '***';
  return typeof v === 'string' ? v : '';
}

/** Links to saved parts from an untrusted value, members in one order;
 *  undefined when there are none. */
export function savedLinks(raw: unknown): ApiSavedLinks | undefined {
  if (typeof raw !== 'object' || raw === null) return undefined;
  const o = raw as Record<string, unknown>, out: ApiSavedLinks = {};
  if (typeof o.auth === 'string' && o.auth) out.auth = o.auth;
  for (const slot of ['headers', 'pre', 'post'] as const) {
    const ids = o[slot];
    if (Array.isArray(ids)) {
      const kept = [...new Set(ids.filter((id): id is Id => typeof id === 'string' && id !== ''))];
      if (kept.length) out[slot] = kept;
    }
  }
  return Object.keys(out).length ? out : undefined;
}

/** Serialize the draft's once-draft-only fields into the persisted `extras`
 * object. An explicit empty v1 object clears previously saved extras. */
export function draftToExtras(d: ApiDraft): ApiRequestExtras {
  const extras: ApiRequestExtras = { v: 1 };
  if (d.kind && d.kind !== 'http') { extras.transport = d.kind; }
  if (d.graphql_variables?.trim()) { extras.graphql_variables = d.graphql_variables; }
  if (d.docs?.trim()) { extras.docs_md = d.docs; }
  const scripts = storedScripts({ code: d.pre_request_script ?? '', lang: d.pre_lang }, { code: d.post_response_script ?? '', lang: d.post_lang });
  if (scripts) { extras.scripts = scripts; }
  const saved = savedLinks(d.saved);
  if (saved) { extras.saved = saved; }
  const s = d.settings;
  if (s && (s.timeout_ms != null || !s.follow_redirects || !s.verify_ssl || s.send_direct)) {
    extras.settings = {
      timeout_ms: s.timeout_ms,
      follow_redirects: s.follow_redirects,
      tls_verify: s.verify_ssl,
      ...(s.send_direct ? { send_direct: true } : {}),
    };
  }
  if (d.kind === 'grpc') extras.grpc = {proto: d.proto ?? '', method: d.grpc_method ?? ''};
  if (d.kind === 'message') extras.message = sanitizeMessage(d.message);
  return extras;
}

/** Restore persisted `extras` onto a draft loaded from a saved request. */
export function extrasToDraft(d: ApiDraft, extras: ApiRequestExtras | null | undefined): ApiDraft {
  if (!extras) return d;
  const out = { ...d };
  if (extras.transport && DRAFT_KINDS.includes(extras.transport)) out.kind = extras.transport;
  if (out.kind === 'message') out.message = sanitizeMessage(extras.message);
  if (typeof extras.graphql_variables === 'string') out.graphql_variables = extras.graphql_variables;
  if (typeof extras.docs_md === 'string') out.docs = extras.docs_md;
  if (extras.scripts?.pre) { out.pre_request_script = extras.scripts.pre; out.pre_lang = scriptLang(extras.scripts.pre_lang); }
  if (extras.scripts?.post) { out.post_response_script = extras.scripts.post; out.post_lang = scriptLang(extras.scripts.post_lang); }
  const saved = savedLinks(extras.saved);
  if (saved) out.saved = saved;
  if (extras.grpc) { out.proto = extras.grpc.proto; out.grpc_method = extras.grpc.method; }
  if (extras.settings) {
    out.settings = {
      timeout_ms: extras.settings.timeout_ms ?? null,
      follow_redirects: extras.settings.follow_redirects ?? true,
      verify_ssl: extras.settings.tls_verify ?? true,
      ...(extras.settings.send_direct ? { send_direct: true } : {}),
    };
  }
  return out;
}

// ── Open-tab persistence ─────────────────────────────────────────────────────
// Open request tabs survive app relaunches: the full drafts + active index are
// written per-workspace to localStorage (same pattern as the Git page's open
// repo tabs) and restored by loadAll(). Two windows on the same workspace are
// last-write-wins per debounce window — acceptable for a device-local editor.

export function tabsKey(wid: Id): string {
  return `otto_api_tabs_v1:${wid}`;
}
/** Re-entering the API page within this long of a successful load reuses it. */
/** The API page's folded folders (CollectionsTree), per home workspace. */
export function foldsKey(wid: Id): string {
  return `otto_api_col_collapsed:${wid}`;
}

export const RELOAD_FRESH_MS = 60_000;
/** Full saved requests kept after open (tabs' rows are always kept). */
export const FULL_REQUESTS_MAX = 64;

/** The tree/search row of a full saved request (see `ApiRequestItem`). */
export function requestItem(r: ApiRequest): ApiRequestItem {
  return {
    id: r.id,
    workspace_id: r.workspace_id,
    name: r.name,
    method: r.method,
    url: r.url,
    collection_id: r.collection_id ?? null,
    auth_type: r.auth?.type ?? 'none',
    has_ssh: !!r.ssh_connection_id,
    has_k8s: !!r.k8s_route,
    agent_authored: !!(r.extras && typeof r.extras === 'object' && 'agent' in r.extras && r.extras.agent),
    updated_at: r.updated_at,
    position: r.position,
  };
}

/** `requests/summaries` rows → items (`position` falls back to list order,
 *  which the daemon sorts by position, for daemons that omit it). */
export function summaryItems(rows: ApiOverviewRequest[], wid: Id): ApiRequestItem[] {
  return rows.map((r, i) => ({ ...r, workspace_id: wid, position: r.position ?? i }));
}

/** Debounce for tab writes — the draft setter fires on every keystroke. */
export const TABS_WRITE_DELAY_MS = 250;
/** Body ceiling for the quota-exceeded fallback rewrite (chars). */
export const TABS_FALLBACK_BODY_MAX = 200_000;

export interface PersistedTabs {
  tabs: ApiDraft[];
  active: number;
}

const DRAFT_KINDS: ApiRequestKind[] = ['http', 'sse', 'websocket', 'grpc', 'message'];
const BODY_MODES: ApiBodyMode[] = ['none', 'json', 'raw', 'form', 'multipart', 'graphql'];

function isBase(b: unknown): b is SavedBase {
  if (typeof b !== 'object' || b === null) return false;
  const o = b as Record<string, unknown>;
  return ['version', 'name', 'auth', 'body', 'rest'].every((k) => typeof o[k] === 'string') && typeof o.bodyLength === 'number';
}

function isLost(l: unknown): l is LostCredential {
  if (typeof l !== 'object' || l === null) return false;
  const o = l as Record<string, unknown>;
  return ['auth', 'headers', 'query'].includes(o.in as string) && typeof o.key === 'string';
}

/** Rebuild a draft from an untrusted persisted blob; null when hopeless.
 *  Lenient by design (schema drift across versions must not lose a tab), but
 *  every field the builder renders is coerced to a safe shape. */
export function sanitizeDraft(raw: unknown): ApiDraft | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const d = raw as Partial<ApiDraft>;
  const str = (v: unknown, fb: string): string => (typeof v === 'string' ? v : fb);
  const kv = (rows: unknown): ApiKeyVal[] =>
    Array.isArray(rows)
      ? rows.filter(
          (r): r is ApiKeyVal =>
            typeof r === 'object' && r !== null &&
            typeof (r as ApiKeyVal).key === 'string' &&
            typeof (r as ApiKeyVal).value === 'string',
        )
      : [];
  return {
    ...blankDraft(),
    ...d,
    tabId: typeof d.tabId === 'string' ? d.tabId : newId(),
    requestId: typeof d.requestId === 'string' ? d.requestId : null,
    base: typeof d.requestId === 'string' && isBase(d.base) ? d.base : undefined,
    lostCredentials: Array.isArray(d.lostCredentials) ? d.lostCredentials.filter(isLost) : undefined,
    name: str(d.name, ''),
    kind: DRAFT_KINDS.includes(d.kind as ApiRequestKind) ? (d.kind as ApiRequestKind) : 'http',
    message: d.kind === 'message' ? sanitizeMessage(d.message) : undefined,
    method: str(d.method, 'GET') || 'GET',
    url: str(d.url, ''),
    headers: kv(d.headers),
    query: kv(d.query),
    body_mode: BODY_MODES.includes(d.body_mode as ApiBodyMode) ? (d.body_mode as ApiBodyMode) : 'none',
    body: str(d.body, ''),
    auth:
      typeof d.auth === 'object' && d.auth !== null && typeof (d.auth as ApiAuth).type === 'string'
        ? (d.auth as ApiAuth)
        : { type: 'none' },
    k8s_route: asRoute(d.k8s_route) ?? undefined,
    saved: savedLinks(d.saved),
    pre_lang: scriptLang(d.pre_lang),
    post_lang: scriptLang(d.post_lang),
  };
}

/** A non-negative integer setting, else 0 ("no limit"). */
export const countOr0 = (v: unknown): number => (typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : 0);

/** One request tab's response state (see "Per-tab response slots"). */
export interface TabResponse {
  resp: ApiResponse | null;
  error: string | null;
  tests: TestResult[];
  logs: string[];
  sending: boolean;
  ctrl: AbortController | null;
  /** When the slot last changed (LRU order). */
  at: number;
  /** Set when `resp`/`error` was restored from a history entry rather than
   *  sent in this session: when it ran, and whether only a preview of the
   *  body was stored. `through`: the cluster route it took. */
  history: { at: string; truncated: boolean; through?: string } | null;
}

/** Idle response slots kept beyond the visible one (LRU-evicted). */
export const MAX_TAB_RESPONSES = 20;
/** Total estimated response body bytes kept across all API client tabs (active tab always preserved). */
export const MAX_TAB_RESPONSE_BYTES = 24 * 1024 * 1024;

/** Estimated JS heap bytes held by one tab's response slot. */
export function tabResponseBytes(slot: TabResponse): number {
  let bytes = 0;
  if (slot.resp) {
    bytes += (slot.resp.body?.length ?? 0) * 2 + (slot.resp.body_base64?.length ?? 0) * 2;
  }
  if (slot.error) bytes += slot.error.length * 2;
  for (const log of slot.logs) bytes += log.length * 2;
  return bytes;
}

export function emptySlot(): TabResponse {
  return { resp: null, error: null, tests: [], logs: [], sending: false, ctrl: null, at: 0, history: null };
}

/** A history entry's stored response as a displayable `ApiResponse` (or the
 *  stored error). The stored body is a ≤64 KB preview; a `body_id` from the
 *  original send has long expired, so it is dropped. */
export function historyResponse(h: Pick<ApiHistoryEntry, 'response' | 'status' | 'duration_ms'>): { resp: ApiResponse | null; error: string | null } {
  const r = h.response;
  if (!r || typeof r !== 'object') return { resp: null, error: null };
  const o = r as Record<string, unknown>;
  if (typeof o.status !== 'number') {
    return { resp: null, error: typeof o.error === 'string' ? o.error : null };
  }
  const body = typeof o.body === 'string' ? o.body : '';
  const headers = Array.isArray(o.headers) ? (o.headers as ApiKeyVal[]) : [];
  return {
    error: null,
    resp: {
      status: o.status,
      status_text: typeof o.status_text === 'string' ? o.status_text : '',
      headers,
      body,
      body_base64: typeof o.body_base64 === 'string' ? o.body_base64 : '',
      body_id: null,
      truncated: o.truncated === true,
      too_large: o.too_large === true,
      duration_ms: typeof o.duration_ms === 'number' ? o.duration_ms : (h.duration_ms ?? 0),
      size_bytes: typeof o.size_bytes === 'number' ? o.size_bytes : body.length,
      content_type: typeof o.content_type === 'string' ? o.content_type
        : headers.find((x) => x.key.toLowerCase() === 'content-type')?.value ?? null,
      trace: Array.isArray(o.trace) ? (o.trace as ApiResponse['trace']) : [],
    },
  };
}
