// The two moments of a project switch, called by `resetTargetLifecycleState`:
// `leaveIdeTarget` before the store is cleared (remember the tree, park a live run,
// let participants save) and `enterIdeTarget` after (record it in recents, restore
// the tree, let participants restore, re-adopt a parked run). See
// `ideProjectMemory.ts`, `ideParkedRuns.ts` and `../shell/ideProjectRecents.svelte.ts`.

import { ideProjectRecents, sameRootKey } from '../shell/ideProjectRecents.svelte';
import { ideProjectHealth } from './ideProjectHealth.svelte';
import { ideWindowTitle } from './ideWindowTitle.svelte';
import { adoptParkedRun, parkRun, resumeParkedRunWatch, setParkedRunCurrentKey, type RunHost } from './ideParkedRuns';
import { enterProject, expandedRootsToRemember, expandedToRemember, leaveProject, recallDurable, recallVolatile, rememberDurable, stashVolatile } from './ideProjectMemory';
import { ideBasename, ideTargetKey, type IdeFsEntry, type IdeNamedProject } from './ideTypes';

export interface ProjectSwitchHost extends RunHost {
  readonly projectRoots: readonly { path: string }[];
  readonly activeProjectId?: string | null;
  expandedDirs: Record<string, boolean>;
  treeRootEntries: IdeFsEntry[];
  childrenByDir: Record<string, IdeFsEntry[]>;
  loadTree(dirPath?: string): Promise<void>;
}

/** The tree's scroll offset: `top` follows the tree as it scrolls; `pending` is the offset
 *  the tree goes back to once its rows are there (a project entered, the tree remounted). */
export const treeScroll: { top: number; pending: number | null } = { top: 0, pending: null };

interface HeldTree { root: IdeFsEntry[]; children: Record<string, IdeFsEntry[]> }

type WithNamed = { namedProjects?: readonly IdeNamedProject[] };

function namedFor(host: ProjectSwitchHost, root: string): IdeNamedProject | null {
  const k = sameRootKey(root);
  return (host as WithNamed).namedProjects?.find((p) => sameRootKey(p.primary_root) === k) ?? null;
}

/** The project's name for a toast: the named project, `host:folder` for SSH, else the folder. */
export function projectLabelFor(host: ProjectSwitchHost): string {
  const t = host.target;
  if (t.kind === 'ssh') return `${t.connection_name || 'SSH'}:${ideBasename(t.root)}`;
  return namedFor(host, t.root)?.name || ideBasename(t.root) || t.root;
}

/** Pure: the remembered folders that can be shown — each one's parent is a root or is
 *  itself kept (a folder under a collapsed parent is not worth a request). */
export function reachableExpanded(saved: readonly string[], roots: readonly string[]): string[] {
  const rootSet = new Set(roots);
  const kept = new Set<string>();
  const sorted = [...saved].sort((a, b) => a.split('/').length - b.split('/').length);
  for (const p of sorted) {
    const parent = p.slice(0, p.lastIndexOf('/')) || '/';
    if (rootSet.has(parent) || kept.has(parent)) kept.add(p);
  }
  return sorted.filter((p) => kept.has(p));
}

let lastHost: ProjectSwitchHost | null = null;
let lastEntered: { targetKey: string; treeKey: string } | null = null;

/** Durable memory key for tree expansion/scroll: scoped by named project ID when active so a
 *  newly created multi-repo project starts collapsed even if its primary folder was expanded standalone. */
export function treeMemoryKey(host: ProjectSwitchHost, targetKey?: string): string {
  const base = targetKey ?? (host.target.root ? ideTargetKey(host.target) : '');
  if (!base) return '';
  return host.activeProjectId ? `proj:${host.activeProjectId}:${base}` : base;
}

/** Persist the active project's expanded roots, subfolders, and scroll offset to durable memory. */
export function saveIdeTreeMemory(host: ProjectSwitchHost, key?: string): void {
  const base = host.target.root ? ideTargetKey(host.target) : '';
  const k = key ?? (base ? (lastEntered && lastEntered.targetKey === base ? lastEntered.treeKey : treeMemoryKey(host, base)) : '');
  if (!k) return;
  const roots = host.projectRoots.map((r) => r.path);
  rememberDurable(k, {
    expanded: expandedToRemember(host.expandedDirs, roots),
    expandedRoots: expandedRootsToRemember(host.expandedDirs, roots),
    scroll: treeScroll.top,
  });
}

export function leaveIdeTarget(host: ProjectSwitchHost): void {
  const t = host.target;
  if (!t.root) return;
  const key = ideTargetKey(t);
  const tKey = lastEntered && lastEntered.targetKey === key ? lastEntered.treeKey : treeMemoryKey(host, key);
  saveIdeTreeMemory(host, tKey);
  lastEntered = null;
  // This page keeps the listings: coming back paints them at once, then the root load revalidates.
  stashVolatile(tKey, 'tree', { root: host.treeRootEntries, children: host.childrenByDir } satisfies HeldTree);
  parkRun(host, key, projectLabelFor(host), {
    kind: t.kind, root: t.root, connection_id: t.connection_id ?? null, connection_name: t.connection_name ?? null,
    workspace_id: t.workspace_id ?? null, project_id: namedFor(host, t.root)?.id ?? null,
  });
  leaveProject(key);
}

export function enterIdeTarget(host: ProjectSwitchHost): void {
  ideProjectHealth.clear();
  lastHost = host;
  const t = host.target;
  ideWindowTitle.project = t.root ? projectLabelFor(host) : '';
  if (!t.root) {
    lastEntered = null;
    return;
  }
  const key = ideTargetKey(t);
  const tKey = treeMemoryKey(host, key);
  lastEntered = { targetKey: key, treeKey: tKey };
  ideProjectRecents.record(t);
  const roots = host.projectRoots.map((r) => r.path);
  const memory = recallDurable(tKey);
  const next: Record<string, boolean> = { ...host.expandedDirs };
  let changed = false;
  let openRoots: string[];
  if (memory && Array.isArray(memory.expandedRoots)) {
    const openRootSet = new Set(memory.expandedRoots);
    for (let i = 0; i < roots.length; i++) {
      const r = roots[i];
      const want = openRootSet.has(r);
      if (next[r] !== want) {
        next[r] = want;
        changed = true;
      }
    }
    openRoots = roots.filter((r) => openRootSet.has(r));
  } else {
    // Fresh project (no durable root memory yet): keep only roots already open on `host.expandedDirs`.
    openRoots = roots.filter((r) => next[r] === true);
  }
  // The root load lists these with it (one request); attached roots' as they come on screen.
  // Only restore subfolders whose owning root is actually expanded.
  const restore = reachableExpanded(memory?.expanded ?? [], openRoots);
  if (restore.length > 0) {
    for (let i = 0; i < restore.length; i++) {
      const p = restore[i];
      if (!next[p]) {
        next[p] = true;
        changed = true;
      }
    }
  }
  for (let i = 0; i < roots.length; i++) {
    const r = roots[i];
    if (!next[r]) {
      const prefix = r.endsWith('/') ? r : `${r}/`;
      for (const d of Object.keys(next)) {
        if (d.startsWith(prefix)) {
          delete next[d];
          changed = true;
        }
      }
    }
  }
  if (changed) host.expandedDirs = next;
  const held = recallVolatile<HeldTree>(tKey, 'tree');
  if (held) {
    host.treeRootEntries = held.root;
    host.childrenByDir = held.children;
  }
  treeScroll.pending = memory?.scroll ?? 0;
  enterProject(key);
  void adoptParkedRun(host, key).finally(() => resumeParkedRunWatch());
}

setParkedRunCurrentKey(() => (lastHost?.target.root ? ideTargetKey(lastHost.target) : ''));

// A reload keeps the tree and a live run of the project on screen (sessionStorage).
if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', () => {
    const host = lastHost;
    if (!host?.target.root) return;
    const key = ideTargetKey(host.target);
    saveIdeTreeMemory(host);
    parkRun(host, key, projectLabelFor(host), {
      kind: host.target.kind, root: host.target.root, connection_id: host.target.connection_id ?? null,
      connection_name: host.target.connection_name ?? null, workspace_id: host.target.workspace_id ?? null,
      project_id: namedFor(host, host.target.root)?.id ?? null,
    });
  });
}
