import { safeJsonParse } from '../../../lib/safeJson.ts';
// Kept state of the CI/CD page's Jenkins console (DESIGN §6 rows "Page" and
// "Other tabs"), per connection and per window: the job, build, stage and tab,
// the jobs filter, which groups and folders are open, the jobs list's scroll
// position, the History tab's search / filter / scroll / row, the other tabs'
// scroll, the phone's level, and the window's recent jobs. Held in memory for
// an instant return (the console paints from it before any request) and saved
// to localStorage (debounced, flushed when the page hides) so a reload or a
// restart lands in the same place. Entries untouched for 30 days are dropped.
import { lsGet, lsRemove, lsSet } from '../../../lib/storage.ts';
import { winKey } from '../../../lib/win.ts';

/** The build page's tabs; a registered extra tab adds its own id. */
export type JenkinsBuildTab = 'log' | 'tests' | 'artefacts' | 'changes' | 'environments' | 'history';

/** The jobs pane's groups (DESIGN §3). */
export type JobGroup = 'waiting' | 'pinned' | 'recent' | 'all';

/** History's result filter (the same words as the build picker's). */
export type HistoryResult = 'all' | 'success' | 'failure' | 'running' | 'aborted';

export interface RecentJob {
  job: string;
  /** The build last opened there, its result and when (shown without a request). */
  number: number | null;
  result: string | null;
  building: boolean;
  at: number;
}

export interface HistoryViewState {
  search: string;
  result: HistoryResult;
  scroll: number;
  selected: number | null;
}

export interface JenkinsControllerViewState {
  job: string | null;
  number: number | null;
  /** Selected stage id (`null` = Whole log explicitly picked, `undefined` = default landing). */
  stageId: string | null | undefined;
  tab: JenkinsBuildTab;
  filter: string;
  collapsed: JobGroup[];
  /** Open folders of the All jobs tree. */
  open: string[];
  listScroll: number;
  /** Phone: the build level is shown (else the jobs list). */
  phoneBuild: boolean;
  recents: RecentJob[];
  history: HistoryViewState;
  /** Scroll of the Tests, Artefacts and Changes tabs. */
  tabScroll: Partial<Record<JenkinsBuildTab, number>>;
  /** Find builds: the last query and whether it searched every connection. */
  find: { q: string; all: boolean };
  /** Last change, epoch ms (entries older than MAX_AGE_MS are dropped). */
  at: number;
}

export const RECENT_MAX = 8;
export const MAX_AGE_MS = 30 * 24 * 3600 * 1000;
const KEY = 'otto.ci.jenkins.view.v1';
const LANDING_KEY = 'otto.ci.landing';
const SAVE_MS = 300;

const fresh = (): JenkinsControllerViewState => ({
  job: null,
  number: null,
  stageId: undefined,
  tab: 'log',
  filter: '',
  collapsed: [],
  open: [],
  listScroll: 0,
  phoneBuild: false,
  recents: [],
  history: { search: '', result: 'all', scroll: 0, selected: null },
  tabScroll: {},
  find: { q: '', all: false },
  at: 0,
});

let byController: Map<string, JenkinsControllerViewState> | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function loaded(): Map<string, JenkinsControllerViewState> {
  if (byController) return byController;
  byController = new Map();
  try {
    const raw = safeJsonParse<Record<string, Partial<JenkinsControllerViewState>>>(lsGet(winKey(KEY)), {});
    const cutoff = Date.now() - MAX_AGE_MS;
    // The `hot` landing (0.7.13): a reload opens the latest failed or running
    // build, so the saved build is not restored (the rest of the view is).
    const place = getJenkinsLanding() === 'place' ? {} : { job: null, number: null, stageId: undefined };
    for (const [id, s] of Object.entries(raw)) {
      // JSON has no undefined: a saved stage of "default landing" comes back absent.
      if (s && typeof s === 'object' && (s.at ?? 0) >= cutoff) byController.set(id, { ...fresh(), ...s, history: { ...fresh().history, ...s.history }, ...place });
    }
  } catch {
    /* unreadable: start fresh */
  }
  return byController;
}

/** Write the in-memory state to disk now (also runs when the page hides). */
export function flushJenkinsViewState(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  if (byController) lsSet(winKey(KEY), JSON.stringify(Object.fromEntries(byController)));
}

export function getJenkinsViewState(controllerId: string): JenkinsControllerViewState | null {
  return loaded().get(controllerId) ?? null;
}

export function setJenkinsViewState(
  controllerId: string,
  patch: Partial<JenkinsControllerViewState>,
): JenkinsControllerViewState {
  const map = loaded();
  const next: JenkinsControllerViewState = { ...(map.get(controllerId) ?? fresh()), ...patch, at: Date.now() };
  map.set(controllerId, next);
  saveTimer ??= setTimeout(flushJenkinsViewState, SAVE_MS);
  return next;
}

/** Put `job` first in the window's recent jobs (at most RECENT_MAX). */
export function touchRecent(controllerId: string, r: Omit<RecentJob, 'at'>): RecentJob[] {
  const prev = getJenkinsViewState(controllerId)?.recents ?? [];
  const recents = [{ ...r, at: Date.now() }, ...prev.filter((x) => x.job !== r.job)].slice(0, RECENT_MAX);
  setJenkinsViewState(controllerId, { recents });
  return recents;
}

/** Where the page opens with no saved place: `place` = the first Waiting or
 *  Pinned job (the 0.7.13 default is kept as `hot`: the most recent failed or
 *  running build). A device setting, under the console's ⋯. */
export type JenkinsLanding = 'place' | 'hot';
export const getJenkinsLanding = (): JenkinsLanding => (lsGet(LANDING_KEY) === 'hot' ? 'hot' : 'place');
export const setJenkinsLanding = (v: JenkinsLanding): void => (v === 'hot' ? lsSet(LANDING_KEY, v) : lsRemove(LANDING_KEY));

/** Drop the memory (not the disk): a test's "reload". */
export function forgetJenkinsViewStateMemoryForTests(): void {
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = null;
  byController = null;
}

/** Forget everything, memory and disk (sign-out / another user). */
export function clearJenkinsViewState(): void {
  forgetJenkinsViewStateMemoryForTests();
  lsRemove(winKey(KEY));
}
export const resetJenkinsViewStateForTests = clearJenkinsViewState;

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', clearJenkinsViewState);
  window.addEventListener('pagehide', flushJenkinsViewState);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') flushJenkinsViewState();
  });
}
