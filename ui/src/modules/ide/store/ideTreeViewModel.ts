// Pure view-model helpers for the GoLand-compact IDE Project Tree (`IdeProjectTree.svelte`):
// row height constants, home-shortened root path hints, flattened node building (with all
// project roots defaulting to collapsed), single-pass nav/index projection, and git metadata.

import { shortenHomePath } from '../../../lib/homePath';
import {
  ideTreeDirIsDirty,
  ideTreeGitLetter,
  type IdeGitLetter,
  type IdeTreeGitOverlay,
} from '../git/ideGitTreeOverlay';
import { treeFilterMatches, type TreeNavRow } from '../history/ideTreeNav';
import type { FlatTreeNode } from '../history/ideTreeNodeMenus';
import { nestSiblings } from '../history/ideTreeNesting';
import type { IdeFsEntry, IdeProjectRoot } from './ideTypes';

/** Compact GoLand-density row height on fine pointers (desktop) and touch-friendly height on coarse pointers. */
export const IDE_TREE_ROW_H_FINE = 22;
export const IDE_TREE_ROW_H_COARSE = 40;

export function ideTreeRowHeight(coarsePointer: boolean): number {
  return coarsePointer ? IDE_TREE_ROW_H_COARSE : IDE_TREE_ROW_H_FINE;
}

/** Inline muted path hint shown next to a project root name (e.g. `~/go_admission`). */
export function formatTreeRootPath(path: string, isScratches: boolean): string {
  if (!path || isScratches) return '';
  return shortenHomePath(path);
}

export function treeRowKey(node: FlatTreeNode): string {
  return `${node.isProjectRoot ? 'root:' : ''}${node.entry.path}`;
}

export function isTreeNodeExpanded(
  node: FlatTreeNode,
  expandedDirs: Readonly<Record<string, boolean>>,
): boolean {
  if (node.nestKids) return Boolean(node.nestOpen);
  return node.entry.kind === 'dir' && Boolean(expandedDirs[node.entry.path]);
}

const EMPTY_NEST = {
  parentOf: new Map<string, string>(),
  childrenOf: new Map<string, IdeFsEntry[]>(),
};

const nestCache = new WeakMap<readonly IdeFsEntry[], ReturnType<typeof nestSiblings>>();

export function cachedNestSiblings(
  entries: IdeFsEntry[],
  enabled: boolean,
): ReturnType<typeof nestSiblings> {
  if (!enabled || entries.length === 0) return EMPTY_NEST;
  let cached = nestCache.get(entries);
  if (!cached) {
    cached = nestSiblings(entries, true);
    nestCache.set(entries, cached);
  }
  return cached;
}

export interface BuildVisibleTreeOpts {
  projectRoots: readonly IdeProjectRoot[];
  treeRootEntries: IdeFsEntry[];
  childrenByDir: Readonly<Record<string, IdeFsEntry[] | undefined>>;
  expandedDirs: Readonly<Record<string, boolean>>;
  dirErrors: Readonly<Record<string, string | undefined>>;
  treeFilter: string;
  showHidden: boolean;
  nestRelatedFiles: boolean;
  nestOpen: Readonly<Record<string, boolean>>;
  isScratches: boolean;
}

/** Flatten the project tree for rendering/virtualization. Every project root starts collapsed
 *  unless explicitly expanded in `expandedDirs` (or revealed while actively filtering). */
export function buildVisibleTreeNodes(opts: BuildVisibleTreeOpts): FlatTreeNode[] {
  const q = opts.treeFilter.trim().toLowerCase();
  const out: FlatTreeNode[] = [];
  const hits = treeFilterMatches(
    q,
    opts.projectRoots.map((r) => (r.isPrimary ? opts.treeRootEntries : (opts.childrenByDir[r.path] ?? []))),
    opts.childrenByDir,
  );
  const matchesTree = (entry: IdeFsEntry): boolean => !hits || hits.has(entry.path);
  const pushDirError = (dirPath: string, depth: number): void => {
    const err = opts.dirErrors[dirPath];
    if (err) {
      out.push({
        entry: { name: '', path: `${dirPath}\u0000error`, kind: 'file' },
        depth,
        loadError: err,
        errorDir: dirPath,
      });
    }
  };
  const hidden = (entry: IdeFsEntry): boolean =>
    /^__debug_bin\d*$/.test(entry.name) || (!opts.showHidden && entry.name.startsWith('.'));

  const walk = (entries: IdeFsEntry[], depth: number): void => {
    const nest = cachedNestSiblings(entries, opts.nestRelatedFiles);
    for (let i = 0; i < entries.length; i++) {
      const entry = entries[i];
      if (nest.parentOf.has(entry.path) || hidden(entry)) continue;
      const kids = nest.childrenOf.get(entry.path)?.filter((k) => !hidden(k));
      // Filtering: a parent stays (as context) when one of its nested files matches.
      const shownKids = kids?.filter(matchesTree);
      if (!matchesTree(entry) && !shownKids?.length) continue;
      if (kids?.length) {
        const open = Boolean(opts.nestOpen[entry.path] || (q && shownKids?.length));
        out.push({ entry, depth, nestKids: kids.length, nestOpen: open });
        if (open) {
          const list = q ? shownKids! : kids;
          for (let j = 0; j < list.length; j++) out.push({ entry: list[j], depth: depth + 1 });
        }
        continue;
      }
      out.push({ entry, depth });
      if (entry.kind === 'dir' && (opts.expandedDirs[entry.path] || Boolean(q && opts.childrenByDir[entry.path]))) {
        const sub = opts.childrenByDir[entry.path];
        if (sub) walk(sub, depth + 1);
        else if (opts.expandedDirs[entry.path]) pushDirError(entry.path, depth + 1);
      }
    }
  };

  for (let r = 0; r < opts.projectRoots.length; r++) {
    const root = opts.projectRoots[r];
    const rootKids = root.isPrimary ? opts.treeRootEntries : (opts.childrenByDir[root.path] ?? []);
    const isExpanded = Boolean(opts.expandedDirs[root.path]);
    const scratchesRoot = root.isPrimary && opts.isScratches;
    out.push({
      entry: { name: scratchesRoot ? 'Scratches' : root.name, path: root.path, kind: 'dir' },
      depth: 0,
      isProjectRoot: true,
      isPrimaryRoot: root.isPrimary,
      defaultExpanded: false,
      // The path tells several roots apart; one root says it in its tooltip.
      subtitle: opts.projectRoots.length > 1 ? formatTreeRootPath(root.path, scratchesRoot) : '',
    });
    if (isExpanded || Boolean(q)) walk(rootKids, 1);
    if (isExpanded && !root.isPrimary && !opts.childrenByDir[root.path]) pushDirError(root.path, 1);
  }
  return out;
}

export interface TreeProjection {
  indexByKey: Map<string, number>;
  indexByPath: Map<string, number>;
  filteredCount: number;
  navRows: TreeNavRow[];
}

/** Single-pass index + navigation projection over `visibleNodes`. */
export function buildTreeProjection(
  nodes: readonly FlatTreeNode[],
  expandedDirs: Readonly<Record<string, boolean>>,
  hasFilter: boolean,
): TreeProjection {
  const indexByKey = new Map<string, number>();
  const indexByPath = new Map<string, number>();
  const navRows = new Array<TreeNavRow>(nodes.length);
  let filteredCount = 0;
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    indexByKey.set(treeRowKey(n), i);
    if (!n.isProjectRoot) {
      indexByPath.set(n.entry.path, i);
      if (hasFilter && !n.loadError) filteredCount++;
    }
    navRows[i] = {
      depth: n.depth,
      isDir: n.entry.kind === 'dir' || Boolean(n.nestKids),
      expanded: isTreeNodeExpanded(n, expandedDirs),
      loadError: n.loadError,
    };
  }
  return { indexByKey, indexByPath, filteredCount, navRows };
}

export interface TreeRowGitMeta {
  gitLetter: IdeGitLetter | null;
  dirtyDir: boolean;
}

export function buildTreeGitMeta(
  items: readonly FlatTreeNode[],
  enabled: boolean,
  overlay: IdeTreeGitOverlay | null,
): TreeRowGitMeta[] {
  return items.map((node): TreeRowGitMeta => {
    if (!enabled || node.loadError) return { gitLetter: null, dirtyDir: false };
    if (node.entry.kind === 'dir') {
      return { gitLetter: null, dirtyDir: Boolean(overlay && ideTreeDirIsDirty(overlay, node.entry.path)) };
    }
    const live = overlay ? ideTreeGitLetter(overlay, node.entry.path) : undefined;
    // Git ignores a file inside an untracked folder like anywhere else.
    if (live !== undefined) return { gitLetter: live === 'U' && node.entry.ignored ? null : live, dirtyDir: false };
    const raw = node.entry.git_status;
    const gitLetter: IdeGitLetter | null =
      raw === 'M' || raw === 'A' || raw === 'D' || raw === 'U' || raw === 'R' || raw === 'C'
        ? raw
        : raw === '?'
          ? 'U'
          : null;
    return { gitLetter, dirtyDir: false };
  });
}
