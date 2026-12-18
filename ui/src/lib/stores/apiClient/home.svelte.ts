import { safeJsonParse } from '../../safeJson.ts';
// The API client's home workspace. The daemon lists the person's rows of ALL
// their workspaces whichever workspace a path names, so the store sticks to
// one: the workspace active when this device first opened the API client
// (kept across restarts; another once it is gone). Switching the
// active workspace therefore reloads and resets nothing. The home files new
// top-level rows and holds the page's settings and the device-local view
// state (open tabs, folded folders).
import { ws } from '../workspace.svelte';
import type { Id } from '../../api/types';
import { foldsKey, hasDraftInput, sanitizeDraft, tabsKey, type PersistedTabs } from './model';

const HOME_KEY = 'otto_api_home_v1';
/** `SCRATCH_WORKSPACE_ID` (lib/stores/sessionScope.ts). */
const SCRATCH = 'scratch';

export class ApiHome {
  private saved: Id | null = $state(readHome());

  id(): Id | null {
    const saved = this.saved;
    if (saved && (!ws.listSettled || ws.workspaces.some((w) => w.id === saved))) return saved;
    // No home yet / it was removed: the active workspace, else (Scratch is
    // active) the first one, else Scratch itself — whose API-client path the
    // daemon serves as the person's API home (`scratch_api_home`).
    return ws.currentId ?? ws.workspaces[0]?.id ?? (ws.listSettled ? SCRATCH : null);
  }
  // Scratch can still resolve an archived API home. Wait for the daemon's
  // explicit setup conflict before asking for another workspace.
  private setupConflict = $state(false);
  get needsWorkspace() { return this.setupConflict && this.id() === SCRATCH; }
  recordLoad(error?: unknown): void {
    this.setupConflict = this.id() === SCRATCH && typeof error === 'object' && error !== null
      && 'status' in error && error.status === 409;
  }

  private get workspace() { const id = this.id(); return ws.workspaces.find((w) => w.id === id); }
  get settings() { return this.workspace?.settings?.api_client; }
  /** The person may add and change rows (not a Viewer of the home). */
  get canEdit(): boolean { return this.workspace?.my_role !== 'viewer'; }

  /** Keep `wid` as the home. The first time (the upgrade to the app-wide
   *  API client) every workspace's open tabs and folds join it; after the
   *  home's workspace was removed, the old home's do. */
  adopt(wid: Id): void {
    if (this.saved === wid) return;
    mergeWorkspaceSlots(wid, this.saved);
    this.saved = wid;
    try { localStorage.setItem(HOME_KEY, wid); } catch { /* private mode */ }
  }

  /** Origin-workspace labels for rows whose names collide (see `originLabels`). */
  origins<T extends { id: Id; name: string; workspace_id: Id }>(rows: readonly T[], group?: (r: T) => string): Map<Id, string> {
    const byId = new Map<Id, string>();
    for (let i = 0; i < ws.workspaces.length; i++) byId.set(ws.workspaces[i].id, ws.workspaces[i].name);
    return originLabels(rows, (id) => byId.get(id) ?? 'Other workspace', group);
  }
}

function readHome(): Id | null {
  try { return localStorage.getItem(HOME_KEY); } catch { return null; }
}

/** Rows whose name a sibling (same `group`) from ANOTHER workspace shares →
 *  that row's workspace name. The API client lists every workspace's rows,
 *  so two "Shop" collections both stay; this small origin label tells them
 *  apart, and only where the names collide. */
export function originLabels<T extends { id: Id; name: string; workspace_id: Id }>(
  rows: readonly T[], wsName: (wid: Id) => string, group: (r: T) => string = () => '',
): Map<Id, string> {
  const byName = new Map<string, { rows: T[]; firstWs: Id; multiWs: boolean }>();
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    const k = `${group(r)}\0${r.name.trim().toLowerCase()}`;
    const bucket = byName.get(k);
    if (bucket) {
      bucket.rows.push(r);
      if (!bucket.multiWs && r.workspace_id !== bucket.firstWs) bucket.multiWs = true;
    } else {
      byName.set(k, { rows: [r], firstWs: r.workspace_id, multiWs: false });
    }
  }
  const out = new Map<Id, string>();
  for (const bucket of byName.values()) {
    if (bucket.multiWs) {
      for (let i = 0; i < bucket.rows.length; i++) {
        const r = bucket.rows[i];
        out.set(r.id, wsName(r.workspace_id));
      }
    }
  }
  return out;
}

/** First open after the API client became app-wide: what this device kept
 *  per workspace — open tabs, folded folders — joins the home's slots (the
 *  home's own first; blank tabs and repeats dropped), so nothing a person
 *  had open or folded is lost. The other slots stay for an older build.
 *  `only`: join just that workspace's slots (a removed home's). */
export function mergeWorkspaceSlots(home: Id, only: Id | null = null): void {
  const merge = <T>(key: (wid: Id) => string, join: (into: T, from: T) => T, empty: T): void => {
    try {
      const prefix = key('');
      let into: T = safeJsonParse<T | null>(localStorage.getItem(key(home)), null) ?? empty;
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (!k?.startsWith(prefix) || k === key(home) || (only !== null && k !== key(only))) continue;
        try { into = join(into, safeJsonParse<T | null>(localStorage.getItem(k), null) ?? empty); }
        catch { /* One malformed legacy slot must not suppress later workspaces. */ }
      }
      // ApiPage distinguishes first launch from a persisted blank tab.
      if (into !== empty) localStorage.setItem(key(home), JSON.stringify(into));
    } catch { /* unavailable / corrupt: the home's own slot stays */ }
  };
  merge<Partial<PersistedTabs>>(tabsKey, (into, from) => {
    // The destination can still contain its pre-upgrade copy. The previous
    // home is the current editor snapshot, including its active selection.
    const migrated = only && Array.isArray(from.tabs) && from.tabs.length;
    if (migrated) [into, from] = [from, into];
    const tabs = into.tabs ?? [];
    const seen = new Set(tabs.flatMap((t) => [t.tabId, t.requestId].filter(Boolean)));
    const fresh = (from.tabs ?? []).filter((t) => {
      const draft = sanitizeDraft(t);
      if (!draft || seen.has(draft.tabId) || (draft.requestId && seen.has(draft.requestId))) return false;
      return draft.requestId || hasDraftInput(draft);
    });
    return fresh.length ? { tabs: [...tabs, ...fresh], active: into.active ?? 0 } : into;
  }, { tabs: [], active: 0 });
  merge<Record<string, boolean>>(foldsKey, (into, from) => ({ ...from, ...into }), {});
}
