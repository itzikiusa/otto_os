// The API client's send path: runtime (session) variables, `execute` (pre
// script → HTTP → post script), `executeGrpc`, GraphQL introspection and the
// history-replay guard. Split out of apiClient.svelte.ts (arch-6-03); the
// store forwards every public name. A send owns its tab's response slot (the
// `tabs` part): the result lands in the initiating tab whether or not it is
// still in front, and a newer send or a closed tab makes it stale.

import { api, isAbortError, newHostConfirmHost } from '../../api/client';
import { appLive } from '../../live';
import { toasts } from '../../toast.svelte';
import { loadErrorText, providerErrorText } from '../../loadError';
import { mergeVariableWrites, type VariableWrites, type PreRequestReq } from '../../api/scripts';
import { runScript } from '../../api/scriptRunner';
import { parseGraphqlVariables } from '../../api/graphqlVars';
import type { ApiResponse, ExecuteApiReq, GrpcInvokeReq, Id } from '../../api/types';
import type { ApiClientStore } from '../apiClient.svelte';
import { confirmNewHost, draftSecrets, liveKv, snapshotFiles, cookieStamp, issuedStamps, type ApiCookie, type ApiDraft } from './model';
import { safeJsonParseArray, safeJsonParseResult } from '../../safeJson.ts';

/** The store members this part reads and calls (its whole contract with the façade). */
export type ExecuteHost = Pick<
  ApiClientStore,
  | 'activeEnv'
  | 'base'
  | 'draft'
  | 'ensureRequest'
  | 'environments'
  | 'loadHistory'
  | 'openRequest'
  | 'tabSet'
  | 'workspaceOwner'
  | 'wsId'
> & {
  /** True when the daemon WS has already delivered live history updates. */
  isHistoryWsLive?: () => boolean;
};

export class ApiExecute {
  private replayIssueCache = new WeakMap<ApiDraft, string | null>();
  constructor(private readonly host: ExecuteHost) {}

  // A clean tab can be reused immediately. Keep only a bounded set of
  // digests from live sends, independent of response tabs or saved history.
  private issued = $state.raw(new Map<string, string>());
  clearCookieOrigins(wid: string): void {
    this.issued = new Map([...this.issued].filter(([key]) => !key.startsWith(wid + '|')));
  }
  async cookieSources(
    cookies: ApiCookie[], requests: {id: string; collection_id: string | null; name: string}[], requestId: string | null,
  ): Promise<Map<ApiCookie, string>> {
    const sources = new Map<ApiCookie, string>();
    const collection = requestId && requests.find(r => r.id === requestId)?.collection_id;
    const wid = this.host.wsId();
    if (!collection || !wid) return sources;
    const siblings = new Map(requests.filter(r => r.collection_id === collection && r.id !== requestId).map(r => [r.id, r.name]));
    const issued = this.issued;
    const stamps = await Promise.all(cookies.map(cookieStamp));
    stamps.forEach((stamp, i) => {
      const id = issued.get(wid + '|' + stamp);
      const name = id && siblings.get(id);
      if (name) sources.set(cookies[i], name);
    });
    return sources;
  }

  // Provenance is local to this session. Never retain code or variable values.
  private origins = $state.raw<Record<string, Record<string, string>>>({});
  variableOrigin(key: string): string | null {
    const scope = this.origins[this.host.wsId() ?? ''];
    return scope && Object.hasOwn(scope, key) ? scope[key] : null;
  }
  private publish(wid: string, writes: VariableWrites, source: string): void {
    if (!Object.keys(writes).length) return;
    const origins = Object.assign(Object.create(null), this.origins[wid]);
    for (const [name, value] of Object.entries(writes)) {
      if (value === null) delete origins[name];
      else origins[name] = source;
    }
    this.origins = { ...this.origins, [wid]: origins };
    this.runtimeScopes = {...this.runtimeScopes, [wid]: mergeVariableWrites(this.runtimeScopes[wid] ?? {}, writes)};
  }

  /** Runtime/session variables (set by scripts or by hand) sent as overrides. */
  private runtimeScopes: Record<string, Record<string, string>> = $state.raw({});
  get runtimeVars(): Record<string, string> { return this.runtimeScopes[this.host.wsId() ?? ''] ?? {}; }
  set runtimeVars(vars: Record<string, string>) {
    const id = this.host.wsId();
    if (!id) return;
    this.origins = { ...this.origins, [id]: {} };
    this.runtimeScopes = {...this.runtimeScopes, [id]: vars};
  }
  setRuntimeVar(key: string, value: string): void {
    const id = this.host.wsId();
    if (id) this.publish(id, { [key]: value }, 'Manual edit');
  }
  renameRuntimeVar(oldKey: string, newKey: string): string {
    const key = newKey.trim();
    if (oldKey === key || !Object.hasOwn(this.runtimeVars, oldKey)) return oldKey;
    if (!key || Object.hasOwn(this.runtimeVars, key)) {
      toasts.error(key ? 'Variable name already in use' : 'Enter a variable name');
      return oldKey;
    }
    const id = this.host.wsId();
    if (id) this.publish(id, { [oldKey]: null, [key]: this.runtimeVars[oldKey] }, 'Manual rename');
    return key;
  }
  removeRuntimeVar(key: string): void {
    const id = this.host.wsId();
    if (id) this.publish(id, { [key]: null }, 'Manual edit');
  }
  /** Explain why a history snapshot cannot be sent as a complete request.
   *  Memoized per draft reference so repeated template reads stay O(1). */
  replayIssue(draft: ApiDraft = this.host.draft): string | null {
    if (draft && typeof draft === 'object' && this.replayIssueCache.has(draft)) {
      return this.replayIssueCache.get(draft)!;
    }
    let issue: string | null = null;
    const replay = draft.historyReplay;
    if (replay && (replay.body === undefined || replay.body === draft.body)) {
      issue = replay.reason;
    } else if (draft.body_mode === 'multipart') {
      const rows = safeJsonParseArray<{ type?: string; missing_content?: boolean; size?: unknown; value?: unknown }>(draft.body, []);
      if (rows.some((r) => r.type === 'file' && (r.missing_content || (r.size !== undefined && !r.value)))) {
        issue = 'History entries and cURL imports omit file contents. Select each missing file before sending or saving.';
      }
    }
    if (draft && typeof draft === 'object') this.replayIssueCache.set(draft, issue);
    return issue;
  }

  /** Load today's saved request explicitly, never label it as the historical send. */
  async openHistorySavedRequest(): Promise<void> {
    const draft = this.host.draft;
    const id = draft.historyReplay?.requestId;
    if (!id) return;
    if (draft.requestId === id) {
      const tabId = draft.tabId;
      const wid = this.host.wsId();
      const full = await this.host.ensureRequest(id);
      if (!full || this.host.wsId() !== wid) return;
      const idx = this.host.tabSet.tabs.findIndex((t) => t.tabId === tabId);
      if (idx >= 0 && this.host.tabSet.tabs[idx].requestId === id
          && this.host.tabSet.tabs[idx].body === draft.body
          && this.host.tabSet.tabs[idx].historyReplay?.requestId === id) {
        this.host.tabSet.tabs[idx] = { ...this.host.tabSet.tabs[idx], body: full.body, historyReplay: undefined };
        this.host.tabSet.persist();
      }
      return;
    }
    await this.host.openRequest(id);
  }

  /** gRPC shares HTTP's per-tab cancellation and replacement ownership. */
  async executeGrpc(draft: ApiDraft = this.host.draft): Promise<ApiResponse | null> {
    const base = this.host.base(), wid = this.host.wsId();
    if (!base || !wid) return null;
    if (!draft.grpc_method) { toasts.error('Pick a method first'); return null; }
    const issue = this.replayIssue(draft);
    if (issue) { this.host.tabSet.patchSlot(draft.tabId, {error: issue}); return null; }
    draft = $state.snapshot(draft);
    const tabId = draft.tabId;
    this.host.tabSet.cancelExecute(tabId);
    const controller = new AbortController(), signal = controller.signal;
    this.host.tabSet.patchSlot(tabId, {ctrl:controller, sending:true, error:null, tests:[], logs:[]});
    const current = () => this.host.tabSet.slot(tabId)?.ctrl === controller && !signal.aborted
      && this.host.wsId() === wid && this.host.tabSet.tabs.some(t => t.tabId === tabId);
    const env = this.host.activeEnv;
    const body: GrpcInvokeReq = {url:draft.url,proto:draft.proto ?? '',method:draft.grpc_method!,body:draft.body,
      headers:liveKv(draft.headers),environment_id:env?.id ?? null,vars:{...this.runtimeVars}};
    try {
      let resp: ApiResponse;
      try { resp = await api.long.post<ApiResponse>(`${base}/grpc/invoke`, body, signal); }
      catch (e) {
        const host = newHostConfirmHost(e);
        if (host === null || !current()) throw e;
        const ok = await confirmNewHost(host, {method:'gRPC',url:body.url,secrets:draftSecrets(draft,env)});
        if (!ok || !current()) return null;
        resp = await api.long.post<ApiResponse>(`${base}/grpc/invoke`, {...body,confirm_new_host:true}, signal);
      }
      if (!current()) return null;
      this.host.tabSet.patchSlot(tabId, {resp,error:null,history:null});
      return resp;
    } catch (e) {
      if (current() && !isAbortError(e)) this.host.tabSet.patchSlot(tabId, {resp:null,error:providerErrorText(e),history:null});
      return null;
    } finally {
      if (this.host.tabSet.slot(tabId)?.ctrl === controller) this.host.tabSet.patchSlot(tabId, {sending:false,ctrl:null});
    }
  }

  /** Send the given draft through the daemon. Sets lastResponse + refreshes history. */
  async execute(draft: ApiDraft = this.host.draft): Promise<ApiResponse | null> {
    const base = this.host.base();
    if (!base) { toasts.error('No workspace selected'); return null; }
    if (!draft.url.trim()) { toasts.error('URL is empty'); return null; }
    const issue = this.replayIssue(draft);
    if (issue) { this.host.tabSet.patchSlot(draft.tabId, {error: issue}); return null; }

    // Own the complete pre → HTTP → post sequence before any user code runs.
    // Snapshot reactive fields so editing another draft cannot alter this send.
    draft = $state.snapshot(draft);
    const wid = this.host.wsId()!, tabId = draft.tabId ?? this.host.draft.tabId;
    const startedAt = Date.now();
    const environmentId = this.host.activeEnv?.id ?? null;
    // Only this tab's previous send is replaced; other tabs keep theirs.
    this.host.tabSet.cancelExecute(tabId);
    const controller = new AbortController();
    this.host.tabSet.patchSlot(tabId, { ctrl: controller, sending: true, tests: [], logs: [], error: null });
    const { signal } = controller;
    // The result belongs to the initiating tab's slot whether or not that tab
    // is still in front — a background tab's response is kept, not dropped.
    const ownsExecution = () => this.host.tabSet.slot(tabId)?.ctrl === controller && !signal.aborted
      && this.host.wsId() === wid && this.host.tabSet.tabs.some(tab => tab.tabId === tabId);
    const ownsView = ownsExecution;
    const checkCurrent = () => { if (!ownsExecution()) throw new DOMException('Request canceled', 'AbortError'); };
    let runtimeVars = {...this.runtimeVars};
    // Plain environment values are readable by scripts; only explicit writes
    // become session overrides. Keychain values remain on the daemon.
    const plainEnv = {...this.host.activeEnv?.variables};
    const source = [draft.name || 'Untitled request', this.host.activeEnv?.name || 'No environment'].join(' · ');
    let scriptVars = {...plainEnv, ...runtimeVars};
    const logs: string[] = [];
    let reqCtx: PreRequestReq = {
      method: draft.method, url: draft.url,
      headers: draft.headers.map(h => ({...h})), body: draft.body,
    };
    try {
      // Bad variables JSON fails the send here, inline, before any script runs.
      const gqlVariables = draft.body_mode === 'graphql' ? parseGraphqlVariables(draft.graphql_variables) : null;
      if (draft.pre_request_script?.trim()) {
        const pre = await runScript({ kind:'pre', code:draft.pre_request_script, request:reqCtx, vars:scriptVars }, signal, undefined, { reuse: true });
        checkCurrent();
        logs.push(...pre.run.logs.map(l => `[pre] ${l}`));
        if (pre.run.error) throw new Error(`Pre-request script failed: ${pre.run.error}`);
        if (!pre.request) throw new Error('Pre-request script returned no request.');
        reqCtx = pre.request; scriptVars = pre.vars;
        runtimeVars = mergeVariableWrites(runtimeVars, pre.run.writes ?? {});
        this.publish(wid, pre.run.writes ?? {}, 'Before sending · ' + source);
      }
      checkCurrent();
      let effectiveBody = reqCtx.body;
      if (draft.body_mode === 'graphql') {
        effectiveBody = JSON.stringify({query:reqCtx.body, variables: gqlVariables ?? {}});
      }
      const settings = draft.settings;
      const body: ExecuteApiReq = {
        method:reqCtx.method, url:reqCtx.url, headers:liveKv(reqCtx.headers), query:liveKv(draft.query, true),
        body_mode:draft.body_mode, body:effectiveBody, auth:draft.auth,
        environment_id:environmentId,
        timeout_ms:settings?.timeout_ms ?? null, follow_redirects:settings?.follow_redirects ?? true,
        verify_ssl:settings?.verify_ssl ?? true,
        vars:Object.keys(runtimeVars).length ? runtimeVars : undefined,
        ssh_connection_id:draft.ssh_connection_id ?? null,
      };
      let resp: ApiResponse;
      try {
        resp = await api.long.post<ApiResponse>(`${base}/execute`, body, signal);
      } catch (e) {
        // A stored secret would leave the host it is bound to (e.g. the URL of
        // a saved request was edited before saving): the daemon refuses until
        // a person confirms — ask, then re-send once with the confirmation.
        const host = newHostConfirmHost(e);
        if (host === null) throw e;
        checkCurrent();
        // Show the URL as it will be sent: plain variables filled in (secret
        // values are never resolved client-side).
        const env = this.host.environments.find((e) => e.id === environmentId) ?? null;
        const shownUrl = reqCtx.url.replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (m, n: string) => runtimeVars[n] ?? env?.variables[n] ?? m);
        const ok = await confirmNewHost(host, { method: reqCtx.method, url: shownUrl, secrets: draftSecrets(draft, env) });
        checkCurrent();
        if (!ok) throw new DOMException('Request canceled', 'AbortError');
        resp = await api.long.post<ApiResponse>(`${base}/execute`, { ...body, confirm_new_host: true }, signal);
      }
      checkCurrent();
      if (resp.headers?.some(h => h.key.toLowerCase() === 'set-cookie')) {
        const stamps = await issuedStamps(resp).catch(() => []);
        checkCurrent();
        const issued = new Map(this.issued);
        for (const stamp of stamps) {
          const key = wid + '|' + stamp;
          issued.delete(key);
          if (draft.requestId) issued.set(key, draft.requestId);
        }
        while (issued.size > 512) issued.delete(issued.keys().next().value!);
        this.issued = issued;
      }
      // Fingerprint the body the pre-request script actually submitted.
      // A missing digest must never suppress a received response.
      const files = draft.body_mode === 'multipart'
        ? await snapshotFiles(safeJsonParseArray(effectiveBody, [])).catch(() => undefined)
        : undefined;
      checkCurrent();
      this.host.tabSet.patchSlot(tabId, { resp, error: null, history: null, files });
      // The opt-in workflow recorder listens only while active. Never expose
      // draft contents, environment, credentials or response data here.
      if (draft.requestId && draft.kind === 'http' && draft.method === 'GET' && body.method === 'GET'
          && typeof window !== 'undefined' && typeof CustomEvent !== 'undefined') {
        window.dispatchEvent(new CustomEvent('otto:saved-api-read', {
          detail: { workspace: wid, request: draft.requestId, at: startedAt },
        }));
      }
      // Skip redundant history fetch ONLY while the live WS is actively connected
      // and delivering `api_history_appended` updates (reconciled on reconnect).
      if (!(appLive.connected() && this.host.isHistoryWsLive?.())) void this.host.loadHistory();
      if (draft.post_response_script?.trim()) {
        const headers: Record<string, string> = {};
        for (const h of resp.headers) headers[h.key.toLowerCase()] = h.value;
        try {
          const post = await runScript({kind:'post', code:draft.post_response_script,
            response:{code:resp.status,status:resp.status_text,responseTime:resp.duration_ms,headers,bodyText:resp.body}, vars:scriptVars}, signal, undefined, { reuse: true });
          checkCurrent();
          logs.push(...post.run.logs.map(l => `[test] ${l}`));
          const tests = post.run.error
            ? [...post.run.tests, { name: 'Post-response script', passed: false, error: post.run.error }]
            : post.run.tests;
          if (ownsView()) this.host.tabSet.patchSlot(tabId, { tests });
          if (post.run.error) logs.push(`[test] error: ${post.run.error}`);
          else this.publish(wid, post.run.writes ?? {}, 'After response · ' + source);
        } catch (postErr) {
          if (isAbortError(postErr) || !ownsExecution()) throw postErr;
          // Preserve the already-received HTTP response when post-response script throws (UX #75).
          const msg = providerErrorText(postErr);
          logs.push(`[test] error: ${msg}`);
          if (ownsView()) {
            this.host.tabSet.patchSlot(tabId, {
              tests: [{ name: 'Post-response script', passed: false, error: msg }],
            });
          }
        }
      }
      if (ownsView()) this.host.tabSet.patchSlot(tabId, { logs });
      return resp;
    } catch (e) {
      if (ownsView()) this.host.tabSet.patchSlot(tabId, { logs: [...logs, `[error] ${providerErrorText(e)}`] });
      if (!signal.aborted && ownsExecution() && !isAbortError(e)) {
        // The tab's response pane shows the failure in place (with the
        // reason); a send failing on a background tab also toasts, since
        // nobody is looking at that pane.
        this.host.tabSet.patchSlot(tabId, { error: providerErrorText(e), resp: null, history: null });
        if (this.host.draft.tabId !== tabId) toasts.error('Couldn’t send the request', providerErrorText(e));
      }
      return null;
    } finally {
      if (this.host.tabSet.slot(tabId)?.ctrl === controller) this.host.tabSet.patchSlot(tabId, { sending: false, ctrl: null });
    }
  }

  /** Introspected GraphQL schema (types + fields), or null. */
  private graphqlLoaded: {
    matches: () => boolean;
    types: { name: string; kind: string; fields: string[] }[];
  } | null = $state.raw(null);
  get graphqlSchema(): { name: string; kind: string; fields: string[] }[] | null {
    const loaded = this.graphqlLoaded;
    return loaded?.matches() ? loaded.types : null;
  }
  /** Keep the schema across query body edits, never across routing or
   *  credential changes, including a different value for {{host}}. */
  private schemaOwner(): () => boolean {
    const { tabId, url, auth, headers, query, ssh_connection_id } = this.host.draft;
    const wid = this.host.wsId(), env = this.host.activeEnv, vars = this.runtimeScopes[wid ?? ''];
    return () => {
      const draft = this.host.draft;
      return this.host.wsId() === wid && this.host.activeEnv === env && this.runtimeScopes[wid ?? ''] === vars
        && draft.tabId === tabId && draft.url === url && draft.auth === auth && draft.headers === headers
        && draft.query === query && draft.ssh_connection_id === ssh_connection_id;
    };
  }
  graphqlIntrospecting = $state(false);
  private graphqlGeneration = 0;

  /** Run a GraphQL introspection query against the draft URL. */
  async graphqlIntrospect(): Promise<void> {
    const base = this.host.base();
    if (!base || !this.host.draft.url.trim()) {
      toasts.error('No URL', 'Enter the GraphQL endpoint URL first.');
      return;
    }
    const ownsWorkspace = this.host.workspaceOwner();
    const draft = this.host.draft;
    const environmentId = this.host.activeEnv?.id ?? null;
    const matches = this.schemaOwner();
    const generation = ++this.graphqlGeneration;
    const current = () => ownsWorkspace() && this.host.draft === draft
      && matches() && this.graphqlGeneration === generation;
    const q = `query{__schema{queryType{name}mutationType{name}types{name kind fields{name}}}}`;
    this.graphqlIntrospecting = true;
    try {
      // Forward the draft's live headers, query params, runtime vars, settings,
      // and SSH tunnel so authenticated / private GraphQL endpoints introspect (UX #73).
      const headers = liveKv(draft.headers);
      if (!headers.some((h) => h.key.toLowerCase() === 'content-type')) {
        headers.push({ key: 'Content-Type', value: 'application/json', enabled: true });
      }
      const settings = draft.settings;
      const runtimeVars = this.runtimeVars;
      const resp = await api.long.post<ApiResponse>(`${base}/execute`, {
        method: 'POST', url: draft.url,
        headers,
        query: liveKv(draft.query, true),
        body_mode: 'json', body: JSON.stringify({ query: q }),
        auth: draft.auth, environment_id: environmentId,
        timeout_ms: settings?.timeout_ms ?? null,
        follow_redirects: settings?.follow_redirects ?? true,
        verify_ssl: settings?.verify_ssl ?? true,
        vars: Object.keys(runtimeVars).length ? runtimeVars : undefined,
        ssh_connection_id: draft.ssh_connection_id ?? null,
      });
      if (!current()) return;
      const parsedResp = safeJsonParseResult<{
        data?: { __schema?: { types?: { name: string; kind: string; fields?: { name: string }[] }[] } | null } | null;
        errors?: { message?: string }[];
      }>(resp.body);
      if (!parsedResp.ok) {
        toasts.error(
          'Couldn’t introspect the schema',
          resp.status >= 400
            ? `HTTP ${resp.status}${resp.status_text ? ` ${resp.status_text}` : ''}`
            : 'The server didn’t return valid JSON.',
        );
        return;
      }
      const data = parsedResp.value;
      const gqlErrors = Array.isArray(data?.errors) ? data.errors : [];
      if (gqlErrors.length > 0) {
        const msg = gqlErrors.map((err) => err?.message).filter(Boolean).join('; ') || 'GraphQL returned an error.';
        toasts.error('Couldn’t introspect the schema', msg);
        return;
      }
      const schemaTypes = data?.data?.__schema?.types;
      if (resp.status >= 400 || !Array.isArray(schemaTypes)) {
        const detail = resp.status >= 400
          ? `HTTP ${resp.status}${resp.status_text ? ` ${resp.status_text}` : ''}`
          : 'The response didn’t include a GraphQL __schema.';
        toasts.error('Couldn’t introspect the schema', detail);
        return;
      }
      const types = schemaTypes
        .filter((t) => !t.name.startsWith('__') && (t.kind === 'OBJECT' || t.kind === 'INPUT_OBJECT' || t.kind === 'ENUM' || t.kind === 'INTERFACE'))
        .map((t) => ({ name: t.name, kind: t.kind, fields: (t.fields ?? []).map((f) => f.name) }));
      this.graphqlLoaded = { matches, types };
      toasts.success('Schema introspected', `${types.length} types`);
    } catch (e) {
      if (current()) toasts.error('Couldn’t introspect the schema', loadErrorText(e));
    } finally {
      if (this.graphqlGeneration === generation) this.graphqlIntrospecting = false;
    }
  }
}
