import { getCollator } from '../../../lib/intlCache.ts';
import { safeJsonParse } from '../../../lib/safeJson.ts';
// What follows you back to a project (review I3-08 / I3-17): the tree's expanded
// folders, the agent thread and draft, the applied-proposal guards. One entry per
// project, keyed by `ideTargetKey`, least-recently-used out after MAX_PROJECTS.
//
// Two tiers on purpose:
// - `durable` (localStorage, survives a reload): folder paths and a thread id —
//   nothing a person typed and nothing from a file.
// - `volatile` (this page only): the composer draft and the applied-proposal Undo
//   maps. A draft can hold anything and Undo holds file contents; neither is written
//   to disk.
//
// Participants (the agent state, the tree) register save/restore once; the target
// switch (`resetTargetLifecycleState`) calls `leaveProject` before it clears the
// store and `enterProject` after, so no participant imports the store.

import { lsGet, lsSet } from '../../../lib/storage';

export const IDE_PROJECT_MEMORY_KEY = 'otto.ide.projectMemory';
export const MAX_PROJECTS = 12;
export const MAX_EXPANDED_DIRS = 200;

export interface IdeProjectDurableMemory {
  expanded?: string[];
  /** Project roots explicitly expanded by the user (roots default to collapsed). */
  expandedRoots?: string[];
  /** The tree's scroll offset (px). */
  scroll?: number;
  agentSessionId?: string | null;
  at: number;
}

export interface IdeProjectMemoryParticipant {
  /** Called with the project being left, before the store is reset. */
  save(key: string): void;
  /** Called with the project being entered, after the store is reset. */
  restore(key: string): void;
}

type DurableMap = Record<string, IdeProjectDurableMemory>;

function readDurable(): DurableMap {
  try {
    const parsed: unknown = safeJsonParse<unknown>(lsGet(IDE_PROJECT_MEMORY_KEY), null);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? (parsed as DurableMap) : {};
  } catch {
    return {};
  }
}

function writeDurable(map: DurableMap): void {
  try {
    lsSet(IDE_PROJECT_MEMORY_KEY, JSON.stringify(map));
  } catch { /* quota or blocked storage: memory is a convenience */ }
}

/** Keep the MAX most recent entries (by `at`). Pure: exported for tests. */
export function pruneLru<T extends { at: number }>(map: Record<string, T>, max = MAX_PROJECTS): Record<string, T> {
  const keys = Object.keys(map);
  if (keys.length <= max) return map;
  const keep = keys.sort((a, b) => (map[b].at ?? 0) - (map[a].at ?? 0)).slice(0, max);
  const out: Record<string, T> = {};
  for (const k of keep) out[k] = map[k];
  return out;
}

let clock = 0;
/** Monotonic stamp: two writes in the same millisecond still order. */
function stamp(): number {
  clock = Math.max(clock + 1, Date.now());
  return clock;
}

export function rememberDurable(key: string, patch: Partial<Omit<IdeProjectDurableMemory, 'at'>>): void {
  if (!key) return;
  const map = readDurable();
  const next: IdeProjectDurableMemory = { ...(map[key] ?? {}), ...patch, at: stamp() };
  if (next.expanded) next.expanded = next.expanded.slice(0, MAX_EXPANDED_DIRS);
  map[key] = next;
  writeDurable(pruneLru(map));
}

export function recallDurable(key: string): IdeProjectDurableMemory | null {
  if (!key) return null;
  const entry = readDurable()[key];
  return entry && typeof entry === 'object' ? entry : null;
}

/** The memory key of a target — the same spelling as `ideTargetKey` (kept here so this
 *  leaf module imports nothing from the store). */
export function memoryKeyOf(t: { kind?: string; root?: string; connection_id?: string | null } | null | undefined): string {
  return t?.root ? `${t.kind}:${t.connection_id ?? ''}:${t.root}` : '';
}

// ── volatile tier ───────────────────────────────────────────────────────────

const volatile = new Map<string, { at: number; values: Record<string, unknown> }>();

export function stashVolatile(key: string, name: string, value: unknown): void {
  if (!key) return;
  const cur = volatile.get(key) ?? { at: 0, values: {} };
  cur.values[name] = value;
  cur.at = stamp();
  volatile.set(key, cur);
  if (volatile.size > MAX_PROJECTS) {
    let oldestKey: string | undefined;
    let oldestAt = Infinity;
    for (const [k, v] of volatile) {
      if (v.at < oldestAt) { oldestAt = v.at; oldestKey = k; }
    }
    if (oldestKey !== undefined) volatile.delete(oldestKey);
  }
}

export function recallVolatile<T>(key: string, name: string): T | undefined {
  return volatile.get(key)?.values[name] as T | undefined;
}

// ── participants ────────────────────────────────────────────────────────────

const participants = new Map<string, IdeProjectMemoryParticipant>();

/** Register (or replace) one participant by name. */
export function registerProjectMemoryParticipant(name: string, p: IdeProjectMemoryParticipant): void {
  participants.set(name, p);
}

export function leaveProject(key: string): void {
  if (!key) return;
  for (const p of participants.values()) {
    try { p.save(key); } catch { /* one participant never blocks a switch */ }
  }
}

export function enterProject(key: string): void {
  if (!key) return;
  for (const p of participants.values()) {
    try { p.restore(key); } catch { /* idem */ }
  }
}

/** Test seam. */
export function resetProjectMemoryForTests(): void {
  volatile.clear();
  participants.clear();
  clock = 0;
}

// ── tree expansion (pure helpers; the slice wires them) ─────────────────────

const MEM_COLLATOR = getCollator();

function countSlashes(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) if (s.charCodeAt(i) === 47) n++;
  return n;
}

/** The expanded folders worth keeping: open, inside one of the project's roots, not a
 *  root itself (roots get their own default), parents before children, capped. */
export function expandedToRemember(expandedDirs: Record<string, boolean>, roots: readonly string[]): string[] {
  const rootSet = new Set(roots);
  const rootPrefixes = roots.map((r) => (r.endsWith('/') ? r : `${r}/`));
  const inProject = (p: string): boolean => {
    for (let i = 0; i < roots.length; i++) {
      if (p === roots[i] || p.startsWith(rootPrefixes[i])) return true;
    }
    return false;
  };
  const keys = Object.keys(expandedDirs);
  const scored: { path: string; depth: number }[] = [];
  for (let i = 0; i < keys.length; i++) {
    const p = keys[i];
    if (expandedDirs[p] && !rootSet.has(p) && inProject(p)) {
      scored.push({ path: p, depth: countSlashes(p) });
    }
  }
  scored.sort((a, b) => a.depth - b.depth || MEM_COLLATOR.compare(a.path, b.path));
  const len = Math.min(scored.length, MAX_EXPANDED_DIRS);
  const out = new Array<string>(len);
  for (let i = 0; i < len; i++) out[i] = scored[i].path;
  return out;
}

/** Project roots currently expanded (roots default to collapsed, so remembering only
 *  explicitly open roots keeps collapsed roots collapsed across switches and reloads). */
export function expandedRootsToRemember(expandedDirs: Record<string, boolean>, roots: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (let i = 0; i < roots.length; i++) {
    const r = roots[i];
    if (r && !seen.has(r) && expandedDirs[r] === true) {
      seen.add(r);
      out.push(r);
    }
  }
  return out;
}
