// The API client's writes of saved requests: each tab's save queue, telling our
// own change events from other people's, and what happens when a request was
// saved elsewhere since the tab was loaded (./revisions.ts has the comparison).
// Split out of ./drafts.svelte.ts; the store forwards every public name.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import { stillLost } from '../../api/apiSecretShapes';
import type { ApiRequest, Id, UpsertApiRequestReq } from '../../api/types';
import type { ApiClientStore } from '../apiClient.svelte';
import { draftToExtras, SECRET_LABELS, type ApiDraft } from './model';
import { contentEdited, editedSince, isNewer, rowUpsert, sameContent, savedBase } from './revisions';
import { confirmer } from '../../confirm.svelte';

/** Versions a save looks past (each one saved elsewhere meanwhile) before it gives up. */
const MAX_REBASES = 5;
const SAVE_FAILED = 'Couldn’t save the request';

/** What a save changes besides the content. `renames` is undefined when the tab
 *  doesn't know which name it was loaded with. */
interface SaveIntent {
  renames: boolean | undefined;
  moves: boolean;
}

/** The store members this part reads and calls (its whole contract with the façade). */
export type SavesHost = Pick<
  ApiClientStore,
  | 'base'
  | 'changeQueued'
  | 'draft'
  | 'drafts'
  | 'fullRequests'
  | 'replayIssue'
  | 'requests'
  | 'tabSet'
  | 'workspaceOwner'
  | 'wsId'
>;

const echoKey = (wid: Id, id: Id, deleted: boolean) => `${wid}\0${id}\0${deleted ? '1' : '0'}`;

export class ApiSaves {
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
  /** Tabs whose save is being written: the version it stores is cached a moment
   *  before the tab is based on it, and is not news. */
  private writing = new Set<string | undefined>();
  /** Recent local request mutations so our own WS echoes are skipped (perf A14). */
  private ownEchoes = new Map<string, { count: number; at: number }>();

  constructor(private readonly host: SavesHost) {}

  // ── Our own change events ─────────────────────────────────────────────────

  recordOwnWrite(wid: Id, id: Id, deleted: boolean): void {
    const key = echoKey(wid, id, deleted);
    const now = Date.now();
    const prev = this.ownEchoes.get(key);
    this.ownEchoes.set(key, { count: prev && now - prev.at < 5000 ? prev.count + 1 : 1, at: now });
  }

  consumeOwnEcho(wid: Id, id: Id, deleted: boolean): boolean {
    const key = echoKey(wid, id, deleted);
    const entry = this.ownEchoes.get(key);
    if (!entry) return false;
    if (Date.now() - entry.at >= 5000) {
      this.ownEchoes.delete(key);
      return false;
    }
    if (entry.count <= 1) this.ownEchoes.delete(key);
    else this.ownEchoes.set(key, { count: entry.count - 1, at: entry.at });
    return true;
  }

  noteHeard(id: Id): void {
    if (this.writes.has(id)) this.heard.add(id);
  }

  // ── Writing one request ───────────────────────────────────────────────────

  /** A completed delete revokes outstanding PATCH responses for that row. */
  private beginWrite(id: Id): () => boolean {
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

  revokeWrites(id: Id): void {
    this.writes.delete(id);
  }

  /** Create a request, or save `id`. `onStale`: the daemon holds a newer version
   *  than `expected_updated_at` and wrote nothing (409); called instead of the
   *  error toast. */
  async saveRequest(req: UpsertApiRequestReq, id?: Id, onStale?: () => void): Promise<ApiRequest | null> {
    const current = this.host.workspaceOwner();
    const wid = this.host.wsId();
    const base = this.host.base();
    if (!base || !wid) return null;
    const finish = id ? this.beginWrite(id) : null;
    try {
      const saved = id
        ? await api.patch<ApiRequest>(`${base}/requests/${encodeURIComponent(id)}`, req)
        : await api.post<ApiRequest>(`${base}/requests`, req);
      if (finish && !finish()) return null;
      if (!current()) return saved;
      // The change event this causes is skipped, unless one came first (queued:
      // not handled yet). That may have been it, so the next one can be news.
      const heard = this.heard.delete(saved.id) || this.host.changeQueued(saved.id);
      if (!heard) this.recordOwnWrite(wid, saved.id, false);
      this.host.drafts.storeReply(saved, true);
      return saved;
    } catch (e) {
      if (id) this.heard.delete(id);
      if ((finish && !finish()) || !current()) return null;
      if (onStale && (e as { status?: number }).status === 409) {
        onStale();
        return null;
      }
      toasts.error(SAVE_FAILED, loadErrorText(e));
      return null;
    }
  }

  /** Rename or move a saved request without touching the rest of it: applied to
   *  the version that is saved now, never to an older cached one. */
  async patchRequest(id: Id, patch: { name?: string; collection_id?: Id | null }): Promise<ApiRequest | null> {
    for (let tries = 0; tries < MAX_REBASES; tries++) {
      const row = tries === 0 ? await this.host.drafts.ensureRequest(id) : await this.readRow(id, SAVE_FAILED);
      if (!row) return null;
      let stale = false;
      const saved = await this.saveRequest({ ...rowUpsert(row), ...patch, expected_updated_at: row.updated_at }, id, () => { stale = true; });
      if (!stale) return saved;
    }
    toasts.error(SAVE_FAILED, 'It keeps changing elsewhere. Try again.');
    return null;
  }

  // ── Saved elsewhere ───────────────────────────────────────────────────────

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
      this.host.drafts.storeReply(row, own);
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
    if (this.host.drafts.isDirty(tab) && !(await confirmer.ask(
      'Loading the newer version discards your unsaved edits in this tab.',
      { title: 'Load the newer version?', confirmLabel: 'Discard my edits', danger: true },
    ))) return;
    if (this.host.draft !== tab) return;
    this.callOff(tab.tabId);
    this.host.tabSet.showRow(tab.tabId, this.latest(row));
  }

  /** `row`, or the version that was read while the person was answering. */
  private latest(row: ApiRequest): ApiRequest {
    return this.host.fullRequests.get(row.id) ?? row;
  }

  // ── Each tab's save queue ─────────────────────────────────────────────────

  /** ⌘S's queue key for a tab ('' for a tab without an identity). */
  private saveKey(tabId: string | undefined): string {
    const wid = this.host.wsId();
    return tabId && wid ? JSON.stringify([wid, tabId]) : '';
  }

  private callOff(tabId: string | undefined): void {
    const key = this.saveKey(tabId);
    this.calledOff.set(key, (this.calledOff.get(key) ?? 0) + 1);
  }

  /** A tab being saved is left to its save: a version read meanwhile (unless
   *  `own`) is read again after it. */
  holds(tab: ApiDraft, own: boolean): boolean {
    const saving = this.saves.has(this.saveKey(tab.tabId));
    if (saving && !own && tab.requestId) this.missed.add(tab.requestId);
    return saving;
  }

  /** Persist the current draft into a collection. Returns the saved request. */
  async saveDraft(name: string, collectionId: Id | null): Promise<ApiRequest | null> {
    const d = this.host.draft;
    const issue = this.host.replayIssue(d);
    if (issue) { toasts.error('Incomplete request', issue); return null; }
    if (d.requestId && !this.host.fullRequests.has(d.requestId) && this.lostCredentials(d).length) {
      // The saved request fills them in again once it is read.
      if (!(await this.host.drafts.ensureRequest(d.requestId)) || this.host.draft.tabId !== d.tabId) return null;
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
    try {
      return await pending.done;
    } finally {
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
    if (row) this.host.drafts.follow(row);
    if (this.missed.delete(id) && base) void this.host.drafts.fetchChangedRequestBody(base, id, () => {});
  }

  private async persistDraft(
    d: ApiDraft,
    name: string,
    collectionId: Id | null,
    requestId: Id | null,
    intent: SaveIntent,
  ): Promise<ApiRequest | null> {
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
      k8s_route: d.k8s_route ?? null,
      // Scripts / docs / settings / GraphQL variables / transport persist with
      // the request now — a reload no longer discards them.
      extras: draftToExtras(d),
    };
    const { saved, mine } = requestId
      ? await this.saveOver(requestId, d, body, intent)
      : { saved: await this.saveRequest(body), mine: true };
    if (saved) {
      // Re-adopt the SAVED auth: secret members the daemon just moved to the
      // Keychain come back as `$secret` markers, and the builder shows them
      // masked instead of holding plaintext in tab-persisted localStorage.
      if (this.host.wsId() !== wid) return saved;
      const index = this.host.tabSet.tabs.findIndex(t => t.tabId === tabId);
      if (index >= 0) {
        const current = this.host.tabSet.tabs[index];
        const name = current.name === submittedName ? saved.name : current.name;
        if (mine) {
          this.host.tabSet.tabs[index] = {
            ...current,
            requestId: saved.id,
            base: savedBase(saved),
            lostCredentials: undefined,
            name,
            auth: JSON.stringify(current.auth) === submittedAuth ? { ...saved.auth } : current.auth,
          };
        } else if (!current.base || !contentEdited(current, current.base)) {
          this.host.tabSet.showRow(tabId, saved, name);
        }
        this.host.tabSet.persist();
      }
      toasts.success('Request saved', saved.name);
      if (d.pre_lang || d.post_lang) void import('./scriptRuns.svelte').then((m) => m.scriptRuns.approveDraft(d));
    }
    return saved;
  }

  /** PATCH `body` (the draft `d`) over the version its tab came from. When the
   *  daemon has a newer one: a rename or move elsewhere is kept and the save goes
   *  on; edits here that the newer version clashes with are put to the person.
   *  `mine` is false when only a new name or place was written, over a newer
   *  version's content. */
  private async saveOver(
    id: Id,
    d: ApiDraft,
    body: UpsertApiRequestReq,
    { renames, moves }: SaveIntent,
  ): Promise<{ saved: ApiRequest | null; mine: boolean }> {
    const wid = this.host.wsId();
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
        const saved = await this.saveRequest(req, id, () => { stale = true; });
        this.writing.delete(d.tabId);
        if (!stale) return { saved, mine: tries === 0 || mine };
      }
      const newer = await this.readRow(id, SAVE_FAILED, true);
      if (!newer || this.host.wsId() !== wid) break;
      const next = savedBase(newer);
      const named: boolean = renames !== false && req.name !== (base ?? next).name;
      if (!base) mine = contentEdited(d, next);
      if (base && !mine && !named && !moves) {
        this.showInstead(d, newer);
        break;
      }
      const contentClash = mine && !(base && sameContent(base, next)) && contentEdited(d, next);
      const nameClash = named && (!base || (next.name !== base.name && next.name !== req.name));
      if (contentClash || nameClash) {
        const answer = await this.askConflict(d, !!base);
        if (this.host.wsId() !== wid) break;
        if (answer !== 'overwrite') {
          this.callOff(d.tabId);
          if (answer === 'reload' && this.shows(d.tabId, id)) this.host.tabSet.showRow(d.tabId, this.latest(newer));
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
      if (tries === MAX_REBASES - 1) toasts.error(SAVE_FAILED, 'It keeps changing elsewhere. Try again.');
    }
    return { saved: null, mine };
  }

  private shows(tabId: string | undefined, id: Id): boolean {
    return this.host.tabSet.tabs.some((t) => t.tabId === tabId && t.requestId === id);
  }

  /** The save of `d` had nothing of the person's in it: show `newer` instead,
   *  unless the tab was edited meanwhile. */
  private showInstead(d: ApiDraft, newer: ApiRequest): void {
    const now = this.host.tabSet.tabs.find((t) => t.tabId === d.tabId);
    if (now?.requestId !== newer.id || (now.base && editedSince(now, now.base))) return;
    this.callOff(d.tabId);
    this.host.tabSet.showRow(d.tabId, newer);
    toasts.info('Newer version loaded', 'This request was saved elsewhere. This tab had no edits to save.');
  }

  /** Keep this tab's version or load the newer one? Null: neither (Cancel).
   *  `versioned`: the tab knows which version it came from. */
  private async askConflict(d: ApiDraft, versioned: boolean): Promise<string | null> {
    const question = versioned
      ? 'This request was saved elsewhere after you opened it. Loading the newer version discards your unsaved edits in this tab; keeping yours replaces the newer version.'
      : 'This tab differs from the saved request, which may be newer. Loading the saved version discards what this tab has; keeping yours replaces the saved version.';
    const blank = this.lostCredentials(d).length ? ' Credential values this tab lost in a reload are saved blank.' : '';
    const { value } = await confirmer.choose(question + blank, {
      title: 'Changed elsewhere',
      options: [
        { label: 'Discard my edits & load newer', value: 'reload', kind: 'danger' },
        { label: 'Keep my version', value: 'overwrite', kind: 'danger' },
      ],
    });
    return value;
  }
}
