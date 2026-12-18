import { safeJsonParse } from '../../../lib/safeJson.ts';
// Kept state of the CI/CD page's GitHub Actions console (DESIGN §6), per
// connection and per window: the open workflow, run, attempt and job, the
// run page's tab, the pane's filter, folded groups and opened repositories,
// the jobs opened to their steps, the History tab's filters, the list's and
// the tabs' scroll, the workflows opened lately (the Recent group) and the
// phone's level. Held in memory for an instant return and saved to
// localStorage (debounced, flushed when the page hides) so a reload or a
// restart lands in the same place. The same shape as argoViewState.ts.
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import { winKey } from '../../../lib/win';

export type GhaTab = 'log' | 'summary' | 'artefacts' | 'changes' | 'history';

/** What is open: a workflow of a repository, and one of its runs (null = its newest). */
export interface GhaSel {
  repo: string;
  workflow: number;
  run: number | null;
  /** null = the run's latest attempt. */
  attempt: number | null;
  /** The job whose log is shown (null = the landing rule picks one). */
  job: number | null;
}

export interface GhaHistoryFilter {
  status: string;
  branch: string;
  actor: string;
  event: string;
  q: string;
}

export interface GhaViewState {
  sel: GhaSel | null;
  tab: GhaTab;
  q: string;
  /** Folded pane groups ('waiting', 'pinned', 'recent', 'all'). */
  folded: string[];
  /** Repositories opened in the All group (their workflows are read when opened). */
  repos: string[];
  /** Graph nodes opened to their steps. */
  open: string[];
  history: GhaHistoryFilter;
  listScroll: number;
  tabScroll: Partial<Record<GhaTab, number>>;
  /** Workflows opened lately, newest first. */
  recent: { repo: string; workflow: number }[];
  /** Phone: the run level is shown (else the list). */
  phoneRun: boolean;
  at: number;
}

export const MAX_AGE_MS = 30 * 24 * 3600 * 1000;
export const RECENT_MAX = 8;
const KEY = 'otto.ci.gha.view.v1';
const SAVE_MS = 300;

export const NO_HISTORY_FILTER: GhaHistoryFilter = { status: '', branch: '', actor: '', event: '', q: '' };

const fresh = (): GhaViewState => ({
  sel: null,
  tab: 'log',
  q: '',
  folded: [],
  repos: [],
  open: [],
  history: { ...NO_HISTORY_FILTER },
  listScroll: 0,
  tabScroll: {},
  recent: [],
  phoneRun: false,
  at: 0,
});

let byConnection: Map<string, GhaViewState> | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function loaded(): Map<string, GhaViewState> {
  if (byConnection) return byConnection;
  byConnection = new Map();
  try {
    const raw = safeJsonParse<Record<string, Partial<GhaViewState>>>(lsGet(winKey(KEY)), {});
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
export function flushGhaViewState(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  if (byConnection) lsSet(winKey(KEY), JSON.stringify(Object.fromEntries(byConnection)));
}

export function getGhaViewState(connectionId: string): GhaViewState {
  return loaded().get(connectionId) ?? fresh();
}

export function setGhaViewState(connectionId: string, patch: Partial<GhaViewState>): GhaViewState {
  const next: GhaViewState = { ...getGhaViewState(connectionId), ...patch, at: Date.now() };
  loaded().set(connectionId, next);
  saveTimer ??= setTimeout(flushGhaViewState, SAVE_MS);
  return next;
}

/** Open a workflow (and a run of it): it heads the Recent group; another run starts its tabs at the top. */
export function selectGha(connectionId: string, sel: GhaSel): GhaViewState {
  const prev = getGhaViewState(connectionId);
  const recent = [{ repo: sel.repo, workflow: sel.workflow }, ...prev.recent.filter((r) => r.repo !== sel.repo || r.workflow !== sel.workflow)].slice(0, RECENT_MAX);
  const sameRun = prev.sel?.repo === sel.repo && prev.sel.run === sel.run && prev.sel.workflow === sel.workflow;
  return setGhaViewState(connectionId, sameRun ? { sel, recent } : { sel, recent, tabScroll: {}, open: [] });
}

/** Drop the memory (not the disk): a test's "reload". */
export function forgetGhaViewStateMemoryForTests(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  byConnection = null;
}

/** Forget everything, memory and disk (sign-out / another user). */
export function clearGhaViewState(): void {
  forgetGhaViewStateMemoryForTests();
  lsRemove(winKey(KEY));
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', clearGhaViewState);
  window.addEventListener('pagehide', flushGhaViewState);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') flushGhaViewState();
  });
}
