import { getCollator } from '../../../lib/intlCache.ts';
import { safeJsonParse } from '../../../lib/safeJson.ts';
// The IDE's Services list (JetBrains' Services tool window, two changes): every run
// configuration of the open project, the live ones (running, debugging, stopping) first,
// then alphabetical, case-insensitive; grouped by project folder. Pure functions plus the
// view state each project keeps (filter, selection, scroll, collapsed groups).

import { lsGet, lsSet } from '../../../lib/storage';
import type { IdeRunConfig, IdeRunState } from '../store/ideTypes';
import type { ServiceDebugSession } from './ideServiceDebug';

export type ServiceState = 'running' | 'debugging' | 'paused' | 'stopping' | 'exited' | 'stopped' | 'idle';

export interface ServiceRow {
  cfg: IdeRunConfig;
  /** The project folder (root path) the configuration lives in. */
  group: string;
  state: ServiceState;
  live: boolean;
  /** Its newest run (the live one first) the daemon still has. */
  run: IdeRunState | null;
  debug: ServiceDebugSession | null;
}

export const LIVE_GROUP = 'live';

export function serviceState(run: IdeRunState | null, debug: ServiceDebugSession | null): ServiceState {
  if (debug) return debug.stopping ? 'stopping' : debug.state === 'paused' ? 'paused' : 'debugging';
  if (run?.status === 'running') return run.stopping ? 'stopping' : 'running';
  if (run?.status === 'failed' || run?.status === 'passed') return 'exited';
  return run?.status === 'stopped' ? 'stopped' : 'idle';
}

export function stateLabel(row: Pick<ServiceRow, 'state' | 'run'>): string {
  switch (row.state) {
    case 'running': return 'Running';
    case 'debugging': return 'Debugging';
    case 'paused': return 'Paused';
    case 'stopping': return 'Stopping…';
    case 'stopped': return 'Stopped';
    case 'exited': return `Exited (${row.run?.exit_code ?? (row.run?.status === 'passed' ? 0 : 1)})`;
    default: return '';
  }
}

/** One row per configuration. `runs` newest first (`GET /ide/runs`). A run whose
 *  configuration is no longer listed (a detected one since saved) matches by name. */
export function serviceRows(
  configs: readonly IdeRunConfig[],
  runs: readonly IdeRunState[],
  debugs: readonly ServiceDebugSession[],
  groupOf: (cfg: IdeRunConfig) => string,
): ServiceRow[] {
  const ids = new Set(configs.map((c) => c.id));
  // Pre-index runs & debug sessions in O(R + D) so mapping C configs is O(C + R + D) instead of O(C * (R + D)).
  // Keep earliest running run + earliest overall run per key so id-matched & title-matched runs merge identically to `mine.find(running) ?? mine[0]`.
  type RunSlot = { first?: { r: IdeRunState; idx: number }; running?: { r: IdeRunState; idx: number } };
  const recordRun = (map: Map<string, RunSlot>, key: string, r: IdeRunState, idx: number): void => {
    let slot = map.get(key);
    if (!slot) { slot = {}; map.set(key, slot); }
    if (!slot.first) slot.first = { r, idx };
    if (!slot.running && r.status === 'running') slot.running = { r, idx };
  };
  const runByConfigId = new Map<string, RunSlot>();
  const runByTitle = new Map<string, RunSlot>();
  for (let i = 0; i < runs.length; i++) {
    const r = runs[i];
    if (r.config_id && ids.has(r.config_id)) recordRun(runByConfigId, r.config_id, r, i);
    else recordRun(runByTitle, r.title, r, i);
  }
  const pickRun = (a: RunSlot | undefined, b: RunSlot | undefined): IdeRunState | null => {
    const ar = a?.running, br = b?.running;
    if (ar && br) return ar.idx <= br.idx ? ar.r : br.r;
    if (ar) return ar.r;
    if (br) return br.r;
    const af = a?.first, bf = b?.first;
    if (af && bf) return af.idx <= bf.idx ? af.r : bf.r;
    return af?.r ?? bf?.r ?? null;
  };
  const debugByConfigId = new Map<string, ServiceDebugSession>();
  for (let i = 0; i < debugs.length; i++) {
    const d = debugs[i];
    if (d.configId && !debugByConfigId.has(d.configId)) debugByConfigId.set(d.configId, d);
  }
  return configs.map((cfg) => {
    const run = pickRun(runByConfigId.get(cfg.id), runByTitle.get(cfg.name));
    const debug = debugByConfigId.get(cfg.id) ?? null;
    const state = serviceState(run, debug);
    const live = state === 'running' || state === 'debugging' || state === 'paused' || state === 'stopping';
    return { cfg, group: groupOf(cfg), state, live, run, debug };
  });
}

const BASE_COLLATOR = getCollator(undefined, { sensitivity: 'base' });
const ID_COLLATOR = getCollator();
const serviceHaystackCache = new WeakMap<ServiceRow, { groupLabel: string; hay: string }>();

function serviceHaystack(r: ServiceRow, gLabel: string): string {
  const cached = serviceHaystackCache.get(r);
  if (cached && cached.groupLabel === gLabel) return cached.hay;
  const hay = `${r.cfg.name}\0${r.cfg.runner}\0${gLabel}`.toLowerCase();
  serviceHaystackCache.set(r, { groupLabel: gLabel, hay });
  return hay;
}

const byName = (a: ServiceRow, b: ServiceRow): number =>
  BASE_COLLATOR.compare(a.cfg.name, b.cfg.name) || ID_COLLATOR.compare(a.cfg.id, b.cfg.id);

/** Running and debugging first, then alphabetical (case-insensitive). */
export function sortServices(rows: readonly ServiceRow[]): ServiceRow[] {
  return [...rows].sort((a, b) => Number(b.live) - Number(a.live) || byName(a, b));
}

export type ServiceItem =
  | { kind: 'group'; id: string; label: string; count: number; collapsed: boolean }
  | { kind: 'row'; row: ServiceRow; name: string };

/** What the list renders: a "Running" group with every live service, then one group
 *  per project folder (alphabetical), the filter applied (name, kind or folder). */
export function serviceItems(
  rows: readonly ServiceRow[],
  filter: string,
  collapsed: readonly string[],
  groupLabel: (group: string) => string,
): ServiceItem[] {
  const q = filter.trim().toLowerCase();
  const shown = q
    ? rows.filter((r) => serviceHaystack(r, groupLabel(r.group)).includes(q))
    : rows;
  const groups = new Map<string, ServiceRow[]>();
  for (const r of sortServices(shown)) {
    const g = r.live ? LIVE_GROUP : r.group;
    let bucket = groups.get(g);
    if (!bucket) { bucket = []; groups.set(g, bucket); }
    bucket.push(r);
  }
  const label = (g: string): string => (g === LIVE_GROUP ? 'Running' : groupLabel(g));
  const order = [...groups.keys()].sort((a, b) =>
    Number(b === LIVE_GROUP) - Number(a === LIVE_GROUP) || BASE_COLLATOR.compare(label(a), label(b)));
  const collapsedSet = new Set(collapsed);
  const out: ServiceItem[] = [];
  for (const g of order) {
    const list = groups.get(g) ?? [];
    const isCollapsed = collapsedSet.has(g);
    out.push({ kind: 'group', id: g, label: label(g), count: list.length, collapsed: isCollapsed });
    // Inside its own folder's group the "[folder] " prefix of a detected name says nothing.
    const prefix = g === LIVE_GROUP ? null : `[${label(g)}] `;
    if (!isCollapsed) for (const row of list) out.push({ kind: 'row', row, name: prefix && row.cfg.name.startsWith(prefix) ? row.cfg.name.slice(prefix.length) : row.cfg.name });
  }
  return out;
}

export interface ServicesView {
  filter: string;
  /** The selected configuration id. */
  selected: string | null;
  scrollTop: number;
  collapsed: string[];
}

export const SERVICES_VIEW_KEY = 'otto.ide.services.view';
const MAX_VIEWS = 40;

function readViews(): Record<string, ServicesView> {
  try {
    const raw: unknown = safeJsonParse<unknown>(lsGet(SERVICES_VIEW_KEY), {});
    return raw && typeof raw === 'object' ? (raw as Record<string, ServicesView>) : {};
  } catch {
    return {};
  }
}

/** The view a project left the list in (survives a reload and a restart). */
export function loadServicesView(projectKey: string): ServicesView {
  const v = readViews()[projectKey];
  return {
    filter: typeof v?.filter === 'string' ? v.filter : '',
    selected: typeof v?.selected === 'string' ? v.selected : null,
    scrollTop: Number.isFinite(v?.scrollTop) ? Math.max(0, v.scrollTop) : 0,
    collapsed: Array.isArray(v?.collapsed) ? v.collapsed.filter((x) => typeof x === 'string') : [],
  };
}

/** Kept per project; the most recently used `MAX_VIEWS` projects only. */
export function saveServicesView(projectKey: string, view: ServicesView): void {
  const views = readViews();
  delete views[projectKey];
  const kept = Object.entries(views).slice(-(MAX_VIEWS - 1));
  lsSet(SERVICES_VIEW_KEY, JSON.stringify(Object.fromEntries([...kept, [projectKey, view]])));
}
