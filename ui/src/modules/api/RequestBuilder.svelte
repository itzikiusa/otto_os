<script lang="ts" module>
  import type { ApiAuth as ModuleApiAuth, ApiBodyMode as ModuleApiBodyMode } from '../../lib/api/types';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const LazyApiDocsTab = lazyComponent(() => import('./ApiDocsTab.svelte'));
  interface GrpcMethod { name: string; full: string; input_type: string; output_type: string; input_schema: string; client_streaming: boolean; server_streaming: boolean; }
  interface GrpcService { name: string; methods: GrpcMethod[]; }
  const grpcServicesCache = new Map<string, GrpcService[]>();
  const lastGrpcTemplateByTab = new Map<string, string>();
  const wsSavedBody = new Map<string, { method: string; body_mode: ModuleApiBodyMode; body: string; ssh_connection_id?: string | null }>();
  const authBackupByTab = new Map<string, Partial<Record<ModuleApiAuth['type'], ModuleApiAuth>>>();
  let grpcCacheWorkspace: string | null = null;
</script>

<script lang="ts">
  // The request editor, shared by the full API page and the compact right
  // panel. Top to bottom: name + where it's saved (Save ⌘S, ⋯ for everything
  // else) · type + method + URL + Send · the {{variables}} this request uses
  // and what they resolve to · Params / Headers / Body / Auth / Scripts / Docs
  // / Settings, each with a one-line explanation.
  import { untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { runOAuthTokenFlow } from './oauthFlow';
  import Tabs from '../../lib/components/Tabs.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { focusAfterRowRemoval, rowListOf } from '../../lib/rowFocus';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import SaveRequestDialog from './SaveRequestDialog.svelte';
  import ImportDialog from './ImportDialog.svelte';
  import VarChipsBar from './VarChipsBar.svelte';
  import { composeDisplayUrl, syncUrlToParams } from './urlParams';
  import { buildMoveToMenuItems, moveSavedRequest } from './requestActions';
  import {
    beautifyXml, BODY_CHOICES, COMMON_HEADERS, contentTypeFor, fileToBase64, headerValues,
    QUICK_HEADERS, RAW_LANG, RAW_PATH, TEXT_TYPES, validateMultipartFile, withAutoContentType,
    type BodyChoice, type RawType,
  } from './builderHelpers';
  import { apiClient, HTTP_METHODS, defaultSettings, confirmNewHost, draftSecrets, type ApiDraft, type ApiRequestKind, type ApiSettings } from '../../lib/stores/apiClient.svelte';
  import { apiStream } from '../../lib/stores/apiStream.svelte';
  import { api, baseUrl, isAbortError, newHostConfirmHost } from '../../lib/api/client';
  import { confirmProd } from '../../lib/confirmProd';
  import { classifyProdTarget } from './prodGuard';
  import { generateCode, CODE_LANGS, type CodeLang } from '../../lib/api/codegen';
  import { collectionPaths, fullRequestUrl, requestVarNames, resolveVarForSend, splitVars, varNames } from '../../lib/api/apiVars';
  import type { ApiAuth, ApiBodyMode, ApiKeyVal, ApiSecretable, GrpcReflectReq } from '../../lib/api/types';
  import { isSecretRef } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard'; import { reindentJson } from '../../lib/jsonReindent';

  type Tab = 'params' | 'headers' | 'body' | 'auth' | 'settings' | 'scripts' | 'docs';

  interface Props {
    /** Compact mode (right panel): tighter, textareas instead of code editors. */
    compact?: boolean;
    /** The open editor tab (bindable, so the response pane can jump to Settings). */
    tab?: Tab;
  }
  let { compact = false, tab = $bindable('params') }: Props = $props();

  // The draft lives in the store so the page + panel share one editing target.
  const draft = $derived(apiClient.draft);
  const canEdit = $derived(ws.myRole !== 'viewer');

  /** Body editors stop colouring while a line is longer than this: a pasted
   *  minified JSON is one wrapped line of tens of thousands of highlight spans
   *  that every typed character re-laid out (see CodeEditor's prop). */
  const LONG_LINE_PLAIN = 20_000;

  // ── Body types ─────────────────────────────────────────────────────────────
  const bodyChoice = $derived<BodyChoice>(draft.body_mode === 'raw' ? 'text' : (draft.body_mode as BodyChoice));
  const rawActive = $derived(draft.body_mode === 'raw' || draft.body_mode === 'json');
  const formActive = $derived(draft.body_mode === 'form' || draft.body_mode === 'multipart');

  // Current raw sub-type, inferred from body_mode + the Content-Type header.
  const rawType = $derived(deriveRawType());
  function deriveRawType(): RawType {
    if (draft.body_mode === 'json') return 'JSON';
    if (draft.body_mode === 'raw') {
      const ct = currentContentType().toLowerCase();
      if (ct.includes('html')) return 'HTML';
      if (ct.includes('xml')) return 'XML';
      if (ct.includes('javascript')) return 'JavaScript';
      return 'Text';
    }
    return 'JSON';
  }
  function currentContentType(): string {
    return draft.headers.find((h) => h.key.trim().toLowerCase() === 'content-type')?.value ?? '';
  }
  const editorPath = $derived(draft.body_mode === 'graphql' ? 'body.graphql' : RAW_PATH[rawType]);
  const editorLang = $derived(draft.body_mode === 'graphql' ? '' : RAW_LANG[rawType]);

  /** Set body mode + raw sub-type in one shot, syncing the Content-Type header. */
  function applyBody(mode: ApiBodyMode, rt: RawType): void {
    const headers = withAutoContentType(draft.headers, contentTypeFor(mode, rt));
    apiClient.draft = { ...draft, body_mode: mode, headers };
  }
  function onBodyChoice(c: BodyChoice): void {
    switch (c) {
      case 'none': applyBody('none', 'Text'); break;
      case 'json': applyBody('json', 'JSON'); break;
      case 'text': applyBody('raw', rawType === 'JSON' ? 'Text' : rawType); break;
      default: applyBody(c, 'Text');
    }
  }
  function onRawType(rt: RawType): void {
    applyBody(rt === 'JSON' ? 'json' : 'raw', rt);
  }

  // ── Beautify / Minify + live JSON validation (U9) ──────────────────────────
  function beautify(): void {
    const body = draft.body;
    if (!body.trim()) return;
    try {
      let out: string;
      if (rawType === 'JSON' || draft.kind === 'grpc') { JSON.parse(body); out = reindentJson(body); }
      else if (rawType === 'XML' || rawType === 'HTML') out = beautifyXml(body);
      else { toasts.info('Nothing to format', 'Formatting works for JSON, XML and HTML bodies.'); return; }
      setField('body', out);
    } catch {
      toasts.error('Couldn’t format the body', rawType === 'JSON' || draft.kind === 'grpc' ? 'The body isn’t valid JSON.' : 'The body couldn’t be parsed.');
    }
  }
  function minifyJson(): void {
    const body = draft.body;
    if (!body.trim()) return;
    try {
      setField('body', JSON.stringify(JSON.parse(body)));
    } catch {
      toasts.error('Couldn’t minify JSON', 'The body isn’t valid JSON.');
    }
  }
  const JSON_LINT_MAX = 256 * 1024;
  const jsonSyntaxError = $derived.by((): string => {
    const isJsonBody = draft.kind === 'grpc' || draft.body_mode === 'json';
    if (!isJsonBody) return '';
    const b = draft.body;
    if (!b.trim() || b.length > JSON_LINT_MAX || b.includes('{{')) return '';
    try {
      JSON.parse(b);
      return '';
    } catch (e) {
      return e instanceof Error ? e.message : 'Invalid JSON';
    }
  });

  // ── Bidirectional URL <-> Params + {{variables}} ───────────────────────────
  let editingUrl = $state<string | null>(null);
  let urlHighlightEl = $state<HTMLDivElement | null>(null);
  let lastUrlTabId: string | undefined = undefined;
  let lastUrlReqId: string | null = null;
  $effect(() => {
    const tid = draft.tabId;
    const rid = draft.requestId;
    if (tid !== lastUrlTabId || rid !== lastUrlReqId) {
      lastUrlTabId = tid;
      lastUrlReqId = rid;
      untrack(() => { editingUrl = null; });
    }
  });
  const composedUrl = $derived(composeDisplayUrl(draft.url, draft.query));
  const shownUrl = $derived(editingUrl ?? composedUrl);
  const urlSegments = $derived(splitVars(shownUrl));
  function onUrlInput(raw: string): void {
    editingUrl = raw;
    const { baseUrl: nextBase, query: nextQuery } = syncUrlToParams(raw, draft.query);
    apiClient.draft = { ...draft, url: nextBase, query: nextQuery };
  }
  function onUrlBlur(): void {
    editingUrl = null;
  }
  function syncUrlScroll(e: Event): void {
    if (urlHighlightEl) urlHighlightEl.scrollLeft = (e.currentTarget as HTMLInputElement).scrollLeft;
  }

  const envForVars = $derived(apiClient.activeEnv);
  // History replay destination environment mismatch warning (UX #82).
  const recordedEnvId = $derived(apiClient.recordedHistoryEnv(draft.tabId));
  const recordedEnv = $derived(recordedEnvId ? (apiClient.environments.find((e) => e.id === recordedEnvId) ?? null) : null);
  const envMismatch = $derived(!!recordedEnvId && recordedEnvId !== (envForVars?.id ?? null));

  // The body's `{{vars}}` are scanned per keystroke only while it is small;
  // above 64 KB the scan (a regex over the whole body) runs 300 ms after the
  // last edit. URL / query / headers / auth stay live.
  const BODY_VAR_SCAN_SYNC_MAX = 64 * 1024;
  let deferredBodyVars = $state.raw<string[]>([]);
  $effect(() => {
    const body = draft.body;
    if (body.length <= BODY_VAR_SCAN_SYNC_MAX) return;
    const t = setTimeout(() => { deferredBodyVars = varNames(body); }, 300);
    return () => clearTimeout(t);
  });
  const bodyVars = $derived(draft.body.length <= BODY_VAR_SCAN_SYNC_MAX ? varNames(draft.body) : deferredBodyVars);
  const usedVars = $derived(
    requestVarNames(draft, bodyVars).map((n) => resolveVarForSend(n, apiClient.runtimeVars, envForVars)),
  );
  const usedVarsMap = $derived(new Map(usedVars.map((v) => [v.name, v])));
  // One shared header-value <datalist> driven by the focused header row key.
  let focusedHeaderKey = $state('');
  const activeHeaderValues = $derived(headerValues(focusedHeaderKey));
  // Params tab: the URL as sent — enabled rows appended and encoded, known
  // variables filled in (secrets / built-ins / missing ones stay {{name}}).
  const sentUrl = $derived(fullRequestUrl(draft.url, draft.query, apiClient.runtimeVars, envForVars, draft.auth));
  const sentUrlSegments = $derived(splitVars(sentUrl));

  // ── key/value rows ────────────────────────────────────────────────────────
  function addRow(which: 'headers' | 'query', key = '', value = ''): void {
    if (which === 'query') editingUrl = null;
    apiClient.draft = { ...draft, [which]: [...draft[which], { key, value, enabled: true }] };
  }
  function updateRow(which: 'headers' | 'query', i: number, patch: Partial<ApiKeyVal>): void {
    if (which === 'query') editingUrl = null;
    const rows = draft[which].map((r, idx) => (idx === i ? { ...r, ...patch } : r));
    apiClient.draft = { ...draft, [which]: rows };
  }
  function removeRow(which: 'headers' | 'query', i: number, e?: Event): void {
    if (which === 'query') editingUrl = null;
    const list = e ? rowListOf(e, '.kv-list') : null;
    apiClient.draft = { ...draft, [which]: draft[which].filter((_, idx) => idx !== i) };
    void focusAfterRowRemoval(list, i, '.add-row');
  }

  // ── form-body rows ─────────────────────────────────────────────────────────
  type FieldType = 'text' | 'file';
  interface FormRow { id: number; key: string; value: string; type: FieldType; filename?: string; missing_content?: boolean; size?: number; }
  let nextFormRowId = 1;
  function parseForm(s: string, mode: ApiBodyMode): FormRow[] {
    if (mode === 'multipart' && s.trim().startsWith('[')) {
      try {
        const arr = JSON.parse(s) as Partial<FormRow>[];
        return arr.map((r) => ({ id: nextFormRowId++, key: r.key ?? '', value: r.value ?? '', type: r.type === 'file' ? 'file' : 'text', filename: r.filename, missing_content: r.missing_content || (r.size !== undefined && !r.value) }));
      } catch { /* fall through to urlencoded parsing */ }
    }
    if (!s) return [];
    return s.split('&').map((pair) => {
      const eq = pair.indexOf('=');
      if (eq < 0) return { id: nextFormRowId++, key: decode(pair), value: '', type: 'text' as FieldType };
      return { id: nextFormRowId++, key: decode(pair.slice(0, eq)), value: decode(pair.slice(eq + 1)), type: 'text' as FieldType };
    });
  }
  function encodeForm(rows: FormRow[], mode: ApiBodyMode): string {
    const live = rows.filter((r) => r.key.trim() !== '');
    if (mode === 'multipart') {
      return JSON.stringify(live.map((r) => (r.type === 'file'
        ? { key: r.key, type: 'file', value: r.value, filename: r.filename ?? '', ...(r.missing_content ? {missing_content:true} : {}) }
        : { key: r.key, type: 'text', value: r.value })));
    }
    return live.map((r) => `${encodeURIComponent(r.key)}=${encodeURIComponent(r.value)}`).join('&');
  }
  function decode(s: string): string {
    try { return decodeURIComponent(s.replace(/\+/g, ' ')); } catch { return s; }
  }
  let formRows = $state<FormRow[]>([]);
  let lastFormEncoded = $state('');
  let lastFormScope = '';
  // Re-seed when the tab, body_mode, or body changes EXTERNALLY (import curl /
  // load a saved request / switch tabs) — keying by tabId + body_mode ensures
  // transient rows never bleed across tabs or form↔multipart modes (UX #68).
  $effect(() => {
    const body = draft.body;
    const mode = draft.body_mode;
    const scope = `${draft.tabId ?? ''}|${mode}`;
    if ((mode === 'form' || mode === 'multipart') && (scope !== lastFormScope || body !== lastFormEncoded)) {
      formRows = parseForm(body, mode);
      lastFormEncoded = body;
      lastFormScope = scope;
    } else if (mode !== 'form' && mode !== 'multipart') {
      lastFormScope = scope;
    }
  });
  function syncFormBody(): void {
    const enc = encodeForm(formRows, apiClient.draft.body_mode);
    lastFormEncoded = enc;
    apiClient.draft = { ...apiClient.draft, body: enc };
  }
  function addFormRow(): void {
    formRows = [...formRows, { id: nextFormRowId++, key: '', value: '', type: 'text' }];
    syncFormBody();
  }
  function updateFormRow(i: number, patch: Partial<FormRow>): void {
    formRows = formRows.map((r, idx) => (idx === i ? { ...r, ...patch } : r));
    syncFormBody();
  }
  function removeFormRow(i: number): void {
    formRows = formRows.filter((_, idx) => idx !== i);
    syncFormBody();
  }
  const multipartActive = $derived(draft.body_mode === 'multipart');
  async function pickFile(i: number, input: HTMLInputElement): Promise<void> {
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    // Validate single-file and aggregate size BEFORE reading into webview memory.
    const sizeErr = validateMultipartFile(file.size, formRows, i);
    if (sizeErr) {
      toasts.error('File too large for multipart body', sizeErr);
      return;
    }
    // Scope completion to (workspace, tabId, rowId) rather than full draft object
    // identity so editing an unrelated header/URL while reading never drops the file (UX #66).
    const tabId = apiClient.draft.tabId;
    const wid = ws.currentId;
    const rowId = formRows[i]?.id;
    if (rowId === undefined) return;
    const findRowIndex = (): number => {
      if (ws.currentId !== wid || apiClient.draft.tabId !== tabId || apiClient.draft.body_mode !== 'multipart') return -1;
      return formRows.findIndex((r) => r.id === rowId && r.type === 'file');
    };
    try {
      const value = await fileToBase64(file);
      const idx = findRowIndex();
      if (idx >= 0) updateFormRow(idx, { value, filename: file.name, missing_content: false, size: undefined });
    } catch {
      if (findRowIndex() >= 0) toasts.error('Couldn’t read the file', file.name);
    }
  }
  function setRowType(i: number, type: FieldType): void {
    updateFormRow(i, { type, value: '', filename: undefined }); // text ⇄ file aren't interchangeable
  }

  // ── field setters ──────────────────────────────────────────────────────────
  function setField<K extends keyof ApiDraft>(k: K, v: ApiDraft[K]): void {
    apiClient.draft = { ...draft, [k]: v };
  }
  const settings = $derived(draft.settings ?? defaultSettings());
  const settingsChanged = $derived(settings.timeout_ms != null || !settings.follow_redirects || !settings.verify_ssl || !!draft.ssh_connection_id);
  function setSetting<K extends keyof ApiSettings>(k: K, v: ApiSettings[K]): void {
    apiClient.draft = { ...draft, settings: { ...settings, [k]: v } };
  }
  function setAuth(patch: Partial<ApiAuth>): void {
    apiClient.draft = { ...draft, auth: { ...draft.auth, ...patch } as ApiAuth };
  }
  const AUTH_TYPES: { id: ApiAuth['type']; label: string; help: string }[] = [
    { id: 'none', label: 'No auth', help: 'Nothing is added. You can still set an Authorization header yourself.' },
    { id: 'bearer', label: 'Bearer token', help: 'Adds “Authorization: Bearer <token>”. Common for API tokens and JWTs.' },
    { id: 'basic', label: 'Basic auth', help: 'Adds “Authorization: Basic …” from a username and password.' },
    { id: 'api_key', label: 'API key', help: 'Sends a key/value pair as a header or a query parameter.' },
    { id: 'oauth2', label: 'OAuth 2.0', help: 'Gets an access token from a token endpoint (or your browser) and sends it as a bearer token.' },
  ];
  const AUTH_SHORT: Record<string, string> = { none: '', bearer: 'Bearer', basic: 'Basic', api_key: 'API key', oauth2: 'OAuth' };
  let showBearerToken = $state(false);
  let showApiKeyValue = $state(false);
  $effect(() => {
    void draft.tabId;
    untrack(() => { showBearerToken = false; showApiKeyValue = false; });
  });
  function setAuthType(type: ApiAuth['type']): void {
    const tabKey = draft.tabId ?? 'default';
    // Preserve typed auth fields per auth type when toggling away and back (U11).
    let bag = authBackupByTab.get(tabKey);
    if (!bag) { bag = {}; authBackupByTab.set(tabKey, bag); }
    bag[draft.auth.type] = { ...draft.auth };
    const restored = bag[type];
    if (restored) {
      apiClient.draft = { ...draft, auth: { ...restored } };
      return;
    }
    let auth: ApiAuth;
    switch (type) {
      case 'bearer': auth = { type, token: '' }; break;
      case 'basic': auth = { type, username: '', password: '' }; break;
      case 'api_key': auth = { type, key: '', value: '', in: 'header' }; break;
      case 'oauth2': auth = { type, grant: 'client_credentials', token_url: '', client_id: '', client_secret: '', scope: '', username: '', password: '', refresh_token: '', access_token: '', token_type: 'Bearer' }; break;
      default: auth = { type: 'none' };
    }
    apiClient.draft = { ...draft, auth };
  }
  // ── Keychain-backed secret members ─────────────────────────────────────────
  // A saved secret comes back as a {"$secret": ref} marker: render it masked
  // (empty input + placeholder); typing replaces it with plaintext, which the
  // daemon re-migrates to the Keychain on the next save.
  function secretValue(v: ApiSecretable | undefined): string {
    return typeof v === 'string' ? v : '';
  }
  function secretPlaceholder(v: ApiSecretable | undefined, fallback: string): string {
    return isSecretRef(v) ? '•••••• stored in Keychain — type to replace' : fallback;
  }
  let fetchingToken = $state(false);
  let oauthAbort: AbortController | null = null;
  /** Inline field error under Token URL (never a toast for a field error). */
  let tokenUrlError = $state('');
  const cancelOAuthToken = (): void => {
    oauthAbort?.abort();
    oauthAbort = null;
    fetchingToken = false;
  };
  // Cancel any in-flight OAuth poll on unmount, workspace switch, or tab switch.
  $effect(() => { void ws.currentId; void draft.tabId; return cancelOAuthToken; });

  async function fetchOAuthToken(): Promise<void> {
    if (fetchingToken || draft.auth.type !== 'oauth2') return;
    const wid = ws.currentId;
    if (!wid) return;
    const tabId = draft.tabId;
    if (!draft.auth.token_url.trim()) { tokenUrlError = 'Enter the OAuth token endpoint first.'; return; }
    tokenUrlError = '';
    cancelOAuthToken();
    const ac = new AbortController();
    oauthAbort = ac;
    fetchingToken = true;
    try {
      const outcome = await runOAuthTokenFlow({
        wid, draft, signal: ac.signal,
        isCurrent: () => ws.currentId === wid && apiClient.draft.tabId === tabId,
      });
      if (outcome.kind === 'signed_in') {
        toasts.success('Signed in', 'The access token is stored in the Keychain.');
      } else if (outcome.kind === 'token') {
        setAuth({ access_token: outcome.access_token, token_type: outcome.token_type, refresh_token: outcome.refresh_token });
        toasts.success('Access token received', `${outcome.token_type} · expires in ${outcome.expires_in ?? '?'} s`);
      }
    } catch (e) {
      if (!ac.signal.aborted && !isAbortError(e)) toastError('Couldn’t get a token', e);
    } finally {
      if (oauthAbort === ac) { oauthAbort = null; fetchingToken = false; }
    }
  }

  // ── request kind: HTTP is the default, so its select shows only for SSE / WebSocket / gRPC (picked from the method menu's Protocol group)
  const REQUEST_KINDS: { id: ApiRequestKind; label: string; title: string }[] = [
    { id: 'http', label: 'HTTP', title: 'A normal HTTP request (REST, GraphQL)' },
    { id: 'sse', label: 'SSE', title: 'Server-sent events: keep the connection open and stream events' },
    { id: 'websocket', label: 'WebSocket', title: 'A two-way WebSocket connection' },
    { id: 'grpc', label: 'gRPC', title: 'Call a gRPC method (unary or server-streaming)' },
  ];
  const isStreaming = $derived(draft.kind === 'sse' || draft.kind === 'websocket');
  function setKind(k: ApiRequestKind): void {
    if (apiStream.active) apiStream.disconnect(draft.tabId);
    const tabKey = draft.tabId;
    if (k === 'websocket' && draft.kind !== 'websocket') {
      // Preserve HTTP body, method & SSH tunnel across HTTP↔WebSocket round-trip
      // while clearing ssh_connection_id so hidden HTTP tunnel settings never
      // silently block WebSocket connections.
      if (tabKey) {
        wsSavedBody.set(tabKey, {
          method: draft.method,
          body_mode: draft.body_mode,
          body: draft.body,
          ssh_connection_id: draft.ssh_connection_id ?? null,
        });
      }
      apiClient.draft = { ...draft, kind: k, method: 'GET', body_mode: 'none', body: '', ssh_connection_id: null };
      return;
    }
    if (draft.kind === 'websocket' && k !== 'websocket' && tabKey) {
      const restored = wsSavedBody.get(tabKey);
      if (restored) {
        wsSavedBody.delete(tabKey);
        apiClient.draft = { ...draft, kind: k, ...restored };
        return;
      }
    }
    apiClient.draft = { ...draft, kind: k };
  }

  // ── editor tabs ────────────────────────────────────────────────────────────
  const liveCount = (rows: ApiKeyVal[]) => rows.filter((r) => r.enabled !== false && r.key.trim() !== '').length;
  const scriptCount = $derived((draft.pre_request_script?.trim() ? 1 : 0) + (draft.post_response_script?.trim() ? 1 : 0));
  const tabs = $derived.by((): { id: Tab; label: string; count?: string }[] => {
    const n = (v: number) => (v ? String(v) : undefined);
    if (draft.kind === 'grpc') return [{ id: 'body', label: 'Message' }, { id: 'headers', label: 'Metadata', count: n(liveCount(draft.headers)) }];
    const params = { id: 'params' as Tab, label: 'Params', count: n(liveCount(draft.query)) };
    const headers = { id: 'headers' as Tab, label: 'Headers', count: n(liveCount(draft.headers)) };
    const auth = { id: 'auth' as Tab, label: 'Auth', count: AUTH_SHORT[draft.auth.type] || undefined };
    const settingsTab = { id: 'settings' as Tab, label: 'Settings', count: settingsChanged ? 'custom' : undefined };
    if (draft.kind === 'websocket') return [params, headers, auth, settingsTab];
    return [
      params, headers,
      { id: 'body', label: 'Body', count: draft.body_mode === 'none' ? undefined : BODY_CHOICES.find((c) => c.id === bodyChoice)?.label.split(' ')[0] },
      auth,
      { id: 'scripts', label: 'Scripts', count: n(scriptCount) },
      { id: 'docs', label: 'Docs' },
      settingsTab,
    ];
  });
  // Keep the active tab valid for the current kind's tab strip.
  $effect(() => {
    if (!tabs.some((t) => t.id === tab)) tab = tabs[0].id;
  });
  // Hydrate SSH connections lazily when Settings is opened (perf A13).
  $effect(() => {
    const wid = ws.currentId;
    if (wid && tab === 'settings') untrack(() => void apiClient.loadSshConnections());
  });

  // ── gRPC state (cached per tabId so switching tabs keeps reflected methods) ─
  let grpcCacheTick = $state(0);
  const grpcServices = $derived((void grpcCacheTick, draft.tabId ? (grpcServicesCache.get(draft.tabId) ?? []) : []));
  const activeGrpcMethod = $derived(
    draft.kind === 'grpc' && draft.grpc_method
      ? (grpcServices.flatMap((s) => s.methods).find((m) => m.full === draft.grpc_method) ?? null)
      : null,
  );
  let grpcParsing = $state(false);
  let protoInput = $state<HTMLInputElement | null>(null);
  function setGrpcServices(tabId: string | undefined, services: GrpcService[]): void {
    if (!tabId) return;
    if (services.length > 0) grpcServicesCache.set(tabId, services);
    else grpcServicesCache.delete(tabId);
    grpcCacheTick++;
  }
  function firstSupportedGrpcMethod(services: GrpcService[]): GrpcMethod | null {
    for (const s of services) {
      const m = s.methods.find((x) => !x.client_streaming);
      if (m) return m;
    }
    return null;
  }

  async function onProtoFile(input: HTMLInputElement): Promise<void> {
    const f = input.files?.[0];
    input.value = '';
    if (!f) return;
    const owner = apiClient.draft;
    const wid = ws.currentId;
    const current = () => ws.currentId === wid && apiClient.draft === owner;
    try {
      const text = await f.text();
      if (!current()) return;
      apiClient.draft = { ...owner, proto: text, grpc_method: '' };
      setGrpcServices(owner.tabId, []);
      await parseProto();
    } catch {
      if (current()) toasts.error('Couldn’t read the file', f.name);
    }
  }
  async function parseProto(): Promise<void> {
    const wid = ws.currentId;
    if (!wid) return;
    if (!draft.proto?.trim()) { toasts.error('No .proto file', 'Upload a .proto file first.'); return; }
    const owner = apiClient.draft;
    const current = () => ws.currentId === wid && apiClient.draft === owner;
    grpcParsing = true;
    try {
      const res = await api.post<{ services: GrpcService[] }>(`/workspaces/${wid}/api-client/grpc/describe`, { proto: draft.proto });
      if (!current()) return;
      setGrpcServices(owner.tabId, res.services);
      const first = firstSupportedGrpcMethod(res.services);
      if (first && !draft.grpc_method) selectGrpcMethod(first);
      toasts.success('Read the .proto file', `${res.services.length} service(s)`);
    } catch (e) {
      if (current()) toastError('Couldn’t read the .proto file', e);
    } finally {
      grpcParsing = false;
    }
  }
  let grpcReflecting = $state(false);
  async function reflectGrpc(): Promise<void> {
    const wid = ws.currentId;
    if (!wid) return;
    if (!draft.url.trim()) { toasts.error('Enter the server URL first', 'Reflection asks the gRPC server for its services.'); return; }
    // Stage reflection before touching any uploaded .proto so a failed reflection
    // never discards the user's schema (UX #70).
    const owner = apiClient.draft;
    const current = () => ws.currentId === wid && apiClient.draft === owner;
    grpcReflecting = true;
    try {
      const env = apiClient.activeEnv;
      const body: GrpcReflectReq = {url:owner.url, headers:owner.headers.filter(h => h.enabled !== false && h.key.trim() !== ''),
        environment_id:env?.id ?? null,vars:{...apiClient.runtimeVars}};
      let res: {services:GrpcService[]};
      try { res = await api.long.post<{services:GrpcService[]}>(`/workspaces/${wid}/api-client/grpc/reflect`, body); }
      catch (e) {
        const host = newHostConfirmHost(e);
        if (host === null || !current()) throw e;
        const ok = await confirmNewHost(host, {method:'gRPC reflection',url:body.url,secrets:draftSecrets(owner,env)});
        if (!ok || !current()) return;
        res = await api.long.post<{services:GrpcService[]}>(`/workspaces/${wid}/api-client/grpc/reflect`, {...body,confirm_new_host:true});
      }
      if (!current()) return;
      if (owner.proto?.trim()) apiClient.draft = { ...apiClient.draft, proto: '' };
      setGrpcServices(owner.tabId, res.services);
      const first = firstSupportedGrpcMethod(res.services);
      if (first) selectGrpcMethod(first);
      toasts.success('Loaded services from the server', `${res.services.length} service(s)`);
    } catch (e) {
      if (current()) toastError('Couldn’t read server reflection', e);
    } finally {
      grpcReflecting = false;
    }
  }
  $effect(() => {
    const wid = ws.currentId;
    const openIds = apiClient.tabs.map((t) => t.tabId);
    const activeTabId = draft.tabId;
    untrack(() => {
      apiStream.reconcileTabs(wid, openIds, activeTabId);
      if (grpcCacheWorkspace !== wid) {
        grpcCacheWorkspace = wid;
        lastGrpcTemplateByTab.clear();
        wsSavedBody.clear();
        authBackupByTab.clear();
        if (grpcServicesCache.size > 0) {
          grpcServicesCache.clear();
          grpcCacheTick++;
        }
      } else {
        const live = new Set(openIds);
        for (const k of [...lastGrpcTemplateByTab.keys()]) if (!live.has(k)) lastGrpcTemplateByTab.delete(k);
        for (const k of [...wsSavedBody.keys()]) if (!live.has(k)) wsSavedBody.delete(k);
        for (const k of [...authBackupByTab.keys()]) if (!live.has(k)) authBackupByTab.delete(k);
        if (grpcServicesCache.size > 0) {
          let pruned = false;
          for (const k of [...grpcServicesCache.keys()]) {
            if (!live.has(k)) { grpcServicesCache.delete(k); pruned = true; }
          }
          if (pruned) grpcCacheTick++;
        }
      }
    });
  });
  function selectGrpcMethod(m: GrpcMethod): void {
    const cur = apiClient.draft;
    const tabKey = cur.tabId ?? 'default';
    const prevGenerated = lastGrpcTemplateByTab.get(tabKey);
    // Replace the body with the method's template when empty OR still equal to
    // the previous auto-generated template; preserve custom edits (UX #72).
    const useTemplate = !cur.body?.trim() || (prevGenerated !== undefined && cur.body === prevGenerated);
    const nextBody = useTemplate ? m.input_schema : cur.body;
    if (useTemplate) lastGrpcTemplateByTab.set(tabKey, m.input_schema);
    apiClient.draft = { ...cur, grpc_method: m.full, body: nextBody };
  }
  function resetGrpcBodyToTemplate(): void {
    if (!activeGrpcMethod) return;
    const tabKey = draft.tabId ?? 'default';
    lastGrpcTemplateByTab.set(tabKey, activeGrpcMethod.input_schema);
    setField('body', activeGrpcMethod.input_schema);
  }
  function onGrpcMethodChange(full: string): void {
    const m = grpcServices.flatMap((s) => s.methods).find((x) => x.full === full);
    if (m && !m.client_streaming) selectGrpcMethod(m);
  }

  // ── actions ────────────────────────────────────────────────────────────────
  async function send(): Promise<void> {
    if (isStreaming && apiStream.active) { apiStream.disconnect(draft.tabId); return; }
    const envId = apiClient.activeEnv?.id ?? null;
    const envName = apiClient.activeEnv?.name;
    const plainVars = { ...apiClient.activeEnv?.variables, ...apiClient.runtimeVars };
    const prod = classifyProdTarget({
      envName,
      url: draft.url,
      vars: plainVars,
      kind: draft.kind,
      method: draft.method,
      preRequestScript: draft.pre_request_script,
    });
    if (prod.isProd && prod.mayMutate) {
      const tabId = draft.tabId, wid = ws.currentId;
      const snapUrl = draft.url, snapMethod = draft.method, snapKind = draft.kind, snapPre = draft.pre_request_script ?? '';
      const targetUrl = prod.resolvedUrl || '(no URL)';
      const isGrpc = draft.kind === 'grpc';
      const scriptNote = prod.scriptCanAlterRequest ? ' (pre-request script may modify URL or method)' : '';
      const ok = await confirmProd({
        env: 'prod', verb: isGrpc ? 'Invoke' : 'Send', danger: true,
        title: isGrpc ? 'Invoke gRPC on production?' : 'Send request to production?',
        where: `${prod.reason} · ${targetUrl}`,
        what: (isGrpc ? `gRPC ${draft.grpc_method || '(no method)'}` : `${draft.method.toUpperCase()} ${targetUrl}`) + scriptNote,
      });
      // Bind consent strictly to the confirmed draft, environment, and script.
      const cur = apiClient.draft;
      if (
        !ok ||
        ws.currentId !== wid ||
        cur.tabId !== tabId ||
        (apiClient.activeEnv?.id ?? null) !== envId ||
        cur.url !== snapUrl ||
        cur.method !== snapMethod ||
        cur.kind !== snapKind ||
        (cur.pre_request_script ?? '') !== snapPre
      ) return;
    }
    switch (draft.kind) {
      case 'http': void apiClient.execute(); break;
      case 'grpc': void apiClient.executeGrpc(); break;
      case 'sse':
      case 'websocket':
        if (ws.currentId) apiStream.connect(ws.currentId, draft.kind, {
          method: draft.method, url: draft.url, headers: draft.headers, query: draft.query,
          body: draft.body, body_mode: draft.body_mode, auth: draft.auth,
          environment_id: apiClient.activeEnv?.id ?? null, vars: { ...apiClient.runtimeVars },
          timeout_ms: draft.settings?.timeout_ms ?? null,
          follow_redirects: draft.settings?.follow_redirects ?? true,
          verify_ssl: draft.settings?.verify_ssl ?? true,
          // WebSocket relay does not support SSH tunnels; omit any leftover tunnel id.
          ssh_connection_id: draft.kind === 'websocket' ? null : (draft.ssh_connection_id ?? null),
        }, draft.tabId);
        break;
    }
  }
  const sendLabel = $derived(draft.kind === 'grpc' ? 'Invoke' : isStreaming ? (apiStream.active ? 'Disconnect' : 'Connect') : 'Send');
  const sendBusy = $derived(apiClient.sending || apiStream.status === 'connecting');

  function onUrlKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter') { e.preventDefault(); send(); }
  }

  // ⌘↵ send · ⌘S save (⌘T / ⌘D are claimed by the page via keyContext).
  // Window-level, but SCOPED: only while focus is inside this builder's own
  // surface — the API page for the full builder (or nothing focused at all),
  // the right panel for the compact one. Otherwise ⌘S in a vault note or ⌘↵
  // in a DB dialog would also save / SEND the API request, and with the page
  // and the panel both mounted one keypress would send twice.
  let rootEl = $state<HTMLDivElement>();
  function ownsShortcut(): boolean {
    if (!rootEl) return false;
    const active = document.activeElement;
    if (!active || active === document.body) return !compact;
    const scope = (compact ? rootEl.closest('.panel') : rootEl.closest('.api-root')) ?? rootEl;
    return scope.contains(active);
  }
  function onDocKeydown(e: KeyboardEvent): void {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || ui.overlayOpen) return;
    if (e.defaultPrevented || (e.key !== 'Enter' && e.key !== 's') || !ownsShortcut()) return;
    if (e.key === 'Enter') { e.preventDefault(); send(); }
    else { e.preventDefault(); void save(); }
  }

  function stopRequest(): void {
    if (draft.kind === 'http' || draft.kind === 'grpc') apiClient.cancelExecute();
    else apiStream.disconnect(draft.tabId);
  }
  const canStop = $derived(((draft.kind === 'http' || draft.kind === 'grpc') && apiClient.sending) || (isStreaming && apiStream.active));

  /** Paste a curl command straight into the address bar → import it. */
  function onUrlPaste(e: ClipboardEvent): void {
    const text = e.clipboardData?.getData('text') ?? '';
    if (/^\s*curl[\s]/i.test(text)) {
      e.preventDefault();
      editingUrl = null;
      void apiClient.importCurl(text);
    }
  }

  // Session variables (in-memory, per workspace).
  let varsOpen = $state(false);
  const varEntries = $derived(Object.entries(apiClient.runtimeVars));
  let newVarKey = $state('');
  let newVarVal = $state('');
  function addVar(): void {
    if (!newVarKey.trim()) return;
    apiClient.setRuntimeVar(newVarKey.trim(), newVarVal);
    newVarKey = '';
    newVarVal = '';
  }

  let cookiesOpen = $state(false);
  function openCookies(): void {
    cookiesOpen = true;
    void apiClient.loadCookies();
  }
  /** Settings → "Allow private addresses". Turning it ON relaxes the SSRF guard
   *  (metadata + the daemon stay blocked) for everyone, so it asks first — the same confirm as the
   *  response pane's "Allow private addresses" button. A failed save puts the
   *  box back and says why (not always "admins only"). */
  async function setAllowLocal(input: HTMLInputElement): Promise<void> {
    const on = input.checked;
    if (on && !(await confirmer.ask(
      'API requests in this workspace will be able to reach localhost and private-network addresses (10.x, 192.168.x, …). Cloud-metadata addresses (169.254.x) and Otto’s own port (7700) stay blocked. Use this for local development servers. Everyone in the workspace is affected; you can block them again here.',
      { title: 'Allow private addresses?', confirmLabel: 'Allow private addresses', danger: false },
    ))) {
      input.checked = false;
      return;
    }
    try {
      await apiClient.setAllowLocal(on);
    } catch (e) {
      input.checked = !on;
      toasts.error('Couldn’t change the setting', loadErrorText(e) || 'Only a workspace admin can change it.');
    }
  }
  async function clearCookies(): Promise<void> {
    if (!(await confirmer.ask('Delete every cookie Otto has collected for this workspace? Later requests won’t send them.', { title: 'Clear cookies', confirmLabel: 'Clear cookies' }))) return;
    await apiClient.clearCookies();
  }

  let codeOpen = $state(false);
  let codeLang = $state<CodeLang>('curl');
  const codeSnippet = $derived(codeOpen ? generateCode(draft, codeLang) : '');
  async function copyNotify(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  let importOpen = $state(false);

  // ── save ─────────────────────────────────────────────────────────────────
  let saveOpen = $state(false);
  const saved = $derived(draft.requestId ? apiClient.requests.find((r) => r.id === draft.requestId) : undefined);
  const paths = $derived(collectionPaths(apiClient.collections));
  const location = $derived.by(() => {
    if (!saved) return null;
    return saved.collection_id ? (paths.find((p) => p.id === saved.collection_id)?.path ?? 'Collection') : 'Ungrouped';
  });
  const dirty = $derived(apiClient.isDirty(draft));

  /** ⌘S: a saved request saves in place; a new one asks for a name and a place. */
  async function save(): Promise<void> {
    if (!canEdit) {
      toasts.error('Read-only', 'You have viewer access to this workspace, so you can’t save requests.');
      return;
    }
    if (saved) {
      await apiClient.saveDraft(draft.name?.trim() || saved.name, saved.collection_id ?? null);
      return;
    }
    saveOpen = true;
  }
  function saveAsCopy(): void {
    apiClient.duplicateDraft();
    saveOpen = true;
  }
  async function deleteSaved(): Promise<void> {
    if (!saved) return;
    if (!(await confirmer.ask(`Delete the saved request “${saved.name}”? Its stored credentials are removed from the Keychain. This tab stays open as an unsaved copy.`, { title: 'Delete request' }))) return;
    await apiClient.deleteRequest(saved.id);
  }

  function openMoveMenu(e: MouseEvent): void {
    if (!saved || !canEdit) return;
    ctxMenu.show(
      e,
      buildMoveToMenuItems(saved.collection_id ?? null, (colId) => void moveSavedRequest(saved.id, colId)),
    );
  }

  function moreMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      { label: 'Duplicate  ⌘D', icon: 'copy', action: () => apiClient.duplicateDraft() },
      ...(saved && canEdit ? [{ label: 'Save as a copy…', icon: 'plus', action: saveAsCopy }] : []),
      { separator: true },
      { label: 'Copy as curl', icon: 'terminal', action: () => void copyNotify(apiClient.toCurl(), 'as curl') },
      { label: 'Generate code…', icon: 'function', action: () => (codeOpen = true) },
      { label: 'Import from curl…', icon: 'download', action: () => (importOpen = true) },
      { separator: true },
      { label: 'Session variables…', icon: 'key', action: () => (varsOpen = true) },
      { label: 'Cookie jar…', icon: 'archive', action: openCookies },
    ];
    if (saved && canEdit) items.push({ separator: true }, { label: 'Delete request…', icon: 'trash', danger: true, action: () => void deleteSaved() });
    ctxMenu.show(e, items);
  }
</script>

<svelte:window onkeydown={onDocKeydown} />

<div class="builder" class:compact bind:this={rootEl}>
  <div class="name-row">
      <input
        class="name-input"
        size={Math.min(48, Math.max(14, (draft.name || apiClient.tabLabel({ ...draft, name: '' })).length + 2))}
        value={draft.name}
        placeholder={apiClient.tabLabel({ ...draft, name: '' })}
        aria-label="Request name"
        oninput={(e) => setField('name', (e.currentTarget as HTMLInputElement).value)}
        spellcheck="false"
      />
      {#if saved && canEdit && location}
        <button
          type="button"
          class="where where-btn"
          aria-haspopup="menu"
          title="{location} — click to move to another collection"
          onclick={openMoveMenu}
        >
          <Icon name="folder" size={12} /><span class="trunc">{location}</span><Icon name="chevronDown" size={12} />
        </button>
        {#if dirty}<span class="edited">· Edited</span>{/if}
      {:else}
        <span class="where" title={location ?? 'Not saved yet'}>
          {#if location}<Icon name="folder" size={12} /><span class="trunc">{location}</span>{:else}Not saved{/if}
          {#if dirty && saved}<span class="edited">· Edited</span>{/if}
        </span>
      {/if}
      <span class="grow"></span>
      <button class="btn small" onclick={() => void save()} title={canEdit ? 'Save request (⌘S)' : 'Viewers can’t save requests'} disabled={!canEdit}>Save</button>
      <button class="icon-btn" onclick={moreMenu} aria-label="More request actions" title="More request actions"><Icon name="more" size={14} /></button>
  </div>

  {#if apiClient.replayIssue()}
    <div class="tab-help" data-testid="incomplete-history" use:announceShown={apiClient.replayIssue() ?? ''}>
      <p>{apiClient.replayIssue()}</p>
      {#if draft.historyReplay?.requestId}
        <button type="button" class="btn small" onclick={() => void apiClient.openHistorySavedRequest()}>Open current saved request</button>
      {/if}
    </div>
  {/if}

  {#if envMismatch}
    <div class="env-mismatch" role="note">
      <Icon name="info" size={13} />
      <span>
        This history entry ran with <strong>{recordedEnv?.name ?? 'another environment'}</strong>; active environment is <strong>{envForVars?.name ?? 'No environment'}</strong>.
      </span>
      {#if recordedEnv && canEdit}
        <button type="button" class="btn small" onclick={() => { void apiClient.activateEnvironment(recordedEnv.id); apiClient.clearRecordedHistoryEnv(draft.tabId); }}>Switch to {recordedEnv.name}</button>
      {/if}
      <button type="button" class="icon-btn" aria-label="Dismiss environment notice" title="Dismiss" onclick={() => apiClient.clearRecordedHistoryEnv(draft.tabId)}><Icon name="x" size={12} /></button>
    </div>
  {/if}

  <!-- type + method + URL + Send -->
  <div class="urlbar">
    {#if draft.kind !== 'http'}<select class="kind" value={draft.kind} aria-label="Request type" title={REQUEST_KINDS.find((k) => k.id === draft.kind)?.title}
      onchange={(e) => setKind((e.currentTarget as HTMLSelectElement).value as ApiRequestKind)}>
      {#each REQUEST_KINDS as k (k.id)}<option value={k.id} title={k.title}>{k.label}</option>{/each}
    </select>{/if}
    {#if draft.kind === 'http' || draft.kind === 'sse'}
      <select class="method" value={draft.method} aria-label="HTTP method" onchange={(e) => { const v = (e.currentTarget as HTMLSelectElement).value; if (REQUEST_KINDS.some((k) => k.id === v)) setKind(v as ApiRequestKind); else setField('method', v); }}>
        {#each HTTP_METHODS as m (m)}<option value={m}>{m}</option>{/each}{#if draft.kind === 'http'}<optgroup label="Protocol">{#each REQUEST_KINDS.slice(1) as k (k.id)}<option value={k.id} title={k.title}>{k.label}</option>{/each}</optgroup>{/if}
      </select>
    {/if}
    <div class="url-wrap">
      <!-- Highlight layer mirrors the input value exactly (same font + padding + scrollLeft). -->
      <div class="url-layer url-highlight" bind:this={urlHighlightEl} aria-hidden="true">
        {#each urlSegments as seg, i (i)}<span class:var={seg.isVar} class:missing={seg.isVar && !!seg.name && usedVarsMap.get(seg.name)?.kind === 'missing'}>{seg.text}</span>{/each}
      </div>
      <input
        class="url-layer url-input"
        placeholder={draft.kind === 'websocket' ? 'wss://echo.example.com/socket' : draft.kind === 'grpc' ? 'https://grpc.example.com:443' : 'https://api.example.com/v1/users  or  {{base_url}}/users'}
        value={shownUrl}
        oninput={(e) => onUrlInput((e.currentTarget as HTMLInputElement).value)}
        onscroll={syncUrlScroll}
        onblur={onUrlBlur}
        onkeydown={onUrlKeydown}
        onpaste={onUrlPaste}
        spellcheck="false"
        autocomplete="off"
        aria-label="Request URL"
        dir="ltr"
      />
    </div>
    <button class="btn primary send" onclick={send} disabled={sendBusy} title="{sendLabel} (⌘↵)">
      <Icon name="send" size={13} />{sendBusy ? 'Sending…' : sendLabel}
    </button>
    {#if canStop}
      <button class="btn stop" onclick={stopRequest} title="Stop the in-flight request"><Icon name="stop" size={12} />Stop</button>
    {/if}
  </div>

  <!-- what the {{variables}} resolve to -->
  {#if usedVars.length > 0}
    <VarChipsBar {usedVars} env={envForVars} {canEdit} />
  {:else if !compact && !draft.url.trim()}
    <p class="tip">Type or paste a URL, or paste a whole <code>curl</code> command. Use <code>{'{{name}}'}</code> to insert a value from the active environment.</p>
  {/if}

  {#if draft.kind === 'grpc'}
    <div class="grpc-panel">
      <p class="tab-help">gRPC needs the service definition: upload the <code>.proto</code> file, or ask a server with reflection enabled to describe itself.</p>
      <div class="grpc-row">
        <input bind:this={protoInput} type="file" accept=".proto" hidden onchange={(e) => onProtoFile(e.currentTarget as HTMLInputElement)} />
        <button type="button" class="btn small file-btn" onclick={() => protoInput?.click()}>
          <Icon name="file" size={12} />{draft.proto?.trim() ? 'Replace .proto…' : 'Upload .proto…'}
        </button>
        <button class="btn small" onclick={reflectGrpc} disabled={grpcReflecting} title="List services via server reflection (no .proto needed)">
          <Icon name="refresh" size={12} />{grpcReflecting ? 'Loading methods…' : 'Load from server'}
        </button>
        {#if draft.proto?.trim()}
          <button class="btn small ghost" onclick={parseProto} disabled={grpcParsing}>{grpcParsing ? 'Reading…' : 'Re-read .proto'}</button>
        {/if}
        {#if grpcServices.length > 0}
          <select class="input grpc-method" value={draft.grpc_method} onchange={(e) => onGrpcMethodChange((e.currentTarget as HTMLSelectElement).value)} aria-label="gRPC method">
            {#each grpcServices as svc (svc.name)}
              <optgroup label={svc.name}>
                {#each svc.methods as m (m.full)}
                  <option value={m.full} disabled={m.client_streaming}>
                    {m.name}{m.client_streaming ? ' (client streaming unsupported)' : m.server_streaming ? ' (server streaming)' : ''}
                  </option>
                {/each}
              </optgroup>
            {/each}
          </select>
        {:else if draft.grpc_method}
          <span class="dim-text">Method: <code>{draft.grpc_method}</code></span>
        {/if}
      </div>
    </div>
  {/if}

  {#if draft.kind === 'websocket'}<p class="tab-help">WebSocket connections support query parameters, headers, auth and a connection timeout. They can’t send a body, use an SSH tunnel, follow redirects or skip TLS verification.</p>{/if}
  {#if isStreaming && scriptCount}<p class="tab-help">Scripts only run for HTTP requests; this streaming connection ignores them.</p>{/if}

  <Tabs label="Request parts" {tabs} value={tab} onchange={(id) => (tab = id)} idBase="api-req" />

  <div class="tabbody" role="tabpanel" id="api-req-panel-{tab}" aria-labelledby="api-req-tab-{tab}">
    {#if tab === 'params'}
      <p class="tab-help">Added to the URL as <code>?key=value</code>. Untick a row to skip it.</p>
      {@render kvEditor('query', draft.query)}
      {#if draft.url.trim() && sentUrl !== draft.url.trim()}
        <div class="full-url">
          <div class="full-url-head">
            <span class="full-url-label" id="api-full-url-label">Full URL</span>
            <button class="icon-btn" title="Copy the full URL" aria-label="Copy the full URL" onclick={() => void copyNotify(sentUrl, 'URL')}><Icon name="copy" size={12} /></button>
          </div>
          <!-- Not an <output>: that is an implicit live region and would
               re-announce the whole URL on every keystroke. -->
          <div class="full-url-text mono" dir="ltr" role="group" aria-labelledby="api-full-url-label" data-testid="api-full-url">{#each sentUrlSegments as seg, i (i)}{#if seg.isVar}<span class="full-url-var" title="Filled in when sent">{seg.text}</span>{:else}{seg.text}{/if}{/each}</div>
        </div>
      {/if}
    {:else if tab === 'headers'}
      <p class="tab-help">{draft.kind === 'grpc' ? 'gRPC metadata sent with the call.' : 'Sent with the request. Content-Type follows the Body type unless you set it yourself.'}</p>
      {@render kvEditor('headers', draft.headers)}
      {#if draft.kind !== 'grpc'}
        <div class="quick">
          <span class="dim-text">Add:</span>
          {#each QUICK_HEADERS as [k, v] (k)}
            {#if !draft.headers.some((h) => h.key.toLowerCase() === k.toLowerCase())}
              <button class="btn ghost small" onclick={() => addRow('headers', k, v)}>{k}</button>
            {/if}
          {/each}
        </div>
      {/if}
    {:else if tab === 'body' && draft.kind === 'grpc'}
      <div class="bodybar">
        <span class="tab-help inline">The request message, as JSON.</span>
        <span class="grow"></span>
        {#if activeGrpcMethod && draft.body !== activeGrpcMethod.input_schema}
          <button type="button" class="btn ghost small" onclick={resetGrpcBodyToTemplate} title="Replace the message body with this method’s generated JSON template"><Icon name="undo" size={12} />Reset to method template</button>
        {/if}
        <button type="button" class="btn ghost small" onclick={minifyJson} title="Minify JSON">Minify</button>
        <button type="button" class="btn ghost small" onclick={beautify}>Format JSON</button>
      </div>
      {#if jsonSyntaxError}<p class="json-err mono">{jsonSyntaxError}</p>{/if}
      {#if compact}
        <textarea dir="ltr" class="input body-area mono" aria-label="Request message" value={draft.body} oninput={(e) => setField('body', (e.currentTarget as HTMLTextAreaElement).value)} placeholder={'{ }'} spellcheck="false"></textarea>
      {:else}
        <div class="body-editor"><LazyCodeEditor lsp={false} wrap highlightLineLimit={LONG_LINE_PLAIN} path="message.json" content={draft.body} root={ws.current?.root_path ?? ''} language="json" readOnly={false} onchange={(v) => setField('body', v)} /></div>
      {/if}
    {:else if tab === 'body'}
      <div class="bodybar">
        <label class="inline-field">
          <span>Body type</span>
          <select class="input" value={bodyChoice} onchange={(e) => onBodyChoice((e.currentTarget as HTMLSelectElement).value as BodyChoice)} aria-label="Body type">
            {#each BODY_CHOICES as c (c.id)}<option value={c.id}>{c.label}</option>{/each}
          </select>
        </label>
        {#if bodyChoice === 'text'}
          <label class="inline-field">
            <span>Format</span>
            <select class="input" value={rawType} onchange={(e) => onRawType((e.currentTarget as HTMLSelectElement).value as RawType)} aria-label="Text format">
              {#each TEXT_TYPES as t (t)}<option value={t}>{t === 'Text' ? 'Plain text' : t}</option>{/each}
            </select>
          </label>
        {/if}
        <span class="grow"></span>
        {#if rawActive && rawType === 'JSON'}
          <button type="button" class="btn ghost small" onclick={minifyJson} title="Minify JSON">Minify</button>
        {/if}
        {#if rawActive && rawType !== 'Text' && rawType !== 'JavaScript'}
          <button type="button" class="btn ghost small" onclick={beautify} title="Pretty-print the body">Format {rawType}</button>
        {/if}
      </div>
      <p class="tab-help">{BODY_CHOICES.find((c) => c.id === bodyChoice)?.help}</p>
      {#if jsonSyntaxError}<p class="json-err mono">{jsonSyntaxError}</p>{/if}
      {#if draft.body_mode === 'none'}
        <!-- nothing to edit -->
      {:else if formActive}
        <div class="kv-list">
          <div class="kv-head" aria-hidden="true"><span>Key</span>{#if multipartActive}<span class="kv-type-h">Type</span>{/if}<span>Value</span><span class="kv-x-h"></span></div>
          {#each formRows as row, i (row.id)}
            <div class="kv-row">
              <input dir="ltr" class="input kv-key mono" placeholder="email" aria-label="Field name" value={row.key} oninput={(e) => updateFormRow(i, { key: (e.currentTarget as HTMLInputElement).value })} />
              {#if multipartActive}
                <select class="input row-type" value={row.type} onchange={(e) => setRowType(i, (e.currentTarget as HTMLSelectElement).value as FieldType)} aria-label="Field type">
                  <option value="text">Text</option>
                  <option value="file">File</option>
                </select>
              {/if}
              {#if multipartActive && row.type === 'file'}
                <input type="file" hidden onchange={(e) => pickFile(i, e.currentTarget as HTMLInputElement)} />
                <button type="button" class="btn small file-btn kv-val" title={row.filename ?? 'Choose a file'} onclick={(e) => (e.currentTarget.previousElementSibling as HTMLInputElement | null)?.click()}>
                  <Icon name="file" size={12} /><span class="file-name">{row.filename || 'Choose file…'}</span>
                </button>
              {:else}
                <input dir="ltr" class="input kv-val mono" placeholder="ada@example.com" aria-label="Field value" value={row.value} oninput={(e) => updateFormRow(i, { value: (e.currentTarget as HTMLInputElement).value })} />
              {/if}
              <button class="icon-btn" title="Remove field" aria-label="Remove field" onclick={() => removeFormRow(i)}><Icon name="x" size={12} /></button>
            </div>
          {/each}
          <button class="btn small ghost add-row" onclick={addFormRow}><Icon name="plus" size={12} />Add field</button>
        </div>
      {:else if compact}
        <textarea dir="ltr" class="input body-area mono" aria-label="Request body" value={draft.body} oninput={(e) => setField('body', (e.currentTarget as HTMLTextAreaElement).value)}
          placeholder={draft.body_mode === 'json' ? '{ "name": "value" }' : draft.body_mode === 'graphql' ? 'query { viewer { id } }' : 'Hello, world'} spellcheck="false"></textarea>
      {:else if draft.body_mode === 'graphql'}
        <div class="gql-bar">
          <span class="sub-label">Query</span>
          <span class="grow"></span>
          <button class="btn ghost small" onclick={() => apiClient.graphqlIntrospect()} disabled={apiClient.graphqlIntrospecting}>
            {apiClient.graphqlIntrospecting ? 'Loading schema…' : 'Load schema from server'}
          </button>
        </div>
        <div class="body-editor gql-query"><LazyCodeEditor lsp={false} path="query.graphql" content={draft.body} root={ws.current?.root_path ?? ''} language="" readOnly={false} onchange={(v) => setField('body', v)} /></div>
        <div class="gql-bar"><span class="sub-label">Variables (JSON)</span></div>
        <div class="body-editor gql-vars"><LazyCodeEditor lsp={false} wrap highlightLineLimit={LONG_LINE_PLAIN} path="variables.json" content={draft.graphql_variables ?? ''} root={ws.current?.root_path ?? ''} language="json" readOnly={false} onchange={(v) => setField('graphql_variables', v)} /></div>
        {#if apiClient.graphqlSchema}
          <div class="gql-schema">
            <div class="sub-label">Schema: {apiClient.graphqlSchema.length} types</div>
            {#each apiClient.graphqlSchema as t (t.name)}
              <details class="gql-type">
                <summary>{t.name} <span class="gql-kind">{t.kind.toLowerCase()}</span></summary>
                <div class="gql-fields mono">{t.fields.join(', ') || '—'}</div>
              </details>
            {/each}
          </div>
        {/if}
      {:else}
        <div class="body-editor">
          <LazyCodeEditor lsp={false} wrap highlightLineLimit={LONG_LINE_PLAIN} path={editorPath} content={draft.body} root={ws.current?.root_path ?? ''} language={editorLang} readOnly={false} onchange={(v) => setField('body', v)} />
        </div>
      {/if}
    {:else if tab === 'auth'}
      <div class="auth">
        <label class="inline-field">
          <span>Type</span>
          <select class="input" value={draft.auth.type} aria-label="Auth type" onchange={(e) => setAuthType((e.currentTarget as HTMLSelectElement).value as ApiAuth['type'])}>
            {#each AUTH_TYPES as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
          </select>
        </label>
        <p class="tab-help">{AUTH_TYPES.find((t) => t.id === draft.auth.type)?.help}</p>
        {#if draft.auth.type === 'bearer'}
          <div class="field-row">
            <label for="auth-token">Token</label>
            <input dir="ltr" id="auth-token" class="input mono grow" type={showBearerToken ? 'text' : 'password'} value={secretValue(draft.auth.token)} oninput={(e) => setAuth({ token: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.token, '{{api_token}}')} />
            <button type="button" class="icon-btn" aria-label={showBearerToken ? 'Hide token' : 'Show token'} title={showBearerToken ? 'Hide token' : 'Show token'} aria-pressed={showBearerToken} onclick={() => (showBearerToken = !showBearerToken)}>
              <Icon name={showBearerToken ? 'eyeOff' : 'eye'} size={14} />
            </button>
          </div>
        {:else if draft.auth.type === 'basic'}
          <div class="field-row">
            <label for="auth-user">Username</label>
            <input dir="auto" id="auth-user" class="input grow" value={draft.auth.username} oninput={(e) => setAuth({ username: (e.currentTarget as HTMLInputElement).value })} />
          </div>
          <div class="field-row">
            <label for="auth-pass">Password</label>
            <input id="auth-pass" class="input grow" type="password" value={secretValue(draft.auth.password)} oninput={(e) => setAuth({ password: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.password, '')} />
          </div>
        {:else if draft.auth.type === 'api_key'}
          <div class="field-row">
            <label for="auth-key">Key name</label>
            <input dir="ltr" id="auth-key" class="input mono grow" value={draft.auth.key} oninput={(e) => setAuth({ key: (e.currentTarget as HTMLInputElement).value })} placeholder="X-Api-Key" />
          </div>
          <div class="field-row">
            <label for="auth-value">Value</label>
            <input dir="ltr" id="auth-value" class="input mono grow" type={showApiKeyValue ? 'text' : 'password'} value={secretValue(draft.auth.value)} oninput={(e) => setAuth({ value: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.value, '{{api_key}}')} />
            <button type="button" class="icon-btn" aria-label={showApiKeyValue ? 'Hide API key value' : 'Show API key value'} title={showApiKeyValue ? 'Hide value' : 'Show value'} aria-pressed={showApiKeyValue} onclick={() => (showApiKeyValue = !showApiKeyValue)}>
              <Icon name={showApiKeyValue ? 'eyeOff' : 'eye'} size={14} />
            </button>
          </div>
          <div class="field-row">
            <label for="auth-in">Send as</label>
            <select id="auth-in" class="input" value={draft.auth.in} onchange={(e) => setAuth({ in: (e.currentTarget as HTMLSelectElement).value as 'header' | 'query' })}>
              <option value="header">A header</option>
              <option value="query">A query parameter</option>
            </select>
          </div>
        {:else if draft.auth.type === 'oauth2'}
          <div class="field-row">
            <label for="auth-grant">How to sign in</label>
            <select id="auth-grant" class="input" value={draft.auth.grant} onchange={(e) => setAuth({ grant: (e.currentTarget as HTMLSelectElement).value as 'client_credentials' | 'password' | 'refresh_token' | 'authorization_code' })}>
              <option value="authorization_code">In the browser (authorization code + PKCE)</option>
              <option value="client_credentials">Client credentials (app-to-app)</option>
              <option value="password">Username and password</option>
              <option value="refresh_token">Refresh token</option>
            </select>
          </div>
          {#if draft.auth.grant === 'authorization_code'}
            <div class="field-row"><label for="auth-aurl">Authorization URL</label><input dir="ltr" id="auth-aurl" class="input mono grow" value={draft.auth.authorization_url ?? ''} oninput={(e) => setAuth({ authorization_url: e.currentTarget.value })} placeholder="https://auth.example.com/oauth/authorize" /></div>
            <p class="tab-help">Register this callback URL with your provider: <code>{baseUrl().replace(/\/$/, '')}/api/v1/api-client/oauth2/callback</code>. “Get token” saves the request, opens your browser and stores the tokens in the Keychain.</p>
          {/if}
          <div class="field-row">
            <label for="auth-turl">Token URL</label>
            <input dir="ltr" id="auth-turl" class="input mono grow" value={draft.auth.token_url}
              aria-invalid={tokenUrlError ? 'true' : undefined} aria-describedby={tokenUrlError ? 'auth-turl-err' : undefined}
              oninput={(e) => { tokenUrlError = ''; setAuth({ token_url: (e.currentTarget as HTMLInputElement).value }); }} placeholder="https://auth.example.com/oauth/token" />
          </div>
          {#if tokenUrlError}<p class="field-error" id="auth-turl-err">{tokenUrlError}</p>{/if}
          <div class="field-row">
            <label for="auth-cid">Client ID</label>
            <input dir="ltr" id="auth-cid" class="input mono grow" value={draft.auth.client_id} oninput={(e) => setAuth({ client_id: (e.currentTarget as HTMLInputElement).value })} />
          </div>
          <div class="field-row">
            <label for="auth-csec">Client secret</label>
            <input id="auth-csec" class="input mono grow" type="password" value={secretValue(draft.auth.client_secret)} oninput={(e) => setAuth({ client_secret: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.client_secret, '')} />
          </div>
          {#if draft.auth.grant === 'password'}
            <div class="field-row">
              <label for="auth-ouser">Username</label>
              <input dir="auto" id="auth-ouser" class="input grow" value={draft.auth.username} oninput={(e) => setAuth({ username: (e.currentTarget as HTMLInputElement).value })} />
            </div>
            <div class="field-row">
              <label for="auth-opass">Password</label>
              <input id="auth-opass" class="input grow" type="password" value={secretValue(draft.auth.password)} oninput={(e) => setAuth({ password: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.password, '')} />
            </div>
          {/if}
          {#if draft.auth.grant === 'refresh_token'}
            <div class="field-row">
              <label for="auth-rt">Refresh token</label>
              <input dir="ltr" id="auth-rt" class="input mono grow" value={secretValue(draft.auth.refresh_token)} oninput={(e) => setAuth({ refresh_token: (e.currentTarget as HTMLInputElement).value })} placeholder={secretPlaceholder(draft.auth.refresh_token, '')} />
            </div>
          {/if}
          <div class="field-row">
            <label for="auth-scope">Scope</label>
            <input dir="ltr" id="auth-scope" class="input mono grow" value={draft.auth.scope} oninput={(e) => setAuth({ scope: (e.currentTarget as HTMLInputElement).value })} placeholder="read write" />
          </div>
          <div class="field-row">
            <span class="field-spacer"></span>
            <button class="btn small" onclick={fetchOAuthToken} disabled={fetchingToken}>
              <Icon name="key" size={12} />{fetchingToken ? 'Getting token…' : 'Get token'}
            </button>
            {#if fetchingToken}
              <button class="btn small" onclick={cancelOAuthToken}>
                <Icon name="stop" size={12} />Cancel
              </button>
            {/if}
            {#if isSecretRef(draft.auth.access_token) || draft.auth.access_token}
              <span class="chip ok">{isSecretRef(draft.auth.access_token) ? 'Access token stored in Keychain' : 'Access token received'}</span>
            {/if}
          </div>
        {/if}
        {#if draft.auth.type !== 'none'}
          <p class="keychain-note"><Icon name="lock" size={12} /><span>When you save, tokens and passwords move to the macOS Keychain. They’re never written to disk, shown again, or included in exports. To share one secret across requests, put it in an environment and use a <code>{'{{variable}}'}</code>.</span></p>
        {/if}
      </div>
    {:else if tab === 'scripts'}
      <div class="scripts-pane">
        <p class="tab-help">Optional JavaScript with a Postman-style <code>pm</code> object. Scripts run in a sandboxed worker for up to 5 seconds and are saved with the request.</p>
        <div class="script-block">
          <div class="script-head">
            <span class="sub-label">Before sending</span>
            <span class="script-hint mono">pm.environment.set('id', '42') · pm.request.headers.upsert(…)</span>
          </div>
          <div class="script-editor">
            <LazyCodeEditor lsp={false} path="pre.js" content={draft.pre_request_script ?? ''} root={ws.current?.root_path ?? ''} language="js" readOnly={false} onchange={(v) => setField('pre_request_script', v)} />
          </div>
        </div>
        <div class="script-block">
          <div class="script-head">
            <span class="sub-label">After the response (tests)</span>
            <span class="script-hint mono">pm.test('is 200', () =&gt; pm.expect(pm.response.code).toBe(200))</span>
          </div>
          <div class="script-editor">
            <LazyCodeEditor lsp={false} path="post.js" content={draft.post_response_script ?? ''} root={ws.current?.root_path ?? ''} language="js" readOnly={false} onchange={(v) => setField('post_response_script', v)} />
          </div>
        </div>
      </div>
    {:else if tab === 'docs'}
      <LazyMount
        lazy={LazyApiDocsTab}
        what="the request docs"
        variant="panel"
        props={{
          docs: draft.docs ?? '',
          compact,
          root: ws.current?.root_path ?? '',
          onchange: (v: string) => setField('docs', v),
        }}
      />
    {:else if tab === 'settings'}
      <div class="settings-pane">
        <label class="set-row">
          <span class="set-label">Timeout</span>
          <span class="set-control">
            <input class="input set-num mono" type="number" min="0" step="1000" placeholder="Default"
              value={settings.timeout_ms ?? ''}
              oninput={(e) => { const v = (e.currentTarget as HTMLInputElement).value; setSetting('timeout_ms', v === '' ? null : Number(v)); }} />
            <span class="set-unit">milliseconds · empty = 60 seconds</span>
          </span>
        </label>
        <label class="set-row toggle">
          <input type="checkbox" checked={settings.follow_redirects} onchange={(e) => setSetting('follow_redirects', (e.currentTarget as HTMLInputElement).checked)} />
          <span class="set-label">Follow redirects</span>
          <span class="set-unit">Up to 10; each hop is checked like the original URL.</span>
        </label>
        <label class="set-row toggle">
          <input type="checkbox" checked={settings.verify_ssl} onchange={(e) => setSetting('verify_ssl', (e.currentTarget as HTMLInputElement).checked)} />
          <span class="set-label">Verify TLS certificates</span>
          <span class="set-unit">{settings.verify_ssl ? 'Turn off only for self-signed development servers.' : 'This request trusts any TLS certificate. Turn verification back on when you finish testing.'}</span>
        </label>
        {#if draft.kind === 'http'}
          <label class="set-row">
            <span class="set-label">Send through</span>
            <span class="set-control">
              <select class="input set-select" value={draft.ssh_connection_id ?? ''}
                onchange={(e) => { const v = (e.currentTarget as HTMLSelectElement).value; apiClient.draft = { ...draft, ssh_connection_id: v === '' ? null : v }; }}>
                <option value="">Directly from this Mac</option>
                {#each apiClient.sshConnections as c (c.id)}<option value={c.id}>SSH tunnel: {c.name}</option>{/each}
              </select>
              <span class="set-unit">
                {apiClient.sshConnections.length === 0 ? 'Add an SSH connection on the Connections page to call IP-restricted APIs from a bastion.' : 'For APIs that only accept calls from a whitelisted IP.'}
              </span>
            </span>
          </label>
        {/if}
        <div class="ws-setting">
          <div class="section-title">Workspace</div>
          <label class="set-row toggle">
            <input type="checkbox" checked={apiClient.allowLocal} onchange={(e) => void setAllowLocal(e.currentTarget)} />
            <span class="set-label">Allow private addresses</span>
            <span class="set-unit">Lets API requests reach localhost and private networks (10.x, 192.168.x…). Cloud-metadata addresses (169.254.x) and Otto’s own port (7700) stay blocked. Off by default; admins only; applies to everyone in this workspace.</span>
          </label>
        </div>
      </div>
    {/if}
  </div>
</div>

{#snippet kvEditor(which: 'headers' | 'query', rows: ApiKeyVal[])}
  <div class="kv-list">
    {#if which === 'headers'}
      <datalist id="hdr-keys">{#each COMMON_HEADERS as h (h)}<option value={h}></option>{/each}</datalist>
      <datalist id="hdr-vals-active">{#each activeHeaderValues as v (v)}<option value={v}></option>{/each}</datalist>
    {/if}
    {#if rows.length > 0}
      <div class="kv-head" aria-hidden="true"><span class="kv-check-h"></span><span>{which === 'query' ? 'Parameter' : 'Header'}</span><span>Value</span><span class="kv-x-h"></span></div>
    {/if}
    {#each rows as row, i (i)}
      <div class="kv-row" class:off={row.enabled === false}>
        <input class="kv-check" type="checkbox" checked={row.enabled !== false} aria-label="Send {row.key || 'this row'}" title={row.enabled === false ? 'Skipped: tick to send' : 'Sent: untick to skip'}
          onchange={(e) => updateRow(which, i, { enabled: (e.currentTarget as HTMLInputElement).checked })} />
        <input dir="ltr" class="input kv-key mono" placeholder={which === 'query' ? 'page' : 'Accept'} aria-label="{which === 'query' ? 'Parameter' : 'Header'} name" value={row.key}
          list={which === 'headers' ? 'hdr-keys' : undefined} autocomplete="off"
          oninput={(e) => { const v = (e.currentTarget as HTMLInputElement).value; if (which === 'headers') focusedHeaderKey = v; updateRow(which, i, { key: v }); }} />
        <input dir="ltr" class="input kv-val mono" placeholder={which === 'query' ? '2' : 'application/json'} aria-label="Value" value={row.value}
          list={which === 'headers' ? 'hdr-vals-active' : undefined} autocomplete="off"
          onfocus={() => { if (which === 'headers') focusedHeaderKey = row.key; }}
          oninput={(e) => updateRow(which, i, { value: (e.currentTarget as HTMLInputElement).value })} />
        <button class="icon-btn" data-remove-row title="Remove {which === 'query' ? 'parameter' : 'header'} {row.key || i + 1}" aria-label="Remove {which === 'query' ? 'parameter' : 'header'} {row.key || i + 1}" onclick={(e) => removeRow(which, i, e)}><Icon name="x" size={12} /></button>
      </div>
    {/each}
    <button class="btn small ghost add-row" onclick={() => addRow(which)}><Icon name="plus" size={12} />Add {which === 'query' ? 'param' : 'header'}</button>
  </div>
{/snippet}

{#if saveOpen}
  <SaveRequestDialog
    initialName={draft.name?.trim() || apiClient.tabLabel({ ...draft, name: '' })}
    initialCollection={saved?.collection_id ?? draft.collectionHint ?? null}
    onclose={() => (saveOpen = false)}
    onsave={async (name, collectionId) => !!(await apiClient.saveDraft(name, collectionId))}
  />
{/if}

{#if importOpen}
  <ImportDialog initial="curl" onclose={() => (importOpen = false)} />
{/if}

{#if codeOpen}
  <Modal title="Generate code" width={640} onclose={() => (codeOpen = false)}>
    <div class="code-head">
      <p class="tab-help">This request as code you can paste into a script. Stored secrets appear as <code>***</code>.</p>
      <select class="input" value={codeLang} onchange={(e) => (codeLang = (e.currentTarget as HTMLSelectElement).value as CodeLang)} aria-label="Language">
        {#each CODE_LANGS as l (l.id)}<option value={l.id}>{l.label}</option>{/each}
      </select>
    </div>
    <pre class="code-snippet mono" dir="ltr">{codeSnippet}</pre>
    {#snippet footer()}
      <button class="btn" onclick={() => (codeOpen = false)}>Close</button>
      <button class="btn primary" onclick={() => void copyNotify(codeSnippet, 'code')}><Icon name="copy" size={13} />Copy code</button>
    {/snippet}
  </Modal>
{/if}

{#if cookiesOpen}
  <Modal title="Cookie jar" width={620} onclose={() => (cookiesOpen = false)}>
    <p class="tab-help">Cookies that responses in this workspace set. Otto sends them back on later requests to the same site, like a browser. They’re kept in memory until the daemon restarts.</p>
    <LoadState
      what="cookies"
      variant="compact"
      loading={apiClient.cookiesLoading}
      error={apiClient.cookiesError}
      empty={apiClient.cookies.length === 0}
      onretry={() => void apiClient.loadCookies()}
    >
      {#snippet emptyView()}<p class="dim-text">No cookies yet.</p>{/snippet}
      <table class="cookie-table">
        <thead><tr><th>Site</th><th>Name</th><th>Value</th></tr></thead>
        <tbody>
          {#each apiClient.cookies as c (`${c.domain}|${c.path}|${c.name}`)}
            <tr><td class="mono">{c.domain}</td><td class="mono">{c.name}</td><td class="mono cookie-val" title={c.value}>{c.value}</td></tr>
          {/each}
        </tbody>
      </table>
    </LoadState>
    {#snippet footer()}
      <button class="btn danger" onclick={clearCookies} disabled={apiClient.cookies.length === 0}>Clear cookies…</button>
      <span class="grow"></span>
      <button class="btn" onclick={() => void apiClient.loadCookies()}>Refresh</button>
      <button class="btn primary" onclick={() => (cookiesOpen = false)}>Done</button>
    {/snippet}
  </Modal>
{/if}

{#if varsOpen}
  <Modal title="Session variables" width={560} onclose={() => (varsOpen = false)}>
    <p class="tab-help">Temporary values for this session only. They override the environment’s values of the same name and are cleared when Otto restarts. Scripts set them with <code>pm.environment.set()</code>.</p>
    <div class="kv-list">
      {#each varEntries as [k, v] (k)}
        <div class="kv-row">
          <input dir="ltr" class="input kv-key mono" aria-label="Variable name" value={k} onchange={(e) => apiClient.renameRuntimeVar(k, (e.currentTarget as HTMLInputElement).value)} />
          <input dir="ltr" class="input kv-val mono" aria-label="Value of {k}" value={v} oninput={(e) => apiClient.setRuntimeVar(k, (e.currentTarget as HTMLInputElement).value)} />
          <button class="icon-btn" title="Remove variable" aria-label="Remove variable" onclick={() => apiClient.removeRuntimeVar(k)}><Icon name="x" size={12} /></button>
        </div>
      {/each}
      <div class="kv-row">
        <input dir="ltr" class="input kv-key mono" placeholder="base_url" aria-label="New variable name" bind:value={newVarKey} onkeydown={(e) => { if (e.key === 'Enter') addVar(); }} />
        <input dir="ltr" class="input kv-val mono" placeholder="https://api.example.com" aria-label="New variable value" bind:value={newVarVal} onkeydown={(e) => { if (e.key === 'Enter') addVar(); }} />
        <button class="icon-btn" title="Add variable" aria-label="Add variable" onclick={addVar}><Icon name="plus" size={12} /></button>
      </div>
    </div>
    {#snippet footer()}
      <button class="btn primary" onclick={() => (varsOpen = false)}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .builder { display: flex; flex-direction: column; min-height: 0; gap: 10px; container-type: inline-size; }
  .name-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .name-input { flex: 0 1 auto; min-width: 80px; max-width: 60%; height: 26px; padding: 0 6px; margin-inline-start: -6px; border: 1px solid transparent; border-radius: var(--radius-s); background: transparent; color: var(--text); font-size: var(--fs-l); font-weight: 600; }
  .compact .name-input { font-size: var(--fs-m); width: auto; flex: 1; }
  .name-input:hover { border-color: var(--border); }
  .name-input:focus { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); background: var(--surface-2); }
  .name-input::placeholder { color: var(--text-dim); }
  .where { display: inline-flex; align-items: center; gap: 4px; min-width: 0; font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .where-btn { border: 1px solid transparent; border-radius: var(--radius-s); background: transparent; padding: 2px 6px; cursor: pointer; font-family: inherit; }
  .where-btn:hover { color: var(--text); background: var(--hover); border-color: var(--border); }
  .where-btn:focus-visible { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 2px var(--accent-soft-strong); }
  .trunc { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .edited { flex: none; color: var(--warning); }
  .urlbar { display: flex; gap: 6px; align-items: stretch; }
  .kind, .method { height: 32px; border-radius: var(--radius-s); border: 1px solid var(--border); background: var(--surface-2); color: var(--text); font-size: var(--fs-s); font-weight: 600; padding: 0 6px; cursor: pointer; flex-shrink: 0; }
  .kind { font-weight: 500; }
  .method { font-family: var(--font-mono); }
  .url-wrap { position: relative; flex: 1; min-width: 0; }
  .url-layer { height: 32px; line-height: 30px; padding: 0 10px; font-family: var(--font-mono); font-size: var(--fs-s); letter-spacing: 0; white-space: pre; overflow: hidden; border: 1px solid transparent; border-radius: var(--radius-s); box-sizing: border-box; }
  .url-input { width: 100%; border-color: var(--border); background: transparent; color: var(--text); position: relative; z-index: 1; }
  .url-input:focus { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .url-input::placeholder { color: var(--text-dim); }
  .url-highlight { position: absolute; inset: 0; z-index: 0; color: transparent; background: var(--surface-2); pointer-events: none; }
  .url-highlight .var { background: var(--accent-soft); border-radius: var(--radius-s); }
  .url-highlight .var.missing { background: var(--warning-soft); }
  .send { height: 32px; padding: 0 16px; flex-shrink: 0; }
  .stop { height: 32px; flex-shrink: 0; }
  .tip, .tab-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .tab-help.inline { display: inline; }
  .full-url { display: flex; flex-direction: column; gap: 2px; min-width: 0; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .full-url-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .full-url-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .full-url-text { display: block; max-height: 120px; overflow-y: auto; font-size: var(--fs-s); line-height: 1.45; color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
  .full-url-var { color: var(--accent-text); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); }
  .dim-text { font-size: var(--fs-s); color: var(--text-dim); }
  .grpc-panel { display: flex; flex-direction: column; gap: 8px; padding: 10px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .grpc-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .grpc-method { flex: 1; min-width: 160px; }
  .file-btn { cursor: pointer; min-width: 0; }
  .file-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tabbody { min-height: 0; display: flex; flex-direction: column; gap: 8px; }
  .kv-list { display: flex; flex-direction: column; gap: 4px; }
  .kv-head, .kv-row { display: flex; align-items: center; gap: 6px; }
  .kv-head { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .kv-head > span:nth-child(2) { flex: 0 1 38%; }
  .kv-check-h { width: 13px; }
  .kv-type-h { width: 72px; }
  .kv-x-h { width: 24px; flex-shrink: 0; }
  .kv-row.off .kv-key, .kv-row.off .kv-val { color: var(--text-dim); text-decoration: line-through; }
  .kv-check { flex-shrink: 0; accent-color: var(--accent); margin: 0; }
  .kv-key { flex: 0 1 38%; min-width: 0; font-size: var(--fs-s); }
  .kv-val { flex: 1; min-width: 0; font-size: var(--fs-s); }
  .row-type { width: 72px; flex-shrink: 0; }
  .add-row { align-self: flex-start; }
  .quick { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
  .bodybar { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
  .inline-field { display: inline-flex; align-items: center; gap: 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .body-area { width: 100%; min-height: 120px; font-size: var(--fs-s); }
  .body-editor { height: 240px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .compact .body-editor { height: 160px; }
  .auth { display: flex; flex-direction: column; gap: 8px; }
  .field-error { display: block; margin: 2px 0 0; font-size: var(--fs-s); color: var(--danger); }
  .json-err { margin: 0; padding: 4px 8px; border-radius: var(--radius-s); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-xs); }
  .env-mismatch { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 6px 10px; border-radius: var(--radius-s); border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent); background: var(--warning-soft); color: var(--text); font-size: var(--fs-xs); }
  .env-mismatch :global(svg) { color: var(--warning); flex-shrink: 0; }
  .env-mismatch > span { flex: 1; min-width: 0; }
  .field-row { display: flex; align-items: center; gap: 8px; }
  .field-row > label, .field-spacer { width: 120px; flex-shrink: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .keychain-note { display: flex; align-items: flex-start; gap: 6px; margin: 4px 0 0; font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.5; }
  .keychain-note :global(svg) { margin-top: 2px; flex-shrink: 0; }
  .sub-label { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .gql-bar { display: flex; align-items: center; gap: 8px; }
  .gql-query { height: 150px; }
  .gql-vars { height: 90px; }
  .gql-schema { max-height: 200px; overflow: auto; display: flex; flex-direction: column; gap: 2px; }
  .gql-type > summary { cursor: pointer; font-size: var(--fs-s); padding: 2px 4px; }
  .gql-kind { font-size: var(--fs-xs); color: var(--text-dim); }
  .gql-fields { color: var(--text-dim); padding: 2px 14px 6px; word-break: break-word; }
  .scripts-pane { display: flex; flex-direction: column; gap: 10px; }
  .script-head { display: flex; align-items: baseline; gap: 10px; margin-bottom: 4px; min-width: 0; }
  .script-hint { font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .script-editor { height: 140px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .settings-pane { display: flex; flex-direction: column; gap: 12px; padding: 2px; }
  .set-row { display: flex; align-items: center; gap: 10px; font-size: var(--fs-m); color: var(--text); flex-wrap: wrap; }
  .set-row.toggle { cursor: pointer; }
  .set-row.toggle input { accent-color: var(--accent); flex-shrink: 0; margin: 0; }
  .set-label { min-width: 150px; }
  .set-control { display: inline-flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .set-num { width: 110px; }
  .set-select { min-width: 200px; max-width: 300px; }
  .set-unit { font-size: var(--fs-xs); color: var(--text-dim); }
  .ws-setting .section-title { margin: 6px 0 8px; }
  .code-head { display: flex; align-items: flex-start; gap: 12px; margin-bottom: 8px; }
  .code-head .tab-help { flex: 1; }
  .code-snippet { margin: 0; max-height: 360px; overflow: auto; white-space: pre; line-height: 1.5; padding: 10px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); user-select: text; }
  .cookie-table { width: 100%; border-collapse: collapse; font-size: var(--fs-s); margin-top: 8px; }
  .cookie-table th { text-align: start; color: var(--text-dim); font-weight: 600; font-size: var(--fs-xs); padding: 4px 6px; border-bottom: 1px solid var(--border); }
  .cookie-table td { padding: 4px 6px; border-bottom: 1px solid var(--border); max-width: 200px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @container (max-width: 560px) {
    .urlbar { flex-wrap: wrap; }
    .url-wrap { flex: 1 1 100%; order: 3; }
    .send { margin-inline-start: auto; }
    .kv-key, .kv-val { flex: 1 1 0; min-width: 0; }
    .kv-head > span:not(.kv-check-h):not(.kv-type-h):not(.kv-x-h) { flex: 1 1 0; min-width: 0; }
    .field-row { flex-wrap: wrap; }
    .field-row > label, .field-spacer { width: 100%; }
    .name-row { flex-wrap: wrap; row-gap: 2px; }
    .name-input { flex: 1 1 60%; max-width: none; }
    .where { order: 3; flex: 1 1 100%; }
  }
  @container (max-width: 360px) { .send { padding: 0 12px; } }
</style>
