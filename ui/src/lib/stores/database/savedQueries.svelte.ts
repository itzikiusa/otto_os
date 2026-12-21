// Database Explorer store — the workspace's saved queries. The DatabaseStore
// façade (../database.svelte.ts) owns an instance and delegates its
// `savedQueries*` fields and methods here; the host supplies the workspace
// base, the access epoch and the query-tab hooks (a saved query is opened in,
// and saved from, a query tab).

import { api } from '../../api/client';
import type { DbSavedQuery, Id } from '../../api/types';
import { toasts } from '../../toast.svelte';
import { toastError } from '../../toastError';
import { readIssue, type ReadIssue } from '../../readIssue';
import type { QueryTab } from './model';
import { confirmer } from '../../confirm.svelte';
import { syncResource } from '../../resourceSync';

/** ⌘S on a tab linked to a saved query (C-144): `clean` when the stored text
 *  already equals the tab's, `ask` when it changed since the tab loaded it
 *  (`base`), else `save`. */
export function savedQuerySaveDecision(base: string | undefined, current: string, mine: string): 'save' | 'ask' | 'clean' {
  if (mine === current) return 'clean';
  return base === undefined || base === current ? 'save' : 'ask';
}

/** `/workspaces/{id}/db` → `id` (the `resource_changed` workspace filter). */
export function wsIdOf(base: string | null): string | null {
  const m = base ? /^\/workspaces\/([^/]+)\//.exec(base) : null;
  return m ? decodeURIComponent(m[1]) : null;
}

/** What the saved-queries store reads from (and asks of) its DatabaseStore host. */
export interface SavedQueriesHost {
  /** `/workspaces/{id}/db`, or null with no workspace. */
  wsBase(): string | null;
  /** Bumped on every access change: a load started before one must not land. */
  accessEpoch(): number;
  selectedConnId(): Id | null;
  /** The visible connection's tabs and the active one. */
  tabs(): QueryTab[];
  activeTab(): QueryTab | null;
  /** Which connection (possibly a parked snapshot) owns a tab. */
  locateTab(tabId: number): { connId: Id; tab: QueryTab } | null;
  /** Persist the tabs of `connId` now / the visible ones (debounced). */
  persistTabsNow(connId: Id): void;
  persistTabs(): void;
  /** Focus tab `i` on the Query view. */
  focusQueryTab(i: number): void;
  /** Open a fresh tab with `statement` (it becomes the active tab). */
  newTab(statement: string): void;
}

/** The canvas a tab's statement came from, or null (a stale doc is not saved). */
const builderOf = (t: QueryTab | null, statement: string): QueryTab['builder'] =>
  t?.builder?.sql === statement ? t.builder : null;

export class DbSavedQueriesStore {
  private readonly host: SavedQueriesHost;
  constructor(host: SavedQueriesHost) {
    this.host = host;
    // Saved, renamed or deleted on another window or device: re-read a list
    // this store already loaded for the current workspace (its own writes it
    // applies itself).
    if (typeof window !== 'undefined') syncResource({
      kinds: ['db_saved_query'],
      ignoreOwn: true,
      workspaceId: () => wsIdOf(this.host.wsBase()),
      refetch: () => {
        if (this.savedQueriesScope !== null && this.savedQueriesScope === this.host.wsBase()) return this.loadSavedQueries();
      },
    });
  }

  savedQueries: DbSavedQuery[] = $state.raw([]);
  savedQueriesLoading = $state(false);
  savedQueriesIssue = $state.raw<ReadIssue | null>(null);
  get savedQueriesError(): string | null { return this.savedQueriesIssue?.detail ?? null; }
  private savedQueriesScope: string | null = null;
  private savedQueriesRequest = 0;

  // A list started before a completed mutation may still contain the old
  // row. Overlay those completions without losing unrelated rows on first load.
  private changesDuringLoad = new Map<Id, DbSavedQuery | null>();

  private mergeChanges(queries: DbSavedQuery[]): DbSavedQuery[] {
    const changes = this.changesDuringLoad;
    if (!changes.size) return queries;
    const seen = new Set(queries.map(q => q.id));
    const added = [...changes.values()].filter((q): q is DbSavedQuery => !!q && !seen.has(q.id));
    return [...added, ...queries.flatMap(q => changes.has(q.id) ? changes.get(q.id) ?? [] : q)];
  }

  async loadSavedQueries(): Promise<void> {
    const accessEpoch = this.host.accessEpoch();
    const base = this.host.wsBase();
    const request = ++this.savedQueriesRequest;
    this.changesDuringLoad.clear();
    if (this.savedQueriesScope !== base) {
      this.savedQueries = [];
      this.savedQueriesIssue = null;
      this.savedQueriesScope = base;
    }
    if (!base) { this.savedQueriesLoading = false; return; }
    const current = () =>
      request === this.savedQueriesRequest && base === this.host.wsBase() && accessEpoch === this.host.accessEpoch();
    this.savedQueriesLoading = true;
    try {
      const queries = await api.get<DbSavedQuery[]>(`${base}/saved-queries`);
      if (current()) { this.savedQueries = this.mergeChanges(queries); this.savedQueriesIssue = null; }
    } catch (e) {
      if (current()) this.savedQueriesIssue = readIssue('saved_queries', e);
    } finally {
      if (request === this.savedQueriesRequest) {
        this.savedQueriesLoading = false;
        this.changesDuringLoad.clear();
      }
    }
  }

  /** Create a NEW saved query, associating the active tab with it so a later
   *  "Save" updates it in place. Used by "Save as new" and first-time saves. */
  async saveQuery(name: string, statement: string): Promise<DbSavedQuery | null> {
    const tab = this.host.activeTab();
    const accessEpoch = this.host.accessEpoch();
    const base = this.host.wsBase();
    if (!base) return null;
    try {
      const saved = await api.post<DbSavedQuery>(`${base}/saved-queries`, {
        connection_id: this.host.selectedConnId(),
        name,
        statement,
        builder: builderOf(tab, statement),
      });
      if (accessEpoch !== this.host.accessEpoch() || base !== this.host.wsBase()) return saved;
      if (this.savedQueriesLoading) this.changesDuringLoad.set(saved.id, saved);
      this.savedQueries = [saved, ...this.savedQueries.filter((q) => q.id !== saved.id)];
      // The initiating tab may be parked in another connection's snapshot.
      // Update and persist its owner without changing the visible connection.
      const owner = tab ? this.host.locateTab(tab.id) : null;
      if (tab && owner?.tab === tab) {
        tab.savedQueryId = saved.id;
        tab.savedBase = saved.statement;
        tab.name = saved.name;
        this.host.persistTabsNow(owner.connId);
      }
      toasts.success('Query saved', saved.name);
      return saved;
    } catch (e) {
      toastError('Couldn’t save query', e);
      return null;
    }
  }

  /** Update a saved query in place (name and/or statement) via PATCH. Callers
   *  own the success toast; this only surfaces errors. */
  async updateSavedQuery(
    id: Id,
    patch: { name?: string; statement?: string; builder?: QueryTab['builder'] },
  ): Promise<DbSavedQuery | null> {
    try {
      const base = this.host.wsBase(), epoch = this.host.accessEpoch();
      const updated = await api.patch<DbSavedQuery>(`/db/saved-queries/${encodeURIComponent(id)}`, patch);
      if (base !== this.host.wsBase() || epoch !== this.host.accessEpoch()) return null;
      if (this.savedQueriesLoading) this.changesDuringLoad.set(updated.id, updated);
      this.savedQueries = this.savedQueries.map((q) => (q.id === updated.id ? updated : q));
      return updated;
    } catch (e) {
      toastError('Couldn’t update the query', e);
      return null;
    }
  }

  /** Inline rename of a saved query (Saved list), keeping any open tab's title
   *  in sync. */
  async renameSavedQuery(id: Id, name: string): Promise<void> {
    const trimmed = name.trim();
    if (!trimmed) return;
    const updated = await this.updateSavedQuery(id, { name: trimmed });
    if (!updated) return;
    for (const t of this.host.tabs()) if (t.savedQueryId === id) t.name = updated.name;
    this.host.persistTabs();
    toasts.success('Renamed', updated.name);
  }

  /**
   * Save the ACTIVE tab. When the tab already came from a saved query (and it
   * still exists) this updates that one in place (PATCH); otherwise it creates a
   * new saved query. `name` overrides the stored name when non-empty (the Save
   * dialog supplies it for the create case).
   */
  async saveActiveTab(name: string): Promise<DbSavedQuery | null> {
    const t = this.host.activeTab();
    if (!t) return null;
    const existing =
      t.savedQueryId && this.savedQueries.some((q) => q.id === t.savedQueryId)
        ? t.savedQueryId
        : null;
    if (existing) {
      // Re-read the list: a newer version saved elsewhere must not be
      // overwritten by a tab that never saw it (C-144).
      const { statement, savedBase } = t;
      const builder = builderOf(t, statement);
      const base = this.host.wsBase(), epoch = this.host.accessEpoch();
      const request = this.savedQueriesRequest + 1;
      await this.loadSavedQueries();
      const fresh = () => !!base && base === this.host.wsBase() && epoch === this.host.accessEpoch()
        && request === this.savedQueriesRequest && !this.savedQueriesIssue;
      if (!fresh()) {
        toasts.error('Couldn’t check the latest saved query. Try saving again.');
        return null;
      }
      const current = this.savedQueries.find((q) => q.id === existing)?.statement;
      if (current === undefined) {
        toasts.error('This saved query is gone. Save a new copy.');
        return null;
      }
      if (savedQuerySaveDecision(savedBase, current, statement) === 'ask') {
        const ok = await confirmer.ask('This saved query was changed elsewhere after this tab opened it. Saving replaces that newer version with this tab’s text.', {
          title: 'Overwrite the newer version?',
          confirmLabel: 'Overwrite',
          cancelLabel: 'Keep theirs',
          danger: true,
        });
        if (!ok) return null;
      }
      const owner = this.host.locateTab(t.id);
      if (!fresh() || owner?.tab !== t || t.savedQueryId !== existing || t.savedBase !== savedBase
        || this.savedQueries.find(q => q.id === existing)?.statement !== current) return null;
      const updated = await this.updateSavedQuery(existing, {
        name: name.trim() || undefined,
        statement, builder,
      });
      if (updated && this.host.locateTab(t.id)?.tab === t && t.savedQueryId === existing) {
        t.name = updated.name;
        t.savedBase = updated.statement;
        this.host.persistTabsNow(owner.connId);
        toasts.success('Query updated', updated.name);
      }
      return updated;
    }
    return this.saveQuery(name.trim() || 'Query', t.statement);
  }

  async deleteSavedQuery(id: Id): Promise<void> {
    try {
      const base = this.host.wsBase(), epoch = this.host.accessEpoch();
      await api.del(`/db/saved-queries/${encodeURIComponent(id)}`);
      if (base !== this.host.wsBase() || epoch !== this.host.accessEpoch()) return;
      if (this.savedQueriesLoading) this.changesDuringLoad.set(id, null);
      this.savedQueries = this.savedQueries.filter((q) => q.id !== id);
      // Detach any open tab that pointed at it (its "Save" reverts to create).
      for (const t of this.host.tabs()) if (t.savedQueryId === id) t.savedQueryId = undefined;
    } catch (e) {
      toastError('Couldn’t delete query', e);
    }
  }

  /** Open a saved query. If a tab already carries it, focus that tab (don't
   *  duplicate); otherwise open a fresh tab that remembers the saved-query id. */
  openSavedQuery(q: DbSavedQuery): void {
    const idx = this.host.tabs().findIndex((t) => t.savedQueryId === q.id);
    if (idx >= 0) {
      this.host.focusQueryTab(idx);
      return;
    }
    this.host.newTab(q.statement);
    const t = this.host.activeTab();
    if (t) {
      t.name = q.name;
      t.savedQueryId = q.id;
      t.savedBase = q.statement;
      // A saved visual query reopens on its canvas; the statement wins when
      // the doc no longer matches it (visual-builder.md 2.10).
      if (q.builder?.sql === q.statement) Object.assign(t, { mode: 'visual', builder: q.builder });
    }
    this.host.persistTabs();
  }
}
