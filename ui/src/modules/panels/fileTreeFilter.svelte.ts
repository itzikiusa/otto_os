import { untrack } from 'svelte';
import type { FsBrowse, FsEntry } from '../../lib/api/types';

export type ListDirectory = (path: string, signal?: AbortSignal, name?: string) => Promise<FsBrowse>;
export type FolderLimit = 'partial' | 'legacy' | null;
export interface TreeNode {
  entry: FsEntry;
  searchName: string;
  isDir: boolean;
  depth: number;
  open: boolean;
  loaded: boolean;
  loading: boolean;
  children: TreeNode[];
  limit?: FolderLimit;
}
export function folderLimit(data: FsBrowse): FolderLimit {
  if (data.truncated) return 'partial';
  return data.truncated === undefined && data.entries.length === 5000 ? 'legacy' : null;
}
export function makeNode(entry: FsEntry, depth: number): TreeNode {
  // Directory entries are replaced together on refresh. Keep keyboard
  // navigation and case-insensitive search free of per-keystroke copies.
  return { entry, searchName: entry.name.toLowerCase(), isDir: entry.is_dir, depth, open: false, loaded: false, loading: false, children: [] };
}

interface Source {
  root: string;
  nodes: TreeNode[];
  hidden: boolean;
  limit: FolderLimit;
  query: string;
}
interface Search {
  readonly busy: boolean;
  readonly limited: boolean;
  include(parent: string, nodes: TreeNode[]): TreeNode[];
}

function flatten(nodes: TreeNode[], hidden: boolean, search?: Search, parent = ''): TreeNode[] {
  const out: TreeNode[] = [];
  for (const n of search?.include(parent, nodes) ?? nodes) {
    if (!hidden && n.entry.name.startsWith('.')) continue;
    out.push(n);
    if (n.open) out.push(...flatten(n.children, hidden, search, n.entry.path));
  }
  return out;
}

/** Fast local filter for ordinary trees. Only an explicitly partial folder
 *  needs a second request. Keep matches separate from the stored children so
 *  clearing the input restores expanded folders, order and selection. */
export function fileTreeFilter(source: Source) {
  // Source getters track each field independently. Typing leaves the open
  // tree and the set of incomplete directories cached.
  const flat = $derived(flatten(source.nodes, source.hidden));
  const partial = $derived.by(() => {
    const targets = [];
    if (source.limit) targets.push({ path: source.root, depth: 0, limit: source.limit });
    for (const n of flat) {
      if (n.open && n.limit) targets.push({ path: n.entry.path, depth: n.depth + 1, limit: n.limit });
    }
    return targets;
  });
  const query = $derived(source.query.trim().toLowerCase());
  let active = $state('');
  let remote = $state.raw<Search>();
  $effect(() => {
    const q = query;
    if (!q || untrack(() => flat.length <= 500 && !partial.length)) { active = q; return; }
    const timer = setTimeout(() => { active = q; }, 150);
    return () => clearTimeout(timer);
  });
  const visible = $derived.by(() => {
    if (!active) return flat;
    const rows = remote ? flatten(source.nodes, source.hidden, remote, source.root) : flat;
    return rows.filter(n => n.searchName.includes(active));
  });
  return {
    get visible() { return visible; },
    get count() { return flat.length; },
    get limited() { return remote?.limited ?? !!partial.length; },
    get pending() { return active !== query || remote?.busy; },
    get active() { return active; },
    get partial() { return partial; },
    makeNode, folderLimit,
    attach(search: Search) {
      remote = search;
      return () => { remote = undefined; };
    },
  };
}
