import { safeJsonParse, safeJsonParseObject } from '../../safeJson.ts';
// The API client's draft helpers: opening a saved request or a history entry
// as a draft (in a tab that loses nobody's edits), duplicating, the dirty
// check, saving a draft, and the cache of full saved rows behind the tree's
// summaries. Split out of apiClient.svelte.ts (arch-6-03); the store forwards
// every public name and keeps the `requests` / `fullRequests` lists.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import { forDuplicate, stillLost, unmaskHistory } from '../../api/apiSecretShapes';
import type { ApiHistoryEntry, ApiKeyVal, ApiRequest, ExecuteApiReq, Id, UpsertApiRequestReq } from '../../api/types';
import type { ApiClientStore } from '../apiClient.svelte';
import {
  blankDraft, defaultSettings, draftToExtras, extrasToDraft, FULL_REQUESTS_MAX, hasDraftInput, historyResponse, requestItem, SECRET_LABELS, type ApiDraft,
} from './model';
import { authKey, contentEdited, editedSince, isNewer, rowDraft, rowUpsert, sameContent, savedBase } from './revisions';
import { confirmer } from '../../confirm.svelte';
import { newId } from '../../id';

/** Versions a save looks past (each one saved elsewhere meanwhile) before it gives up. */
const MAX_REBASES = 5;

/** What a save changes besides the content. `renames` is undefined when the tab
 *  doesn't know which name it was loaded with. */
interface SaveIntent { renames: boolean | undefined; moves: boolean }

/** The store members this part reads and calls (its whole contract with the façade). */
export type DraftsHost = Pick<
  ApiClientStore,
  | 'activeEnv'
  | 'base'
  | 'draft'
  | 'environments'
  | 'fullRequests'
  | 'listsSettledFor'
  | 'loadCollections'
  | 'loadRequests'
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

  /** Load the open tabs' saved rows and bring the tabs along: untouched ones
   *  take a newer version, clean >200 KB bodies omitted from localStorage come
   *  back (UX #75). */
  hydrateOpenTabs(current: () => boolean): void {
    for (const t of this.host.tabSet.tabs) {
      if (!t.requestId) continue;
      void this.ensureRequest(t.requestId).then((full) => {
        if (full && current()) this.follow(full);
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

  /** Save key → the last save of that tab under way, and the name it submits. */
  private saves = new Map<string, { done: Promise<ApiRequest | null>; name: string }>();
  private writes = new Map<Id, Set<symbol>>();
  /** Requests a change event named while a write of ours was on its way: that
   *  may have been our own echo, so the next one is not skipped as such. */
  private heard = new Set<Id>();
  /** Requests read again during one of our saves; its reply may be older. */
  private missed = new Set<Id>();
  /** Save key → how often its queued saves were called off (a refused save was
   *  cancelled, or the tab took the newer version). */
  private calledOff = new Map<string, number>();

  /** The reply to a create or save of ours: cached, and the change event it
   *  causes is skipped, unless one came first (`queued`: not handled yet). That
   *  may have been the echo, so the next one can be news. */
  storeOwnWrite(row: ApiRequest, echoKey: string, queued: boolean): void {
    if (!this.takeHeard(row.id) && !queued) this.recordOwnRequestWrite(echoKey);
    // Storing the reply discards a read under way, which may have seen a version
    // after ours: read again.
    const base = this.refreshing.has(row.id) ? this.host.base() : null;
    this.upsertRequest(row, true);
    if (base) void this.fetchChangedRequestBody(base, row.id, () => {});
  }

  /** Change events were lost: the lists, and through them the open tabs, learn
   *  what they missed. */
  reloadAfterReconnect(): void {
    const wid = this.host.wsId();
    if (!wid || this.host.listsSettledFor !== wid) return;
    void this.host.loadRequests();
    void this.host.loadCollections();
  }

  /** Tabs whose save is being written: the version it stores is cached a moment
   *  before the tab is based on it, and is not news. */
  private writing = new Set<string | undefined>();

  noteHeard(id: Id): void { if (this.writes.has(id)) this.heard.add(id); }
  takeHeard(id: Id): boolean { return this.heard.delete(id); }

  /** ⌘S's queue key for a tab ('' for a tab without an identity). */
  private saveKey(tabId: string | undefined): string {
    const wid = this.host.wsId();
    return tabId && wid ? JSON.stringify([wid, tabId]) : '';
  }
  private callOff(tabId: string | undefined): void {
    const key = this.saveKey(tabId);
    this.calledOff.set(key, (this.calledOff.get(key) ?? 0) + 1);
  }

  /** The saved request now reads `row`: untouched tabs take it, edited ones keep
   *  their text (./revisions.ts). A tab being saved is left to its save. */
  private follow(row: ApiRequest, own = false): void {
    this.host.tabSet.follow(row, (tab) => {
      const saving = this.saves.has(this.saveKey(tab.tabId));
      if (saving && !own) this.missed.add(row.id);
      return saving;
    });
  }

  /** The (edited) tab was loaded from a version that has been replaced since. */
  changedElsewhere(d: ApiDraft): boolean {
    if (this.writing.has(d.tabId)) return false;
    const saved = d.requestId ? this.host.fullRequests.get(d.requestId) : undefined;
    return !!saved && !!d.base && saved.updated_at !== d.base.version;
  }

  /** Names of the credentials `d` came back from a reload without, still blank. */
  lostCredentials(d: ApiDraft): string[] {
    return stillLost(d, d.lostCredentials ?? []).map((l) => (l.in === 'auth' ? SECRET_LABELS[l.key] ?? l.key : l.key));
  }

  /** The saved row as it is now, past every cache; null (with a toast) when it
   *  can't load. `own`: read for a save of ours, not news to it. */
  private async readRow(id: Id, failed: string, own = false): Promise<ApiRequest | null> {
    const base = this.host.base(), before = this.host.fullRequests.get(id);
    if (!base) return null;
    try {
      const row = await api.get<ApiRequest>(`${base}/requests/${encodeURIComponent(id)}`, undefined, { noDedupe: true });
      if (this.host.base() !== base) return null;
      // A save that finished during the read may be newer than what it saw.
      const cached = this.host.fullRequests.get(id);
      if (cached && cached !== before && isNewer(cached, row)) return cached;
      this.upsertRequest(row, own);
      return row;
    } catch (e) {
      if (this.host.base() === base) toasts.error(failed, loadErrorText(e));
      return null;
    }
  }

  /** The notice's action: show the newer saved version in the active tab. */
  async loadNewerVersion(): Promise<void> {
    const tab = this.host.draft;
    if (!tab.requestId) return;
    const row = await this.readRow(tab.requestId, 'Couldn’t load the newer version');
    // An untouched tab took it just now; one edited meanwhile keeps its text.
    if (!row || this.host.draft !== tab) return;
    if (this.isDirty(tab) && !(await confirmer.ask(
      'Loading the newer version discards your unsaved edits in this tab.',
      { title: 'Load the newer version?', confirmLabel: 'Discard my edits', danger: true },
    ))) return;
    if (this.host.draft !== tab) return;
    this.callOff(tab.tabId);
    this.host.tabSet.showRow(tab.tabId, row);
  }

  /** Rename or move a saved request without touching the rest of it: applied to
   *  the version that is saved now, never to an older cached one. */
  async patchRequest(id: Id, patch: { name?: string; collection_id?: Id | null }): Promise<ApiRequest | null> {
    const failed = 'Couldn’t save the request';
    for (let tries = 0; tries < MAX_REBASES; tries++) {
      const row = tries === 0 ? await this.ensureRequest(id) : await this.readRow(id, failed);
      if (!row) return null;
      let stale = false;
      const saved = await this.host.saveRequest({ ...rowUpsert(row), ...patch, expected_updated_at: row.updated_at }, id, () => { stale = true; });
      if (!stale) return saved;
    }
    toasts.error(failed, 'It keeps changing elsewhere. Try again.');
    return null;
  }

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
    if (d.requestId && !this.host.fullRequests.has(d.requestId) && this.lostCredentials(d).length) {
      // The saved request fills them in again once it is read.
      if (!(await this.ensureRequest(d.requestId)) || this.host.draft.tabId !== d.tabId) return null;
      return this.saveDraft(name, collectionId);
    }
    const wid = this.host.wsId(), tabId = d.tabId;
    // ⌘S remains usable during a PATCH. Serialize this tab's snapshots, so
    // the daemon writes them in edit order, including after a tab switch.
    const key = this.saveKey(tabId);
    const previous = this.saves.get(key);
    const calledOff = this.calledOff.get(key);
    // What the person changes with this save, against what they saw. By the time
    // it is written, a save before it may have taken a new name or place along.
    const seen = previous?.name ?? d.base?.name;
    const intent = {
      renames: seen === undefined ? undefined : name !== seen,
      moves: (collectionId ?? null) !== (this.host.requests.find((r) => r.id === d.requestId)?.collection_id ?? null),
    };
    const persist = async () => {
      let requestId = d.requestId;
      if (previous) {
        const prior = await previous.done;
        const tab = this.host.tabSet.tabs.find(t => t.tabId === tabId);
        requestId ??= prior?.id ?? null;
        if (this.calledOff.get(key) !== calledOff) return null;
        if (!tab || this.host.wsId() !== wid || tab.requestId !== requestId) return null;
      }
      return this.persistDraft(d, name, collectionId, requestId, intent);
    };
    if (!key) return persist();
    const pending = { done: persist(), name };
    this.saves.set(key, pending);
    try { return await pending.done; }
    finally {
      if (this.saves.get(key) === pending) {
        this.saves.delete(key);
        const id = this.host.tabSet.tabs.find(t => t.tabId === tabId)?.requestId;
        if (id && this.host.wsId() === wid) this.catchUp(id);
      }
    }
  }

  /** A save ended: what was held back from its tab meanwhile. */
  private catchUp(id: Id): void {
    const row = this.host.fullRequests.get(id), base = this.host.base();
    if (row) this.follow(row);
    if (this.missed.delete(id) && base) void this.fetchChangedRequestBody(base, id, () => {});
  }

  private async persistDraft(d: ApiDraft, name: string, collectionId: Id | null, requestId: Id | null, intent: SaveIntent): Promise<ApiRequest | null> {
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
    const { saved, mine } = requestId
      ? await this.saveOver(requestId, d, body, intent)
      : { saved: await this.host.saveRequest(body), mine: true };
    if (saved) {
      // Re-adopt the SAVED auth: secret members the daemon just moved to the
      // Keychain come back as `$secret` markers, and the builder shows them
      // masked instead of holding plaintext in tab-persisted localStorage.
      if (this.host.wsId() !== wid) return saved;
      const index = this.host.tabSet.tabs.findIndex(t => t.tabId === tabId);
      if (index >= 0) {
        const current = this.host.tabSet.tabs[index];
        const name = current.name === submittedName ? saved.name : current.name;
        if (!mine) {
          if (!current.base || !contentEdited(current, current.base)) this.host.tabSet.showRow(tabId, saved, name);
        } else this.host.tabSet.tabs[index] = { ...current, requestId: saved.id, base: savedBase(saved), name,
          lostCredentials: undefined,
          auth: JSON.stringify(current.auth) === submittedAuth ? {...saved.auth} : current.auth };
        this.host.tabSet.persist();
      }
      toasts.success('Request saved', saved.name);
    }
    return saved;
  }

  /** PATCH `body` (the draft `d`) over the version its tab came from. When the
   *  daemon has a newer one: a rename or move elsewhere is kept and the save goes
   *  on; edits here that the newer version clashes with are put to the person.
   *  `mine` is false when only a new name or place was written, over a newer
   *  version's content. */
  private async saveOver(id: Id, d: ApiDraft, body: UpsertApiRequestReq, { renames, moves }: SaveIntent): Promise<{ saved: ApiRequest | null; mine: boolean }> {
    const wid = this.host.wsId(), failed = 'Couldn’t save the request';
    const tab = this.host.tabSet.tabs.find((t) => t.tabId === d.tabId);
    // An earlier save of this tab moved its base on; `d` may predate that.
    let base = tab?.requestId === id ? tab.base : d.base;
    const listed = moves ? undefined : this.host.requests.find((r) => r.id === id);
    let mine = !base || contentEdited(d, base);
    let req = {
      ...body,
      name: renames === false && base ? base.name : body.name,
      collection_id: listed ? listed.collection_id : body.collection_id,
      expected_updated_at: base?.version,
    };
    for (let tries = 0; tries < MAX_REBASES; tries++) {
      if (base) {
        let stale = false;
        this.writing.add(d.tabId);
        const saved = await this.host.saveRequest(req, id, () => { stale = true; });
        this.writing.delete(d.tabId);
        if (!stale) return { saved, mine: tries === 0 || mine };
      }
      const newer = await this.readRow(id, failed, true);
      if (!newer || this.host.wsId() !== wid) break;
      const next = savedBase(newer);
      const named: boolean = renames !== false && req.name !== (base ?? next).name;
      if (!base) mine = contentEdited(d, next);
      const clash = base
        ? (mine && !sameContent(base, next) && contentEdited(d, next)) || (named && next.name !== base.name && next.name !== req.name)
        : mine || named;
      if (base && !mine && !named && !moves) {
        // Nothing of the person's to save: show the newer version instead.
        const now = this.host.tabSet.tabs.find((t) => t.tabId === d.tabId);
        if (now?.requestId !== id || (now.base && editedSince(now, now.base))) break;
        this.callOff(d.tabId);
        this.host.tabSet.showRow(d.tabId, newer);
        toasts.info('Newer version loaded', 'This request was saved elsewhere. This tab had no edits to save.');
        break;
      }
      if (clash) {
        const blank = this.lostCredentials(d).length
          ? ' Credential values this tab lost in a reload are saved blank.'
          : '';
        const { value } = await confirmer.choose(
          (base
            ? 'This request was saved elsewhere after you opened it. Loading the newer version discards your unsaved edits in this tab; keeping yours replaces the newer version.'
            : 'This tab differs from the saved request, which may be newer. Loading the saved version discards what this tab has; keeping yours replaces the saved version.') + blank,
          {
            title: 'Changed elsewhere',
            options: [
              { label: 'Discard my edits & load newer', value: 'reload', kind: 'danger' },
              { label: 'Keep my version', value: 'overwrite', kind: 'danger' },
            ],
          },
        );
        if (this.host.wsId() !== wid) break;
        if (value !== 'overwrite') {
          this.callOff(d.tabId);
          if (value === 'reload' && this.host.tabSet.tabs.some((t) => t.tabId === d.tabId && t.requestId === id)) {
            this.host.tabSet.showRow(d.tabId, newer);
          }
          break;
        }
        tries = 0; // answered: not one of the silent ones
      }
      req = {
        ...(mine ? body : rowUpsert(newer)),
        name: named ? req.name : newer.name,
        collection_id: moves ? body.collection_id : newer.collection_id,
        expected_updated_at: newer.updated_at,
      };
      base = next;
      if (tries === MAX_REBASES - 1) toasts.error(failed, 'It keeps changing elsewhere. Try again.');
    }
    return { saved: null, mine };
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
      base: undefined,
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
    this.placeDraft(rowDraft(r));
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

  /** Cache a full row and bring its open tabs along; beyond FULL_REQUESTS_MAX
   *  the oldest entries not open in a tab are dropped. */
  cacheFull(r: ApiRequest, own = false): void {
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
    this.follow(r, own);
  }

  /** A saved (or re-fetched) full request: cache it and patch its tree row.
   *  `own`: the reply to a write of ours. */
  upsertRequest(r: ApiRequest, own = false): void {
    this.refreshing.delete(r.id);
    this.cacheFull(r, own);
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
        return { ...copy, requestId: null, base: undefined };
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

  /** True when a tab's draft differs from the saved version it came from, not
   * from a newer one saved elsewhere (or is a non-empty unsaved draft) —
   * includes the extras fields (scripts / docs / settings / GraphQL variables /
   * transport). Drives the tab's unsaved dot. */
  isDirty(d: ApiDraft, intent?: 'discard'): boolean {
    const saved = d.requestId ? this.host.fullRequests.get(d.requestId) : undefined;
    if (d.requestId && d.base && saved?.updated_at !== d.base.version) return editedSince(d, d.base);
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
      const liveA = a.filter((r) => r.key.trim() !== '' || r.value.trim() !== '');
      const liveB = b.filter((r) => r.key.trim() !== '' || r.value.trim() !== '');
      if (liveA.length !== liveB.length) return true;
      for (let i = 0; i < liveA.length; i++) {
        if (
          liveA[i].key !== liveB[i].key ||
          liveA[i].value !== liveB[i].value ||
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
      authKey(d.auth) !== authKey(saved.auth) ||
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
