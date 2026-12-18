import { safeJsonParse } from '../../../lib/safeJson.ts';
// Kept state of the CI/CD page's Argo CD console (DESIGN §6 row "Argo CD"),
// per connection and per window: the selected application, its tab, the list
// filter and chip, the folded project groups, the folded nodes of each
// application's resource tree, the list's and the tabs' scroll, the Logs
// tab's pod and the phone's level. Held in memory for an instant return and
// saved to localStorage (debounced, flushed when the page hides) so a reload
// or a restart lands in the same place. Entries untouched for 30 days are
// dropped. The same shape as the Jenkins console's jenkinsViewState.ts.
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import { winKey } from '../../../lib/win';
import type { AppChip } from './argoModel';

export type ArgoTab = 'resources' | 'history' | 'diff' | 'events' | 'logs' | 'manifest';

export interface ArgoViewState {
  /** The selected application (argoModel `appKey`). */
  app: string | null;
  tab: ArgoTab;
  q: string;
  chip: AppChip;
  /** Folded project groups of the list. */
  folded: string[];
  /** Per application (`appKey`): the folded resource-tree nodes (uids). */
  closed: Record<string, string[]>;
  listScroll: number;
  /** Scroll of each tab of the selected application. */
  tabScroll: Partial<Record<ArgoTab, number>>;
  /** The Logs tab's pod (`namespace/name`). */
  logPod: string | null;
  /** Phone: the application level is shown (else the list). */
  phoneApp: boolean;
  /** Last change, epoch ms. */
  at: number;
}

export const MAX_AGE_MS = 30 * 24 * 3600 * 1000;
/** Applications whose folded tree nodes are kept (the most recent). */
export const CLOSED_APPS_MAX = 30;
const KEY = 'otto.ci.argocd.view.v1';
const SAVE_MS = 300;

const fresh = (): ArgoViewState => ({
  app: null,
  tab: 'resources',
  q: '',
  chip: 'all',
  folded: [],
  closed: {},
  listScroll: 0,
  tabScroll: {},
  logPod: null,
  phoneApp: false,
  at: 0,
});

let byConnection: Map<string, ArgoViewState> | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function loaded(): Map<string, ArgoViewState> {
  if (byConnection) return byConnection;
  byConnection = new Map();
  try {
    const raw = safeJsonParse<Record<string, Partial<ArgoViewState>>>(lsGet(winKey(KEY)), {});
    const cutoff = Date.now() - MAX_AGE_MS;
    for (const [id, s] of Object.entries(raw)) {
      if (s && typeof s === 'object' && (s.at ?? 0) >= cutoff) byConnection.set(id, { ...fresh(), ...s });
    }
  } catch {
    /* unreadable: start fresh */
  }
  return byConnection;
}

/** Write the in-memory state to disk now (also runs when the page hides). */
export function flushArgoViewState(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  if (byConnection) lsSet(winKey(KEY), JSON.stringify(Object.fromEntries(byConnection)));
}

export function getArgoViewState(connectionId: string): ArgoViewState {
  return loaded().get(connectionId) ?? fresh();
}

export function setArgoViewState(connectionId: string, patch: Partial<ArgoViewState>): ArgoViewState {
  const map = loaded();
  const next: ArgoViewState = { ...getArgoViewState(connectionId), ...patch, at: Date.now() };
  map.set(connectionId, next);
  saveTimer ??= setTimeout(flushArgoViewState, SAVE_MS);
  return next;
}

/** Fold or unfold one tree node of `app`; returns that application's folded uids. */
export function toggleTreeNode(connectionId: string, app: string, uid: string): string[] {
  const { closed } = getArgoViewState(connectionId);
  const prev = closed[app] ?? [];
  const next = prev.includes(uid) ? prev.filter((u) => u !== uid) : [...prev, uid];
  // Re-inserted last: the object's key order is the recency the cap drops by.
  const rest = Object.entries(closed).filter(([k]) => k !== app);
  setArgoViewState(connectionId, { closed: Object.fromEntries([...rest.slice(-(CLOSED_APPS_MAX - 1)), [app, next]]) });
  return next;
}

/** Open another application: its tab stays, the tabs' scroll starts at the top. */
export function selectArgoApp(connectionId: string, app: string): ArgoViewState {
  const prev = getArgoViewState(connectionId);
  return setArgoViewState(connectionId, prev.app === app ? { app } : { app, tabScroll: {}, logPod: null });
}

/** Drop the memory (not the disk): a test's "reload". */
export function forgetArgoViewStateMemoryForTests(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  byConnection = null;
}

/** Forget everything, memory and disk (sign-out / another user). */
export function clearArgoViewState(): void {
  forgetArgoViewStateMemoryForTests();
  lsRemove(winKey(KEY));
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', clearArgoViewState);
  window.addEventListener('pagehide', flushArgoViewState);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') flushArgoViewState();
  });
}
