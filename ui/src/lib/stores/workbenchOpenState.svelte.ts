import { safeJsonParse, safeJsonParseObject } from '../safeJson';
// Lightweight reactive mirror of open workbench tabs (DB connections, SSH
// tabs, and their liveness) shared between the lazy-loaded `DatabaseStore`
// workbench chunk and the lightweight `ConnectionsPage` home screen. Keeping
// this tiny (~0.6 KB, zero heavy imports) prevents `page:connections` from
// pulling the full Database Explorer bundle into its initial chunk.

import { SvelteMap } from 'svelte/reactivity';
import { auth } from './auth.svelte';
import { ws } from './workspace.svelte';
import type { Id } from '../api/types';
import type { SshLiveness } from '../database/sshTabRules';
import type { ConnStatus, QueryTab, SshTab } from './database/model';

function openKey(): string {
  return auth.isRoot ? 'otto_db_open' : `otto_db_open:user:${auth.me?.id ?? 'anonymous'}`;
}
function legacyOpenKey(): string | null {
  return auth.isRoot && ws.currentId ? `otto_db_open:${ws.currentId}` : null;
}

export class WorkbenchOpenState {
  openConnIds: Id[] = $state.raw([]);
  selectedConnId: Id | null = $state(null);
  // Registered by the lazy workbench. Only read by the library or the
  // session picker, so typing in a query does not rebuild the session list.
  focusedId = $state((): Id | null => this.selectedConnId);
  draftIds = $state((): Set<Id> => new Set());
  register(focus: () => Id | null, queries: () => { connId: Id; tab: QueryTab }[]): void {
    this.dbStoreLoaded = true;
    this.focusedId = focus;
    this.draftIds = () => new Set(queries()
      .filter(({ tab }) => !!tab.statement.trim() && (tab.savedQueryId ? tab.statement !== tab.savedBase : tab.statement !== tab.ran_statement))
      .map(({ connId }) => connId));
  }
  sshTabs: SshTab[] = $state.raw([]);
  connStatus: Map<Id, ConnStatus> = $state(new Map());
  readonly sshLiveness = new SvelteMap<string, SshLiveness>();
  // A short-lived SSH process can exit between the initial terminal snapshot
  // and its PTY subscription. The workspace event also reaches background tabs.
  sshStatus(id: string): SshLiveness | undefined {
    return ws.statusMap[id] === 'exited' ? 'exited' : this.sshLiveness.get(id);
  }
  /** True once `DatabaseStore` has mounted and owns live tab mutations. */
  dbStoreLoaded = false;
  /** True when `openConnIds` was populated lightly from storage (no dials). */
  hydratedOnly = false;

  /** Lightly hydrate persisted open DB tab ids from localStorage before the
   *  heavy workbench store has loaded (zero network requests). */
  hydratePersistedDbIds(validIds: readonly Id[]): void {
    if (typeof localStorage === 'undefined') return;
    if (this.dbStoreLoaded || this.openConnIds.length > 0 || this.hydratedOnly) return;
    let rawStr: string | null = null;
    try {
      const legacy = legacyOpenKey();
      rawStr = localStorage.getItem(openKey()) ?? (legacy ? localStorage.getItem(legacy) : null);
    } catch {
      return;
    }
    if (!rawStr) return;
    const parsed = safeJsonParse<{ open?: unknown } | null>(rawStr, null);
    if (!parsed || typeof parsed !== 'object') return;
    const open: Id[] = Array.isArray(parsed.open) ? parsed.open.filter((id): id is Id => typeof id === 'string') : [];
    const valid = new Set(validIds);
    const ids = open.filter((id) => valid.has(id));
    if (ids.length === 0) return;
    this.openConnIds = ids;
    const next = new Map(this.connStatus);
    for (const id of ids) {
      if (!next.has(id)) next.set(id, { phase: 'idle' });
    }
    this.connStatus = next;
    this.hydratedOnly = true;
  }

  /** Remove a persisted DB tab before `DatabaseStore` has loaded. */
  removePersistedDbId(id: Id): void {
    this.openConnIds = this.openConnIds.filter((x) => x !== id);
    if (this.connStatus.has(id)) {
      const next = new Map(this.connStatus);
      next.delete(id);
      this.connStatus = next;
    }
    if (typeof localStorage === 'undefined') return;
    try {
      const key = openKey();
      const legacy = legacyOpenKey();
      const rawStr = localStorage.getItem(key) ?? (legacy ? localStorage.getItem(legacy) : null);
      const parsed = safeJsonParseObject<{ open?: Id[]; selected?: Id | null }>(rawStr, {});
      const open = (Array.isArray(parsed.open) ? parsed.open : this.openConnIds).filter((x) => x !== id);
      const selected = parsed.selected === id ? (open[0] ?? null) : (parsed.selected ?? null);
      localStorage.setItem(key, JSON.stringify({ open, selected }));
    } catch {
      // ignore storage errors
    }
  }
}

export const workbenchOpenState = new WorkbenchOpenState();
