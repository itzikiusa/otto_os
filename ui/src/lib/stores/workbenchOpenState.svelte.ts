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
import type { ConnStatus, SshTab } from './database/model';

function openKey(): string {
  return auth.isRoot ? 'otto_db_open' : `otto_db_open:user:${auth.me?.id ?? 'anonymous'}`;
}
function legacyOpenKey(): string | null {
  return auth.isRoot && ws.currentId ? `otto_db_open:${ws.currentId}` : null;
}

export class WorkbenchOpenState {
  openConnIds: Id[] = $state([]);
  selectedConnId: Id | null = $state(null);
  sshTabs: SshTab[] = $state([]);
  connStatus: Map<Id, ConnStatus> = $state(new Map());
  readonly sshLiveness = new SvelteMap<string, SshLiveness>();
  /** True once `DatabaseStore` has mounted and owns live tab mutations. */
  dbStoreLoaded = false;
  /** True when `openConnIds` was populated lightly from storage (no dials). */
  hydratedOnly = false;

  /** Lightly hydrate persisted open DB tab ids from localStorage before the
   *  heavy workbench store has loaded (zero network requests). */
  hydratePersistedDbIds(validIds: readonly Id[]): void {
    if (typeof localStorage === 'undefined') return;
    if (this.dbStoreLoaded || this.openConnIds.length > 0 || this.hydratedOnly) return;
    const legacy = legacyOpenKey();
    const rawStr = localStorage.getItem(openKey()) ?? (legacy ? localStorage.getItem(legacy) : null);
    if (!rawStr) return;
    let open: Id[] = [];
    try {
      const parsed = JSON.parse(rawStr) as { open?: unknown };
      if (Array.isArray(parsed.open)) open = parsed.open.filter((id): id is Id => typeof id === 'string');
    } catch {
      return;
    }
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
      const parsed = rawStr ? (JSON.parse(rawStr) as { open?: Id[]; selected?: Id | null }) : {};
      const open = (Array.isArray(parsed.open) ? parsed.open : this.openConnIds).filter((x) => x !== id);
      const selected = parsed.selected === id ? (open[0] ?? null) : (parsed.selected ?? null);
      localStorage.setItem(key, JSON.stringify({ open, selected }));
    } catch {
      // ignore storage errors
    }
  }
}

export const workbenchOpenState = new WorkbenchOpenState();
