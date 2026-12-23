// Where the changes are, for the project tree. The overlay (ideGitTreeOverlay) says which rows
// carry a letter; this index says, per folder, how many files changed under it and which, so a
// closed folder can name them on its own row and a click can go there.
//
// Built once per status change. A row then costs one Map lookup, however large the tree is.

import type { FileChange } from '../../../lib/api/types';
import { plural } from '../../../lib/plural';
import { changeToLetter, gitTreeKey, treeRepoPrefixes, type IdeGitLetter } from './ideGitTreeOverlay';

/** Changed files a folder keeps by name (its tooltip); the rest are only counted. */
export const MARK_SAMPLE = 10;
/** Changed files one click opens the folders of; above it the searchable list opens instead. */
export const EXPAND_CAP = 50;

export interface TreeChangeRepo {
  id: string;
  path: string;
  aliases: readonly string[];
  changes: readonly FileChange[] | null;
  /** Git cut the list of untracked files short: the counts are a minimum. */
  truncated?: boolean;
}

export interface TreeChangePlace {
  /** The path as the tree spells it, through `gitTreeKey`. */
  key: string;
  repoId: string;
  /** Repository-relative, as Git spells it. */
  path: string;
  /** The name a renamed file had. */
  orig: string | null;
  letter: IdeGitLetter;
  /** Nothing on disk to open: Git shows the diff. */
  gone: boolean;
  /** Git named a whole untracked folder, not the files in it. */
  folder: boolean;
}

interface DirChanges {
  count: number;
  partial: boolean;
  sample: TreeChangePlace[];
  /** Direct children (keys) that changed or hold changes. */
  children: string[];
}

export interface TreeChangeIndex {
  dirs: ReadonlyMap<string, DirChanges>;
  places: ReadonlyMap<string, TreeChangePlace>;
  /** Every changed file once, in the order the tree lists them. */
  order: readonly TreeChangePlace[];
  /** The project folders' keys, in the order the tree lists them. */
  roots: readonly string[];
  /** Repositories with at least one change. */
  repos: number;
  partial: boolean;
}

export const EMPTY_CHANGE_INDEX: TreeChangeIndex = { dirs: new Map(), places: new Map(), order: [], roots: [], repos: 0, partial: false };

const under = (p: string, root: string): boolean => p === root || p.startsWith(root === '/' ? '/' : root + '/');
const parentOf = (p: string): string => p.slice(0, p.lastIndexOf('/')) || '/';

/** Two paths below one folder, in tree order: folders before files, then by name without case. */
export function compareTreePaths(a: string, b: string): number {
  if (a === b) return 0;
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  const start = i === 0 ? 0 : a.lastIndexOf('/', i - 1) + 1;
  const endA = a.indexOf('/', i), endB = b.indexOf('/', i);
  if (endA < 0 !== endB < 0) return endA < 0 ? 1 : -1;
  const nameA = a.slice(start, endA < 0 ? undefined : endA), nameB = b.slice(start, endB < 0 ? undefined : endB);
  const lowA = nameA.toLowerCase(), lowB = nameB.toLowerCase();
  if (lowA !== lowB) return lowA < lowB ? -1 : 1;
  return nameA < nameB ? -1 : 1;
}

/** Two keys anywhere in the project, in tree order. */
export function compareTreeKeys(roots: readonly string[], a: string, b: string): number {
  const rootA = roots.findIndex((r) => under(a, r)), rootB = roots.findIndex((r) => under(b, r));
  if (rootA !== rootB) return rootA - rootB;
  const cut = rootA < 0 ? 0 : roots[rootA].length + 1;
  return compareTreePaths(a.slice(cut), b.slice(cut));
}

const usable = (path: string): boolean =>
  path !== '' && !path.split('/').some((part) => !part || part === '..' || part === '.');

/** `projectRoots`: the project folders as the tree lists them. Changes outside all of them
 *  (the rest of a repository only partly attached) have no row, so they are left out. */
export function buildTreeChangeIndex(repos: readonly TreeChangeRepo[], projectRoots: readonly string[]): TreeChangeIndex {
  const roots = [...new Set(projectRoots.map(gitTreeKey))];
  const found: { place: TreeChangePlace; root: number; rel: string }[] = [];
  // A submodule or a nested repository also shows as one entry of the repository around it.
  // Once its own changes are known, they are the exact answer.
  const known = new Set<string>();
  for (const repo of repos) if (repo.changes?.length) for (const p of treeRepoPrefixes(repo)) known.add(p);

  const partialRoots = new Set<string>();
  for (const repo of repos) {
    if (!repo.changes) continue;
    const seen = new Set<string>();
    for (const base of treeRepoPrefixes(repo)) {
      if (repo.truncated) partialRoots.add(base);
      for (const change of repo.changes) {
        const folder = change.path.endsWith('/');
        const path = folder ? change.path.replace(/\/+$/, '') : change.path;
        if (seen.has(path) || !usable(path)) continue;
        const key = base === '/' ? '/' + path : base + '/' + path;
        if (known.has(key)) continue;
        const root = roots.findIndex((r) => under(key, r));
        if (root < 0 || key === roots[root]) continue;
        seen.add(path);
        const place: TreeChangePlace = {
          key, repoId: repo.id, path, orig: change.orig_path ?? null, letter: changeToLetter(change),
          // A staged edit or rename may also have an unstaged deletion.
          gone: change.kind === 'deleted' || change.xy?.[1] === 'D', folder,
        };
        found.push({ place, root, rel: key.slice(roots[root].length + 1) + (folder ? '/' : '') });
      }
    }
  }
  found.sort((a, b) => a.root - b.root || compareTreePaths(a.rel, b.rel));

  const dirs = new Map<string, DirChanges>();
  const places = new Map<string, TreeChangePlace>();
  const order: TreeChangePlace[] = [];
  const dirtyRepos = new Set<string>();
  // The outermost project folder around a key: marks never climb above it.
  const topFor = (key: string): string => {
    let top = '';
    for (const r of roots) if (under(key, r) && (!top || r.length < top.length)) top = r;
    return top;
  };
  for (const { place } of found) {
    if (places.has(place.key)) continue;
    places.set(place.key, place);
    order.push(place);
    dirtyRepos.add(place.repoId);
    const top = topFor(place.key);
    let child = place.key;
    while (child !== top && child !== '/') {
      const dir = parentOf(child);
      let hit = dirs.get(dir);
      const fresh = !hit;
      if (!hit) dirs.set(dir, (hit = { count: 0, partial: false, sample: [], children: [] }));
      hit.count++;
      if (hit.sample.length < MARK_SAMPLE) hit.sample.push(place);
      // Tree order keeps one child's files together, so only the last one can repeat.
      if (fresh || hit.children[hit.children.length - 1] !== child) hit.children.push(child);
      child = dir;
    }
  }
  // Any folder of a repository whose list was cut may hold more than was named.
  for (const base of partialRoots) {
    for (const [dir, hit] of dirs) if (under(base, dir) || under(dir, base)) hit.partial = true;
  }
  return { dirs, places, order, roots, repos: dirtyRepos.size, partial: partialRoots.size > 0 };
}

export interface TreeChangeMark {
  /** Leading folders of the one changed file ('' when there are several): the part that shortens. */
  lead: string;
  /** The file's name, or the count. */
  text: string;
  /** What happened to it, when the name alone would mislead. */
  note: string;
  letter: IdeGitLetter;
  count: number;
  /** One changed file per line, for the tooltip. */
  tip: string;
  /** For the row's accessible description. */
  description: string;
  /** The button's name. */
  label: string;
}

/** The changed file below `dir`, relative to it. */
function lineOf(place: TreeChangePlace, dir: string): string {
  const rel = place.key.slice(dir === '/' ? 1 : dir.length + 1) + (place.folder ? '/' : '');
  if (place.gone) return rel + ' (deleted)';
  if (place.orig) return `${rel} (was ${place.orig})`;
  return rel;
}

/** The mark of one folder row, or null when its changes already show further down.
 *  `shows` is null for a closed folder; for an open one it tells whether a child has a row:
 *  what is left (a deleted file, a hidden dotfile) can only be named here. */
export function treeChangeMark(
  index: TreeChangeIndex,
  dirPath: string,
  name: string,
  shows: ((childName: string) => boolean) | null,
): TreeChangeMark | null {
  const dir = gitTreeKey(dirPath);
  const all = index.dirs.get(dir);
  if (!all) {
    if (shows) return null;
    // Git named this folder itself: new as a whole, or a submodule not looked into yet.
    const inNew = newFolderAround(index, dir);
    const own = inNew ?? index.places.get(dir);
    if (!own) return null;
    const what = inNew ? 'untracked' : 'changed';
    return {
      lead: '', text: what, note: '', letter: own.letter, count: 1,
      tip: inNew ? 'Git does not track this folder yet' : 'This nested repository changed',
      description: `Contains changes: the folder is ${what}. Press Shift+F10 to show changed files.`,
      label: `Go to the first file in ${name}`,
    };
  }
  let { count, sample } = all;
  if (shows) {
    count = 0;
    sample = [];
    for (const child of all.children) {
      if (shows(child.slice(child.lastIndexOf('/') + 1))) continue;
      const deeper = index.dirs.get(child), own = index.places.get(child);
      count += deeper?.count ?? (own ? 1 : 0);
      if (sample.length < MARK_SAMPLE) sample = sample.concat(deeper?.sample ?? (own ? [own] : [])).slice(0, MARK_SAMPLE);
    }
    if (!count) return null;
  }
  const lines = sample.map((p) => lineOf(p, dir));
  const rest = count - lines.length;
  const more = all.partial && !shows;
  const tip = lines.concat(rest > 0 ? [`and ${rest} more`] : [], more ? ['Git cut the list of untracked files short'] : []).join('\n');
  const description = `Contains changes: ${lines.join(', ')}${rest > 0 ? ` and ${rest} more` : ''}. Press Shift+F10 to show changed files.`;
  if (count > 1) {
    const text = `${count}${more ? '+' : ''} changed`;
    return { lead: '', text, note: '', letter: 'M', count, tip, description, label: `Go to ${count} changed files in ${name}` };
  }
  const only = sample[0];
  const rel = only.key.slice(dir === '/' ? 1 : dir.length + 1);
  const cut = rel.lastIndexOf('/') + 1;
  return {
    lead: rel.slice(0, cut), text: rel.slice(cut) + (only.folder ? '/' : ''), note: only.gone ? 'deleted' : '',
    letter: only.letter, count, tip, description,
    label: only.gone ? `Show the deleted file ${rel} in ${name}` : `Go to changed file ${rel} in ${name}`,
  };
}

/** The untracked folder `key` is, or sits in. */
export function newFolderAround(index: TreeChangeIndex, key: string): TreeChangePlace | null {
  for (let at = key; at.length > 1; at = parentOf(at)) {
    const hit = index.places.get(at);
    if (hit) return hit.folder ? hit : null;
  }
  return null;
}

export interface TreeMarkRow {
  entry: { path: string; name: string; kind: string };
  depth: number;
  loadError?: string;
}

/** The marks of the mounted rows: on the deepest closed folder only. */
export function treeChangeMarks<R extends TreeMarkRow>(
  rows: readonly R[],
  index: TreeChangeIndex,
  opts: { expanded: (row: R) => boolean; shown: (path: string) => boolean; filtering: boolean },
): (TreeChangeMark | null)[] {
  if (!index.order.length) return [];
  return rows.map((row, i) => {
    if (row.loadError || row.entry.kind !== 'dir') return null;
    // The filter opens folders without marking them open, and hides rows on purpose.
    if (opts.filtering) return (rows[i + 1]?.depth ?? 0) > row.depth ? null : treeChangeMark(index, row.entry.path, row.entry.name, null);
    const base = row.entry.path.replace(/\/+$/, '');
    return treeChangeMark(index, row.entry.path, row.entry.name, opts.expanded(row) ? (child) => opts.shown(`${base}/${child}`) : null);
  });
}

/** The changed files below a folder, in tree order (the folder itself included). */
export function placesUnder(index: TreeChangeIndex, dirPath: string): TreeChangePlace[] {
  const dir = gitTreeKey(dirPath);
  return index.order.filter((p) => under(p.key, dir));
}

/** The changed file `delta` steps from `from` (a key that need not be a changed file itself),
 *  round the ends. Null when nothing changed. */
export function stepChange(index: TreeChangeIndex, from: string | null, delta: 1 | -1): TreeChangePlace | null {
  const { order, roots } = index;
  if (!order.length) return null;
  if (from === null) return delta > 0 ? order[0] : order[order.length - 1];
  const at = order.findIndex((p) => p.key === from);
  if (at >= 0) return order[(at + delta + order.length) % order.length];
  const after = order.findIndex((p) => compareTreeKeys(roots, p.key, from) > 0);
  if (delta > 0) return order[after < 0 ? 0 : after];
  return order[(after < 0 ? order.length : after) - 1] ?? order[order.length - 1];
}

interface HunkSpan { startLine: number; endLine: number; anchorLine: number }

/** The line of the changed place after (before) `line` in this file, or null past its last (first). */
export function stepHunk(hunks: readonly HunkSpan[], line: number, delta: 1 | -1): number | null {
  if (delta > 0) return hunks.find((h) => h.anchorLine > line)?.anchorLine ?? null;
  for (let i = hunks.length - 1; i >= 0; i--) {
    if (Math.max(hunks[i].endLine, hunks[i].anchorLine) < line) return hunks[i].anchorLine;
  }
  return null;
}

/** The line shown above the tree. `pending` and `failed` are project folders whose changes are
 *  not known: while there are any, the total is not presented as the whole answer. */
export function treeChangeSummary(
  index: Pick<TreeChangeIndex, 'order' | 'repos' | 'partial'>,
  checks: { pending: number; failed: number },
): { total: string; note: string } {
  const n = index.order.length;
  const notes: string[] = [];
  if (checks.pending) notes.push(n ? `checking ${checks.pending} more` : `Checking ${plural(checks.pending, 'folder')}…`);
  if (checks.failed) notes.push(`${checks.failed} not checked`);
  const total = n
    ? `${n}${index.partial ? '+' : ''} changed in ${plural(index.repos, 'repository', 'repositories')}${checks.pending ? ' so far' : ''}`
    : '';
  if (!n && !notes.length) notes.push('No changes');
  return { total, note: notes.join(' · ') };
}
