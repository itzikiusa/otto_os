import { safeJsonParse, safeJsonParseObject } from '../../safeJson.ts';
// The API client's draft helpers: opening a saved request or a history entry
// as a draft (in a tab that loses nobody's edits), duplicating, the dirty
// check, saving a draft, and the cache of full saved rows behind the tree's
// summaries. Split out of apiClient.svelte.ts (arch-6-03); the store forwards
// every public name and keeps the `requests` / `fullRequests` lists.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import { forDuplicate, unmaskHistory } from '../../api/apiSecretShapes';
import type { ApiHistoryEntry, ApiKeyVal, ApiRequest, ExecuteApiReq, Id, UpsertApiRequestReq } from '../../api/types';
import type { ApiClientStore } from '../apiClient.svelte';
import {
  blankDraft, defaultSettings, draftToExtras, extrasToDraft, FULL_REQUESTS_MAX, hasDraftInput, historyResponse, requestItem, type ApiDraft,
} from './model';
import { RESTORE_SAVED_BODY_REASON } from './tabs.svelte';
import { newId } from '../../id';

/** The store members this part reads and calls (its whole contract with the façade). */
export type DraftsHost = Pick<
  ApiClientStore,
  | 'activeEnv'
  | 'base'
  | 'draft'
  | 'environments'
  | 'fullRequests'
  | 'replayIssue'
  | 'requests'
  | 'saveRequest'
  | 'tabSet'
  | 'wsId'
>;

// extrasToDraft copies this template. Avoid generating a tab id per dirty check.
const extrasBase = blankDraft();

export class ApiDrafts {
  private fullInflight = new Map<Id, Promise<ApiRequest | null>>();
  private refreshing = new Map<Id, symbol>();
  /** Generation counter so a slow fetch for click A never overrides a newer click B (UX #79). */
  private openGen = 0;
  /** tabId → environment id recorded when the history entry originally ran
   *  (UX #82: lets the builder warn when the active environment differs). */
  private historyEnvs = new Map<string, Id>();
  /** Recent local request mutations so our own WS echoes are skipped (perf A14). */
  private ownRequestEchoes = new Map<Id, { count: number; at: number }>();

  constructor(private readonly host: DraftsHost) {}

  recordOwnRequestWrite(id: Id): void {
    const now = Date.now();
    const prev = this.ownRequestEchoes.get(id);
    this.ownRequestEchoes.set(id, { count: prev && now - prev.at < 5000 ? prev.count + 1 : 1, at: now });
  }

  consumeOwnRequestEcho(id: Id): boolean {
    const entry = this.ownRequestEchoes.get(id);
    if (!entry) return false;
    if (Date.now() - entry.at >= 5000) {
      this.ownRequestEchoes.delete(id);
      return false;
    }
    if (entry.count <= 1) this.ownRequestEchoes.delete(id);
    else this.ownRequestEchoes.set(id, { count: entry.count - 1, at: entry.at });
    return true;
  }

  private revision(id: Id): string | undefined {
    return this.host.requests.find(row => row.id === id)?.updated_at;
  }

  async fetchChangedRequestBody(base: string, id: Id, onError: () => void): Promise<void> {
    const known = this.host.fullRequests.get(id), start = this.revision(id);
    const token = Symbol();
    this.refreshing.set(id, token);
    const current = () => this.host.base() === base && this.refreshing.get(id) === token && this.revision(id) === start;
    try {
      const r = await api.get<ApiRequest>(`${base}/requests/${encodeURIComponent(id)}`, undefined, { noDedupe: true });
      if (!current() || (known && known.updated_at === r.updated_at)) return;
      this.upsertRequest(r);
    } catch {
      if (current()) onError();
    } finally {
      if (this.refreshing.get(id) === token) this.refreshing.delete(id);
    }
  }

  /** Reconcile a fresh summary snapshot even when no change event arrived
   *  (e.g. reconnect). Never reuse an older revision for a later open/edit. */
  reconcileSummaries(): void {
    const revisions = new Map(this.host.requests.map(r => [r.id, r.updated_at]));
    const next = new Map(this.host.fullRequests);
    for (const [id, full] of next) {
      if (!revisions.has(id) || full.updated_at !== revisions.get(id)) next.delete(id);
    }
    if (next.size !== this.host.fullRequests.size) this.host.fullRequests = next;
    const linked = [...this.host.tabSet.tabs.map(t => t.requestId), ...this.fullInflight.keys(), ...this.refreshing.keys()];
    const missing = new Set(linked.filter(id => id && !revisions.has(id)));
    for (const id of missing) if (id) this.dropRequest(id);
  }

  /** Hydrate open tabs' saved rows and auto-restore clean >200 KB bodies
   *  omitted from localStorage (UX #75). */
  hydrateOpenTabs(current: () => boolean): void {
    for (const t of this.host.tabSet.tabs) {
      if (!t.requestId) continue;
      const tabId = t.tabId;
      const rid = t.requestId;
      void this.ensureRequest(rid).then((full) => {
        if (!full || !current()) return;
        const idx = this.host.tabSet.tabs.findIndex((tab) => tab.tabId === tabId && tab.requestId === rid);
        if (
          idx >= 0 &&
          this.host.tabSet.tabs[idx].body === '' &&
          this.host.tabSet.tabs[idx].historyReplay?.reason === RESTORE_SAVED_BODY_REASON
        ) {
          this.host.tabSet.tabs[idx] = { ...this.host.tabSet.tabs[idx], body: full.body, historyReplay: undefined };
          this.host.tabSet.persist();
        }
      });
    }
  }

  /** Apply a coalesced batch of request WS change events without serially
   *  downloading unopened full bodies (perf A14). */
  async applyChangedRequests(
    base: string,
    requests: ReadonlyMap<Id, boolean>,
    loadRequests: () => Promise<void>,
    onError: () => void,
  ): Promise<void> {
    const changedIds: Id[] = [];
    for (const [id, deleted] of requests) {
      if (deleted) this.dropRequest(id);
      else changedIds.push(id);
    }
    const openIds = new Set(this.host.tabSet.tabs.map((t) => t.requestId).filter((id): id is Id => !!id));
    if (
      changedIds.length === 1 &&
      (!this.host.requests.some((r) => r.id === changedIds[0]) || openIds.has(changedIds[0]))
    ) {
      await this.fetchChangedRequestBody(base, changedIds[0], onError);
    } else if (changedIds.length > 0) {
      await loadRequests();
    }
  }

  /** Environment id originally used by a history-replayed tab, if any. */
  recordedHistoryEnv(tabId: string | null | undefined): Id | null {
    return tabId ? (this.historyEnvs.get(tabId) ?? null) : null;
  }

  /** Clear recorded history environment warning once the user switches or dismisses. */
  clearRecordedHistoryEnv(tabId: string | null | undefined): void {
    if (tabId) this.historyEnvs.delete(tabId);
  }

  private saves = new Map<string, Promise<ApiRequest | null>>();
  private writes = new Map<Id, Set<symbol>>();

  /** A completed delete revokes outstanding PATCH responses for that row. */
  beginWrite(id: Id): () => boolean {
    const token = Symbol();
    const active = this.writes.get(id) ?? new Set<symbol>();
    active.add(token);
    this.writes.set(id, active);
    return () => {
      if (this.writes.get(id) !== active) return false;
      active.delete(token);
      if (!active.size) this.writes.delete(id);
      return true;
    };
  }

  /** Persist the current draft into a collection. Returns the saved request. */
  async saveDraft(name: string, collectionId: Id | null): Promise<ApiRequest | null> {
    const d = this.host.draft;
    const issue = this.host.replayIssue(d);
    if (issue) { toasts.error('Incomplete request', issue); return null; }
    const wid = this.host.wsId(), tabId = d.tabId;
    // ⌘S remains usable during a PATCH. Serialize this tab's snapshots, so
    // the daemon writes them in edit order, including after a tab switch.
    const key = tabId && wid ? JSON.stringify([wid, tabId]) : '';
    const previous = this.saves.get(key);
    const persist = async () => {
      let requestId = d.requestId;
      if (previous) {
        const prior = await previous;
        const tab = this.host.tabSet.tabs.find(t => t.tabId === tabId);
        requestId ??= prior?.id ?? null;
        if (!tab || this.host.wsId() !== wid || tab.requestId !== requestId) return null;
      }
      return this.persistDraft(d, name, collectionId, requestId);
    };
    if (!key) return persist();
    const pending = persist();
    this.saves.set(key, pending);
    try { return await pending; }
    finally { if (this.saves.get(key) === pending) this.saves.delete(key); }
  }

  private async persistDraft(d: ApiDraft, name: string, collectionId: Id | null, requestId: Id | null): Promise<ApiRequest | null> {
    const wid = this.host.wsId(), tabId = d.tabId;
    const submittedName = d.name;
    const submittedAuth = JSON.stringify(d.auth);
    const body: UpsertApiRequestReq = {
      collection_id: collectionId,
      name,
      method: d.method,
      url: d.url,
      headers: d.headers,
      query: d.query,
      body_mode: d.body_mode,
      body: d.body,
      auth: d.auth,
      ssh_connection_id: d.ssh_connection_id ?? null,
      // Scripts / docs / settings / GraphQL variables / transport persist with
      // the request now — a reload no longer discards them.
      extras: draftToExtras(d),
    };
    const saved = await this.host.saveRequest(body, requestId ?? undefined);
    if (saved) {
      // Re-adopt the SAVED auth: secret members the daemon just moved to the
      // Keychain come back as `$secret` markers, and the builder shows them
      // masked instead of holding plaintext in tab-persisted localStorage.
      if (this.host.wsId() !== wid) return saved;
      const index = this.host.tabSet.tabs.findIndex(t => t.tabId === tabId);
      if (index >= 0) {
        const current = this.host.tabSet.tabs[index];
        this.host.tabSet.tabs[index] = { ...current, requestId: saved.id,
          name: current.name === submittedName ? saved.name : current.name,
          auth: JSON.stringify(current.auth) === submittedAuth ? {...saved.auth} : current.auth };
        this.host.tabSet.persist();
      }
      toasts.success('Request saved', saved.name);
    }
    return saved;
  }

  /** Open a fresh request in a new tab (optionally "in" a collection, which
   *  the save sheet then preselects). */
  newDraft(collectionHint: Id | null = null): void {
    this.host.tabSet.openTab({ ...blankDraft(), collectionHint });
  }

  /** Open a copy of the given (or active) request in a new, unsaved tab. Keychain-backed
   *  credentials are not copied (they belong to the original's Keychain item). */
  duplicateDraft(source: ApiDraft = this.host.draft): void {
    const src = $state.snapshot(source) as ApiDraft;
    const saved = src.requestId ? this.host.requests.find((r) => r.id === src.requestId) : undefined;
    const { blanked, ...copy } = forDuplicate(src);
    this.host.tabSet.openTab({
      ...copy,
      requestId: null,
      name: `${src.name?.trim() || this.host.tabSet.tabLabel(src)} copy`,
      collectionHint: saved?.collection_id ?? src.collectionHint ?? null,
    });
    if (blanked) toasts.info('Duplicated without stored credentials', 'Re-enter them in Auth before sending, or use an environment {{variable}}.');
  }

  /** Put a loaded draft in front WITHOUT losing anyone's edits: a tab that
   *  already shows the same saved request is focused as-is; the active tab is
   *  reused only while it holds nothing unsaved (a pristine blank draft or an
   *  unmodified saved request); otherwise the draft opens in a new tab. */
  placeDraft(d: ApiDraft): void {
    if (d.requestId) {
      const open = this.host.tabSet.tabs.findIndex((t) => t.requestId === d.requestId);
      if (open >= 0) {
        this.host.tabSet.switchTab(open);
        return;
      }
    }
    // A tab with a send in flight is never repurposed — its result has a home.
    // Nor is one whose saved row isn't loaded yet (its dirtiness is unknown).
    if (this.isDirty(this.host.draft, 'discard') || this.host.tabSet.slot(this.host.draft.tabId)?.sending) {
      this.host.tabSet.openTab(d);
      return;
    }
    const replaced = this.host.draft.tabId;
    this.host.draft = d;
    if (replaced !== this.host.draft.tabId) this.host.tabSet.dropSlot(replaced);
  }

  /** Load a saved request into the builder (persisted extras included). */
  loadRequestIntoDraft(r: ApiRequest): void {
    // The tab's saved baseline (dirty check, secret stripping).
    if (this.host.fullRequests.get(r.id) !== r) this.cacheFull(r);
    this.placeDraft(extrasToDraft(
      {
        tabId: newId(),
        requestId: r.id,
        name: r.name,
        kind: 'http',
        method: r.method,
        url: r.url,
        headers: r.headers.map((h) => ({ ...h })),
        query: r.query.map((q) => ({ ...q })),
        body_mode: r.body_mode,
        body: r.body,
        auth: { ...r.auth },
        ssh_connection_id: r.ssh_connection_id ?? null,
        proto: '',
        grpc_method: '',
      },
      r.extras,
    ));
  }

  /** Choosing a history row supersedes a pending collection open. */
  cancelOpen(): void { this.openGen++; }

  /** Open a saved request by id: its full row is fetched (or reused from
   *  `fullRequests`) first; a tab already showing it is focused at once. */
  async openRequest(id: Id): Promise<boolean> {
    const gen = ++this.openGen;
    const open = this.host.tabSet.tabs.findIndex((t) => t.requestId === id);
    if (open >= 0) {
      this.host.tabSet.switchTab(open);
      return true;
    }
    const wid = this.host.wsId();
    const owner = this.host.draft;
    const full = await this.ensureRequest(id);
    if (!full || this.host.wsId() !== wid || gen !== this.openGen || this.host.draft !== owner) return false;
    this.loadRequestIntoDraft(full);
    return true;
  }

  /** The full saved request `id` — cached, else one `GET requests/{id}`
   *  (concurrent callers share it). Null (with a toast) when it can't load. */
  async ensureRequest(id: Id): Promise<ApiRequest | null> {
    const have = this.host.fullRequests.get(id);
    if (have) return have;
    const base = this.host.base();
    if (!base) return null;
    let p = this.fullInflight.get(id);
    if (!p) {
      const start = this.revision(id);
      p = api
        .get<ApiRequest>(`${base}/requests/${encodeURIComponent(id)}`)
        .then((r) => {
          if (this.host.base() !== base) return null;
          // A write or deletion can settle before an older hydration GET.
          if (this.fullInflight.get(id) !== p) return this.host.fullRequests.get(id) ?? null;
          // A newer summary can arrive before this full-row read completes.
          const latest = this.revision(id);
          if (latest !== start && latest !== r.updated_at) {
            this.fullInflight.delete(id);
            return this.ensureRequest(id);
          }
          this.cacheFull(r);
          return r;
        })
        .catch((e: unknown) => {
          if (this.host.base() !== base) return null;
          if (this.fullInflight.get(id) !== p) return this.host.fullRequests.get(id) ?? null;
          toasts.error('Couldn’t open the saved request', loadErrorText(e));
          return null;
        })
        .finally(() => { if (this.fullInflight.get(id) === p) this.fullInflight.delete(id); });
      this.fullInflight.set(id, p);
    }
    return p;
  }

  /** Cache a full row; beyond FULL_REQUESTS_MAX the oldest entries not open
   *  in a tab are dropped. */
  cacheFull(r: ApiRequest): void {
    this.fullInflight.delete(r.id);
    const next = new Map(this.host.fullRequests);
    next.delete(r.id);
    next.set(r.id, r);
    if (next.size > FULL_REQUESTS_MAX) {
      const open = new Set(this.host.tabSet.tabs.map((t) => t.requestId));
      for (const k of next.keys()) {
        if (next.size <= FULL_REQUESTS_MAX) break;
        if (!open.has(k)) next.delete(k);
      }
    }
    this.host.fullRequests = next;
  }

  /** A saved (or re-fetched) full request: cache it and patch its tree row. */
  upsertRequest(r: ApiRequest): void {
    this.refreshing.delete(r.id);
    this.cacheFull(r);
    const item = requestItem(r);
    this.host.requests = this.host.requests.some((x) => x.id === r.id)
      ? this.host.requests.map((x) => (x.id === r.id ? item : x))
      : [...this.host.requests, item];
  }

  dropRequest(id: Id): void {
    this.writes.delete(id);
    this.refreshing.delete(id);
    this.fullInflight.delete(id);
    // Any tab, including one in the background, can lose its saved row.
    const tabs = this.host.tabSet;
    if (tabs.tabs.some(t => t.requestId === id)) {
      tabs.tabs = tabs.tabs.map(t => {
        if (t.requestId !== id) return t;
        const { blanked: _, ...copy } = forDuplicate(t);
        return { ...copy, requestId: null };
      });
      tabs.persist();
    }
    this.host.requests = this.host.requests.filter((r) => r.id !== id);
    if (this.host.fullRequests.has(id)) {
      const next = new Map(this.host.fullRequests);
      next.delete(id);
      this.host.fullRequests = next;
    }
  }

  /** True when a tab's draft differs from its saved request (or is a
   * non-empty unsaved draft) — includes the extras fields (scripts / docs /
   * settings / GraphQL variables / transport). Drives the tab's unsaved dot. */
  isDirty(d: ApiDraft, intent?: 'discard'): boolean {
    const saved = d.requestId ? this.host.fullRequests.get(d.requestId) : undefined;
    // A restored tab may contain edits while its saved row is unavailable.
    // Protect it before replacement or close, but wait to show a dirty dot.
    if (d.requestId && !saved) {
      if (intent === 'discard') return true;
      if (this.host.requests.some((r) => r.id === d.requestId)) return false;
    }
    if (!saved) return hasDraftInput(d);
    // Fast-path scalar checks first before any JSON.stringify allocation.
    if (
      (d.name.trim() !== '' && d.name !== saved.name) ||
      d.method !== saved.method ||
      d.url !== saved.url ||
      d.body_mode !== saved.body_mode ||
      (d.ssh_connection_id ?? null) !== (saved.ssh_connection_id ?? null) ||
      d.body.length !== saved.body.length ||
      d.body !== saved.body
    ) {
      return true;
    }
    const kvDiff = (a: ApiKeyVal[], b: ApiKeyVal[]): boolean => {
      const liveA = a.filter((r) => r.query_format || r.key.trim() !== '' || r.value.trim() !== '');
      const liveB = b.filter((r) => r.query_format || r.key.trim() !== '' || r.value.trim() !== '');
      if (liveA.length !== liveB.length) return true;
      for (let i = 0; i < liveA.length; i++) {
        if (
          liveA[i].key !== liveB[i].key ||
          liveA[i].value !== liveB[i].value ||
          !!liveA[i].query_format !== !!liveB[i].query_format ||
          liveA[i].query_format?.bare !== liveB[i].query_format?.bare ||
          liveA[i].query_format?.key !== liveB[i].query_format?.key ||
          liveA[i].query_format?.value !== liveB[i].query_format?.value ||
          (liveA[i].enabled ?? true) !== (liveB[i].enabled ?? true)
        ) {
          return true;
        }
      }
      return false;
    };
    return (
      kvDiff(d.headers, saved.headers) ||
      kvDiff(d.query, saved.query) ||
      JSON.stringify(d.auth) !== JSON.stringify(saved.auth) ||
      // Compare only editable fields, with defaults and key order normalized.
      JSON.stringify(draftToExtras(d)) !== JSON.stringify(draftToExtras(extrasToDraft(extrasBase, saved.extras)))
    );
  }

  /** Load a history entry's request snapshot into the builder (best-effort).
   *  History stores credentials MASKED (`***`); those are refilled from the
   *  saved request the entry ran (by `request_id`, else the one saved request
   *  with the same method + URL), otherwise blanked with a re-enter hint —
   *  the mask itself is never sent as a credential. */
  async loadHistoryIntoDraft(h: ApiHistoryEntry, current?: () => boolean): Promise<void> {
    const snap = (h.request ?? {}) as Partial<ExecuteApiReq> & {
      request_id?: Id | null;
      source?: unknown;
      request_truncated?: boolean;
      transport?: string;
      grpc_method?: string;
    };
    const isGrpc = snap.transport === 'grpc' || h.method?.toUpperCase() === 'GRPC';
    const resultOnly = snap.source === 'automation_run';
    let multipartFieldsComplete = false;
    if (snap.body_mode === 'multipart') {
      multipartFieldsComplete = Array.isArray(safeJsonParse<unknown>(snap.body, null));
    }
    const method = isGrpc ? 'POST' : (snap.method ?? h.method);
    const url = snap.url ?? h.url;
    let savedId = snap.request_id && this.host.requests.some((r) => r.id === snap.request_id) ? snap.request_id : undefined;
    if (!savedId && !resultOnly) {
      const same = this.host.requests.filter((r) => r.method === method && r.url === url);
      if (same.length === 1) savedId = same[0].id;
    }
    const wid = this.host.wsId();
    const saved = savedId ? (await this.ensureRequest(savedId)) ?? undefined : undefined;
    // Resolving the original request is a second, asynchronous part of selection.
    if (this.host.wsId() !== wid || (current && !current())) return;
    const un = unmaskHistory(
      { auth: snap.auth ?? { type: 'none' }, headers: snap.headers ?? [], query: snap.query ?? [] },
      saved,
    );
    const newTabId = newId();
    const grpcSettings =
      isGrpc && typeof snap.timeout_ms === 'number' && snap.timeout_ms > 0
        ? { ...defaultSettings(), timeout_ms: snap.timeout_ms }
        : undefined;
    // Unwrap the `{ query, variables, operationName }` JSON envelope stored by
    // GraphQL history entries so replay populates Query + Variables cleanly
    // instead of double-wrapping on resend (UX #77).
    let restoredBody = snap.body ?? '';
    let restoredGraphqlVars: string | undefined;
    if (!isGrpc && snap.body_mode === 'graphql' && restoredBody.trim().startsWith('{')) {
      try {
        const envelope = safeJsonParseObject<{ query?: unknown; variables?: unknown }>(restoredBody, {});
        if (envelope && typeof envelope === 'object' && !Array.isArray(envelope) && typeof envelope.query === 'string') {
          restoredBody = envelope.query;
          if (typeof envelope.variables === 'string') {
            restoredGraphqlVars = envelope.variables;
          } else if (envelope.variables && typeof envelope.variables === 'object' && !Array.isArray(envelope.variables)) {
            restoredGraphqlVars = Object.keys(envelope.variables as Record<string, unknown>).length > 0
              ? JSON.stringify(envelope.variables, null, 2)
              : '';
          }
        }
      } catch {
        /* non-JSON or truncated preview — keep raw body */
      }
    }
    this.placeDraft({
      tabId: newTabId,
      requestId: null,
      name: '',
      kind: isGrpc ? 'grpc' : 'http',
      method,
      url,
      headers: un.headers,
      query: un.query,
      body_mode: isGrpc ? 'json' : (snap.body_mode ?? 'none'),
      body: restoredBody,
      ...(restoredGraphqlVars !== undefined ? { graphql_variables: restoredGraphqlVars } : {}),
      historyReplay: resultOnly
        ? {reason:'This automation history entry contains results only. Open the current saved request to run it again.', ...(savedId ? {requestId:savedId} : {})}
        : snap.request_truncated && !multipartFieldsComplete
          ? {reason:'History retained only a body preview. Replace the body before sending or saving.',body:restoredBody}
          : undefined,
      auth: un.auth,
      ssh_connection_id: snap.ssh_connection_id ?? null,
      proto: '',
      grpc_method: isGrpc ? (snap.grpc_method ?? '') : '',
      ...(grpcSettings ? { settings: grpcSettings } : {}),
    });
    const activeTabId = this.host.draft.tabId;
    if (activeTabId) {
      if (snap.environment_id) this.historyEnvs.set(activeTabId, snap.environment_id);
      else this.historyEnvs.delete(activeTabId);
    }
    // Show the response the entry already stored (no resend — matters for
    // non-idempotent calls), flagged so the pane says where it came from.
    const stored = historyResponse(h);
    this.host.tabSet.patchSlot(this.host.draft.tabId, {
      resp: stored.resp, error: stored.error, tests: [], logs: [],
      history: stored.resp || stored.error
        ? { at: h.executed_at, truncated: stored.resp?.truncated ?? false }
        : null,
    });
    const replayIssue = this.host.replayIssue();
    if (replayIssue) toasts.info('Incomplete history request', replayIssue);
    if (snap.environment_id && snap.environment_id !== (this.host.activeEnv?.id ?? null)) {
      const envName = this.host.environments.find((e) => e.id === snap.environment_id)?.name;
      const activeName = this.host.activeEnv?.name ?? 'No environment';
      toasts.info(
        'Different environment active',
        envName
          ? `This request originally ran against “${envName}”, but “${activeName}” is active.`
          : `This request originally ran against a different environment (currently “${activeName}”).`,
      );
    }
    if (un.blanked) {
      toasts.info('Re-enter credentials', 'History stores secrets masked — fill the blanked credential fields before sending.');
    }
  }
}
