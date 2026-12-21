// Kept state of the build log view (design §6, row "Build"), per build:
// Structured / Raw, which stages and blocks the person opened or closed, the
// scroll position as a line anchor (it survives new lines arriving), the find
// text and current hit, the active filters and the timestamps mode. Held in
// memory for an instant return, written to localStorage (debounced, and on
// pagehide) so a reload or a restart comes back to the same place. Entries
// are dropped by age and count. Plain TypeScript (no runes): the log view
// copies what it needs into its own state and patches here on change.

import { safeJsonClone, safeJsonParseObject } from '../../../../lib/safeJson.ts';
export type LogMode = 'structured' | 'raw';
export type TimeMode = 'clock' | 'elapsed' | 'off';

export interface LogFilters {
  errors: boolean;
  warnings: boolean;
  /** One stage id, or null for all. */
  stage: string | null;
  /** One block kind, or null for all. */
  kind: string | null;
  /** "Only lines containing…" (empty = off). */
  contains: string;
}

/** The first visible row: a log line number (0-based, of the whole log) and
 *  how many px of that row were scrolled past. */
export interface LogAnchor {
  line: number;
  offset: number;
}

export interface LogViewState {
  mode: LogMode;
  /** 'default' = the §4.2 open rules; 'open' / 'closed' after Expand / Collapse all. */
  all: 'default' | 'open' | 'closed';
  /** Stage and block ids the person folded (false) or unfolded (true). */
  folds: Record<string, boolean>;
  /** null = never scrolled: the landing rules apply (first error, or follow). */
  anchor: LogAnchor | null;
  find: { text: string; matchCase: boolean; hit: number };
  filters: LogFilters;
  /** null = the device default (clock time; off on a phone). */
  time: TimeMode | null;
  /** Follow the end while the build runs. */
  follow: boolean;
  /** Last touched (ms since epoch), for dropping old entries. */
  at: number;
}

/** View options that are the person's taste, not one build's. */
export interface LogPrefs {
  /** null = the device default (wrap on a phone). */
  wrap: boolean | null;
  /** Show the `[Pipeline] …` step lines. */
  steps: boolean;
}

export const LOG_VIEW_KEY = 'otto_ci_logview_v1';
export const MAX_BUILDS = 150;
export const MAX_AGE_MS = 30 * 24 * 3600 * 1000;
const WRITE_MS = 300;

export const NO_FILTERS: LogFilters = { errors: false, warnings: false, stage: null, kind: null, contains: '' };

export function defaultLogView(): LogViewState {
  return {
    mode: 'structured',
    all: 'default',
    folds: {},
    anchor: null,
    find: { text: '', matchCase: false, hit: 0 },
    filters: { ...NO_FILTERS },
    time: null,
    follow: true,
    at: 0,
  };
}

export function logViewKey(controller: string, job: string, number: number): string {
  return `${controller}|${job}|${number}`;
}

/** Attempt- and revision-scoped log view key so rerunning a matrix entry keeps
 *  every attempt's log state isolated (OT-25.09). */
export function attemptLogViewKey(
  provider: 'github_actions' | 'jenkins',
  connectionId: string,
  repoOrJob: string,
  runId: string | number,
  attempt: number,
  matrixJobId: string | number,
  revision?: string | null,
): string {
  const rev = revision?.trim().slice(0, 12) || 'norev';
  return `${provider}|${connectionId}|${repoOrJob}|${runId}|a${attempt}|${matrixJobId}|${rev}`;
}

let builds: Map<string, LogViewState> | null = null;
let prefs: LogPrefs = { wrap: null, steps: false };
let timer: ReturnType<typeof setTimeout> | null = null;

function storage(): Storage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

/** Keep the known fields of a stored entry, with their types; anything else is the default. */
function repair(raw: unknown): LogViewState | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Partial<LogViewState>;
  const d = defaultLogView();
  const str = (v: unknown, dv: string) => (typeof v === 'string' ? v : dv);
  const f = (r.filters ?? {}) as Partial<LogFilters>;
  const folds: Record<string, boolean> = {};
  if (r.folds && typeof r.folds === 'object') for (const [k, v] of Object.entries(r.folds)) if (typeof v === 'boolean') folds[k] = v;
  const a = r.anchor;
  return {
    mode: r.mode === 'raw' ? 'raw' : 'structured',
    all: r.all === 'open' || r.all === 'closed' ? r.all : 'default',
    folds,
    anchor: a && Number.isFinite(a.line) && a.line >= 0 ? { line: a.line, offset: Number.isFinite(a.offset) ? Math.max(0, a.offset) : 0 } : null,
    find: {
      text: str(r.find?.text, ''),
      matchCase: r.find?.matchCase === true,
      hit: Number.isInteger(r.find?.hit) && r.find!.hit >= 0 ? r.find!.hit : 0,
    },
    filters: {
      errors: f.errors === true,
      warnings: f.warnings === true,
      stage: typeof f.stage === 'string' ? f.stage : null,
      kind: typeof f.kind === 'string' ? f.kind : null,
      contains: str(f.contains, ''),
    },
    time: r.time === 'clock' || r.time === 'elapsed' || r.time === 'off' ? r.time : d.time,
    follow: r.follow !== false,
    at: Number.isFinite(r.at) ? (r.at as number) : 0,
  };
}

function load(): Map<string, LogViewState> {
  if (builds) return builds;
  builds = new Map();
  const s = storage();
  if (!s) return builds;
  try {
    const raw = safeJsonParseObject<{ builds?: Record<string, unknown>; prefs?: Partial<LogPrefs> }>(s.getItem(LOG_VIEW_KEY), {});
    for (const [k, v] of Object.entries(raw?.builds ?? {})) {
      const st = repair(v);
      if (st) builds.set(k, st);
    }
    const p = raw?.prefs;
    prefs = { wrap: typeof p?.wrap === 'boolean' ? p.wrap : null, steps: p?.steps === true };
  } catch {
    // A broken entry is the same as none.
  }
  return builds;
}

/** Drop entries past the age limit, then the oldest past the count limit. */
export function prune(map: Map<string, LogViewState>, now: number): void {
  for (const [k, v] of map) if (now - v.at > MAX_AGE_MS) map.delete(k);
  if (map.size <= MAX_BUILDS) return;
  const old = [...map].sort((a, b) => a[1].at - b[1].at).slice(0, map.size - MAX_BUILDS);
  for (const [k] of old) map.delete(k);
}

/** Write now (pagehide, tests). */
export function flushLogView(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  const s = storage();
  if (!s || !builds) return;
  prune(builds, Date.now());
  try {
    s.setItem(LOG_VIEW_KEY, JSON.stringify({ builds: Object.fromEntries(builds), prefs }));
  } catch {
    // Storage full or blocked: the in-memory copy still serves this window.
  }
}

function schedule(): void {
  if (timer) return;
  timer = setTimeout(flushLogView, WRITE_MS);
}

/** The kept state of one build (a fresh copy; the default when none). */
export function getLogView(key: string): LogViewState {
  const st = load().get(key);
  return st ? clone(st) : defaultLogView();
}

export function hasLogView(key: string): boolean {
  return load().has(key);
}

export function patchLogView(key: string, patch: Partial<LogViewState>): LogViewState {
  const map = load();
  const next: LogViewState = { ...(map.get(key) ?? defaultLogView()), ...clone(patch), at: Date.now() };
  map.delete(key);
  map.set(key, next);
  schedule();
  return clone(next);
}

/** A plain deep copy (also of a Svelte state proxy, which structuredClone refuses). */
function clone<T>(v: T): T {
  return safeJsonClone(v);
}

export function getLogPrefs(): LogPrefs {
  load();
  return { ...prefs };
}

export function setLogPrefs(patch: Partial<LogPrefs>): LogPrefs {
  load();
  prefs = { ...prefs, ...patch };
  schedule();
  return { ...prefs };
}

/** Tests: forget the in-memory copy (`keepStorage` = what a reload sees). */
export function resetLogViewForTests(keepStorage = false): void {
  if (timer) clearTimeout(timer);
  timer = null;
  builds = null;
  prefs = { wrap: null, steps: false };
  if (!keepStorage) storage()?.removeItem(LOG_VIEW_KEY);
}

if (typeof window !== 'undefined') window.addEventListener('pagehide', flushLogView);
