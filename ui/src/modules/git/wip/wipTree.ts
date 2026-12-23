import { getCollator } from '../../../lib/intlCache.ts';
// The WIP panel's file-list model (split out of WipPanel.svelte): the folder
// tree, the flat list, the visible-row walk the windowed sections render, and
// the status letters. Pure — no Svelte state — so the row shapes are
// unit-tested without mounting the panel.
import type { DiffResp, FileChange } from '../../../lib/api/types';

/** One section of the panel. Untracked files are their own section (git
 *  can't diff them hunk by hunk, and "Discard" deletes them), but they stage
 *  and discard exactly like the Unstaged list (`keep_staged`). */
export type WipSection = 'unstaged' | 'untracked' | 'staged';

export type TFile = { type: 'file'; name: string; dir: string; change: FileChange };
export type TFolder = {
  type: 'folder';
  name: string;
  path: string;
  children: TNode[];
  files: FileChange[];
};
export type TNode = TFile | TFolder;
/** A VISIBLE row (collapsed subtrees skipped): what each section windows. */
export type Row = { node: TNode; depth: number; key: string };

/** `a/b/c.ts` → `{ name: 'c.ts', dir: 'a/b' }` (dir '' at the root). */
export function splitPath(path: string): { name: string; dir: string } {
  // Git's normal untracked mode reports a whole directory as one path.
  const i = path.lastIndexOf('/', path.length - 2);
  return i === -1 ? { name: path, dir: '' } : { name: path.slice(i + 1), dir: path.slice(0, i) };
}

/** The status letter per kind. A new file reads "A" whether or not git knows it
 *  yet; the word behind the letter tells the two apart. */
export const KIND_LETTER: Record<FileChange['kind'], string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
  untracked: 'A',
  conflicted: '!',
};
/** The word behind the letter — the badge's tooltip and accessible name, so
 *  colour and letter are never the only signal. */
export const KIND_WORD: Record<FileChange['kind'], string> = {
  modified: 'Modified',
  added: 'Added',
  deleted: 'Deleted',
  renamed: 'Renamed',
  untracked: 'Untracked',
  conflicted: 'Conflicted',
};

/** A conflict's kind from git's two status letters (G-064), e.g. "deleted by them". */
export function conflictWord(xy: string | undefined): string {
  const words: Record<string, string> = {
    UU: 'both modified', AA: 'both added', DD: 'both deleted',
    AU: 'added by us', UA: 'added by them', DU: 'deleted by us', UD: 'deleted by them',
  };
  return (xy && words[xy]) ?? '';
}

// One collator for every compare: `localeCompare` re-resolves the locale
// per call, which dominated sorting a 20k-file tree.
const collator = getCollator();
function sortLevel(nodes: TNode[]): void {
  nodes.sort((a, b) => {
    if (a.type !== b.type) return a.type === 'folder' ? -1 : 1;
    return collator.compare(a.name, b.name);
  });
  for (const n of nodes) if (n.type === 'folder') sortLevel(n.children);
}

export function buildTree(changes: FileChange[]): TNode[] {
  const rootChildren: TNode[] = [];
  const folders = new Map<string, TFolder>();
  for (const c of changes) {
    const parts = c.path.split('/');
    if (parts.length > 1 && !parts[parts.length - 1]) {
      parts.pop();
      parts[parts.length - 1] += '/'; // named leaf, no empty child for an untracked directory
    }
    let children = rootChildren;
    let prefix = '';
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}/${parts[i]}` : parts[i];
      let folder = folders.get(prefix);
      if (!folder) {
        folder = { type: 'folder', name: parts[i], path: prefix, children: [], files: [] };
        folders.set(prefix, folder);
        children.push(folder);
      }
      folder.files.push(c);
      children = folder.children;
    }
    children.push({ type: 'file', name: parts[parts.length - 1], dir: prefix, change: c });
  }
  sortLevel(rootChildren);
  compressChains(rootChildren);
  return rootChildren;
}

/** A folder whose only child is a folder merges into it (`src/main/java` is
 *  one row, as in the PR file tree): a deep path no longer costs a row per
 *  segment. Its key and fold state follow the deepest path. */
function compressChains(nodes: TNode[]): void {
  for (let i = 0; i < nodes.length; i++) {
    let n = nodes[i];
    if (n.type !== 'folder') continue;
    while (n.children.length === 1 && n.children[0].type === 'folder') n = { ...n.children[0], name: `${n.name}/${n.children[0].name}` };
    nodes[i] = n;
    compressChains(n.children);
  }
}

/** A folder the user never toggled starts collapsed when its subtree holds
 *  more than this many changes — an un-ignored `node_modules/` or `dist/`
 *  lists tens of thousands of files (20k rows ≈ 200k DOM nodes ≈ 1.5 s to
 *  mount); its count stays visible. */
export const AUTO_COLLAPSE_FILES = 200;

/** The tree as the flat list of VISIBLE rows, so each section mounts a
 *  bounded slice instead of recursing everything. */
export function treeRows(nodes: TNode[], collapsed: (n: TFolder) => boolean): Row[] {
  const out: Row[] = [];
  const walk = (level: TNode[], depth: number) => {
    for (const n of level) {
      if (n.type === 'folder') {
        out.push({ node: n, depth, key: `d:${n.path}` });
        if (!collapsed(n)) walk(n.children, depth + 1);
      } else {
        out.push({ node: n, depth, key: `f:${n.change.path}` });
      }
    }
  };
  walk(nodes, 0);
  return out;
}

export function wipCountInputs(
  repoId: string,
  unstaged: readonly FileChange[],
  staged: readonly FileChange[],
  liveRev: number | undefined,
  branch: string | null | undefined,
  ahead: number,
  /** Bumped by every hunk stage/unstage: the paths stay the same while the index moved (G-099). */
  indexRev = 0,
  newFiles: readonly FileChange[] = [],
  net = false,
) {
  return {
    repoId,
    untracked: newFiles.map(c => c.path),
    paths: new Set([...unstaged, ...staged, ...newFiles].map(c => c.path)),
    net,
    unstaged: unstaged.length,
    staged: staged.length,
    unstagedKey: `${repoId}\0${[...unstaged, ...newFiles].map((c) => `${c.path}\t${c.kind}`).join('\n')}\0${liveRev ?? 0}\0${indexRev}`,
    stagedKey: `${repoId}\0${staged.map((c) => `${c.path}\t${c.kind}`).join('\n')}\0${branch ?? ''}\0${ahead}\0${indexRev}`,
  };
}

/** The Changes filter (G-095): a path substring, or a kind word ("untracked", "deleted"). */
export function filterChanges(changes: FileChange[], q: string): FileChange[] {
  const s = q.trim().toLowerCase();
  return s ? changes.filter((c) => c.path.toLowerCase().includes(s) || KIND_WORD[c.kind].toLowerCase() === s) : changes;
}

/** The status once staging (or unstaging) `paths` lands, shown before the
 *  daemon answers (G-088); its reply (or the old status, on failure) replaces it. */
export function optimisticStage<S extends { changes: FileChange[] }>(s: S, paths: readonly string[], stage: boolean): S {
  const want = new Set(paths);
  const move = (c: FileChange): FileChange => {
    if (!want.has(c.path) || c.kind === 'conflicted') return c;
    if (stage) return { ...c, kind: c.kind === 'untracked' ? 'added' : c.kind, staged: true, unstaged: false };
    return c.kind === 'added' && !c.unstaged ? { ...c, kind: 'untracked', staged: false } : { ...c, staged: false, unstaged: true };
  };
  // D + ?? for a replacement name one path. Once moved into the same
  // section they would mount two rows with the same key until git replies.
  const moved = new Map<string, number>();
  const changes: FileChange[] = [];
  for (const c of s.changes) {
    if (want.has(c.path)) {
      const index = moved.get(c.path);
      if (index !== undefined) {
        changes[index] = { path: c.path, orig_path: null, kind: 'modified', staged: stage, unstaged: !stage };
        continue;
      }
      moved.set(c.path, changes.length);
    }
    changes.push(move(c));
  }
  return { ...s, changes };
}

/** The discard confirm (G-002): from the Unstaged / Untracked lists only the
 *  unstaged side goes, from Included the whole change reverts to HEAD — and
 *  it says how many new files that deletes. */
export function discardConfirm(section: WipSection, label: string, paths: readonly string[], changes: readonly FileChange[]) {
  const backup = 'When available, the backup appears in Recovery.';
  const folders = paths.filter(p => p.endsWith('/')).length;
  if (folders) {
    const other = paths.length === folders ? '' : ' Other selected changes revert to the last commit, deleting any new files.';
    const action = section === 'untracked' ? 'Delete' : 'Discard';
    return {
      message: `${action} ${label}? This deletes the untracked files inside the selected ${folders === 1 ? 'folder' : 'folders'}. Ignored files stay in place.${section === 'staged' ? other : ''} ${backup}`,
      title: action === 'Delete' ? 'Delete untracked files' : 'Discard changes',
      confirmLabel: action,
    };
  }
  const them = paths.length === 1 ? 'it' : 'them';
  const want = new Set(paths);
  const born = changes.filter((c) => want.has(c.path) && (c.kind === 'untracked' || c.kind === 'added')).length;
  const deleted = born === 0 ? '' : born === paths.length && born === 1 ? ' (it is a new file and will be deleted)' : ` (${born} new ${born === 1 ? 'file' : 'files'} will be deleted)`;
  if (section === 'untracked') return { message: `Delete ${label}? ${backup}`, title: 'Delete untracked files', confirmLabel: 'Delete' };
  if (section === 'unstaged') return { message: `Discard unstaged changes to ${label}? This reverts ${them} to the staged version (or the last commit). All staged changes are kept. ${backup}`, title: 'Discard unstaged changes', confirmLabel: 'Discard' };
  return { message: `Discard changes to ${label}? This reverts ${them} to the last commit${deleted}. ${backup}`, title: 'Discard changes', confirmLabel: 'Discard' };
}

export function splitCommitMessage(t: string): { s: string; b: string } {
  const nl = t.indexOf('\n');
  return nl === -1
    ? { s: t.trim(), b: '' }
    : { s: t.slice(0, nl).trim(), b: t.slice(nl + 1).replace(/^\s*\n/, '').trimEnd() };
}

/** List view: every file at depth 0, sorted by file name, then directory, all at depth 0.
 *  the filename is what the eye scans for; the directory reads dimmed.
 *  `byPath` sorts by the whole path instead (a commit's "Path" view). */
export function listRows(changes: FileChange[], byPath = false): Row[] {
  const files: TFile[] = changes.map((c) => ({ type: 'file', ...splitPath(c.path), change: c }));
  files.sort((a, b) =>
    byPath
      ? collator.compare(a.change.path, b.change.path)
      : collator.compare(a.name, b.name) || collator.compare(a.dir, b.dir),
  );
  return files.map((f) => ({ node: f, depth: 0, key: `f:${f.change.path}` }));
}

/** Up to this many changed files are plain rows in one list; more are grouped. */
export const PLAIN_MAX = 20;

export interface PlainRow {
  /** The path, or the path and its side when two rows share it. */
  id: string;
  file: TFile;
  /** The side the row's own actions use. */
  section: WipSection;
  /** Some parts are included, some are not: one row, its box half checked. */
  mixed: boolean;
  /** The folder, when another row has the same file name. */
  dir: string;
}

/** Every change as one row, by file name. The order doesn't depend on what is
 *  included, so a row stays under the pointer when its box is clicked. */
export function plainRows(staged: FileChange[], unstaged: FileChange[], untracked: FileChange[]): PlainRow[] {
  const open = new Set(unstaged.map((c) => c.path));
  const both = new Set(staged.filter((c) => open.has(c.path)).map((c) => c.path));
  const rows: PlainRow[] = [];
  const names = new Map<string, number>(), ids = new Set<string>();
  const add = (changes: FileChange[], section: WipSection): void => {
    for (const { node, key } of listRows(changes)) {
      const file = node as TFile, path = file.change.path;
      if (section === 'staged' && both.has(path)) continue; // its unstaged side is the row
      const id = ids.has(key) ? `${path}\0${section}` : path;
      ids.add(key);
      names.set(file.name, (names.get(file.name) ?? 0) + 1);
      rows.push({ id, file, section, mixed: both.has(path), dir: '' });
    }
  };
  add(staged, 'staged');
  add(unstaged, 'unstaged');
  add(untracked, 'untracked');
  for (const r of rows) if (names.get(r.file.name)! > 1) r.dir = r.file.dir;
  return rows.sort((a, b) => collator.compare(a.file.name, b.file.name) || collator.compare(a.file.dir, b.file.dir));
}

/** The rows a click acts on: its own, or with Shift every row from the last
 *  one clicked. Only those the action changes. */
export function plainPick(rows: readonly PlainRow[], id: string, anchor: string | null, shift: boolean, stage: boolean): string[] {
  const to = rows.findIndex((r) => r.id === id);
  const from = shift && anchor !== null ? rows.findIndex((r) => r.id === anchor) : -1;
  if (to < 0) return [];
  const span = from < 0 ? [rows[to]] : rows.slice(Math.min(from, to), Math.max(from, to) + 1);
  return [...new Set(span.filter((r) => (stage ? r.section !== 'staged' : r.section === 'staged' || r.mixed)).map((r) => r.file.change.path))];
}

/** A half-included file's lines: both sides together. */
export function addCounts(a: LineCount | undefined, b: LineCount | undefined): LineCount | undefined {
  if (!a || !b) return a ?? b;
  if (a.added == null || b.added == null) return a; // binary
  return { added: a.added + b.added, deleted: (a.deleted ?? 0) + (b.deleted ?? 0), incomplete: a.incomplete || b.incomplete };
}

/** `+12 −3` line counts per path, from a `summary=true` diff. */
export type LineCount = { added: number | null; deleted: number | null; incomplete?: boolean };
export type LineCounts = Map<string, LineCount>;

/** Status may group a whole untracked folder as one row, while a working
 * summary names every file inside. Roll up only the status paths, never
 * sibling prefixes (src/ vs src-old/) or unrelated staged rows. */
export function countsOf(diff: DiffResp, untracked: readonly string[]): LineCounts {
  const dirs = new Set(untracked.filter(p => p.endsWith('/')));
  const counts: LineCounts = new Map();
  for (const f of diff.files) {
    let path = f.path;
    if (dirs.size) {
      for (let i = path.indexOf('/'); i >= 0; i = path.indexOf('/', i + 1)) {
        const prefix = path.slice(0, i + 1);
        if (dirs.has(prefix)) { path = prefix; break; }
      }
    }
    const prev = counts.get(path);
    const incomplete = !!prev?.incomplete || (!f.is_binary && (f.added == null || f.deleted == null));
    const binary = f.is_binary && prev?.added == null && !incomplete;
    counts.set(path, {
      added: binary ? null : (prev?.added ?? 0) + (f.added ?? 0),
      deleted: binary ? null : (prev?.deleted ?? 0) + (f.deleted ?? 0),
      incomplete,
    });
  }
  return counts;
}

export function sumLines(paths: Iterable<string>, counts: LineCounts) {
  let added = 0, deleted = 0, incomplete = false;
  for (const p of paths) {
    const v = counts.get(p);
    if (!v || v.incomplete) incomplete = true;
    added += v?.added ?? 0;
    deleted += v?.deleted ?? 0;
  }
  return added + deleted || incomplete ? { added, deleted, incomplete } : null;
}

/** Every folder path in a tree (Expand all / Collapse all). */
export function folderPaths(nodes: TNode[], out: string[] = []): string[] {
  for (const n of nodes) {
    if (n.type === 'folder') {
      out.push(n.path);
      folderPaths(n.children, out);
    }
  }
  return out;
}

/** A commit diff's file status as the working-tree kind, so commit files
 *  reuse the same rows and status letters. */
export function kindOfStatus(status: string | null | undefined): FileChange['kind'] {
  if (status === 'added' || status === 'deleted') return status;
  if (status === 'renamed' || status === 'copied') return 'renamed';
  return 'modified';
}

export interface WipChangeBuckets {
  conflicted: FileChange[];
  unstaged: FileChange[];
  untracked: FileChange[];
  staged: FileChange[];
  partial: Set<string>;
  draftable: boolean;
  folders: number;
  paths: Set<string>;
}

/** Single-pass classification over `status.changes`: replaces 7 separate
 *  `.filter()` / `.some()` / `.map()` loops with ONE pass. */
export function bucketChanges(changes: readonly FileChange[]): WipChangeBuckets {
  const conflicted: FileChange[] = [];
  const unstaged: FileChange[] = [];
  const untracked: FileChange[] = [];
  const staged: FileChange[] = [];
  const partial = new Set<string>();
  const folderSet = new Set<string>();
  const paths = new Set<string>();
  let draftable = false;
  for (let i = 0; i < changes.length; i++) {
    const c = changes[i];
    if (paths.has(c.path)) partial.add(c.path); // staged deletion + untracked replacement
    paths.add(c.path);
    const slash = c.path.lastIndexOf('/', c.path.length - 2);
    folderSet.add(slash > 0 ? c.path.slice(0, slash) : '');
    if (c.staged || c.kind !== 'untracked') draftable = true;
    if (c.kind === 'conflicted') {
      conflicted.push(c);
      continue;
    }
    if (c.kind === 'untracked') {
      untracked.push(c);
      continue;
    }
    if (c.unstaged) unstaged.push(c);
    if (c.staged) staged.push(c);
    if (c.staged && c.unstaged) partial.add(c.path);
  }
  return { conflicted, unstaged, untracked, staged, partial, draftable, folders: folderSet.size, paths };
}

/** Git can report both a staged deletion and a new untracked file at
 * the same path. Prefer the clicked side even when they are two rows. */
export function wipTarget(changes: readonly FileChange[], path: string | null, staged: boolean): 'working' | 'worktree' | 'staged' {
  if (path === null) return 'working';
  const row = changes.find(c => c.path === path && (staged ? c.staged : c.unstaged || c.kind === 'untracked'))
    ?? changes.find(c => c.path === path);
  if (!row || row.kind === 'untracked' || row.kind === 'conflicted') return 'working';
  if (row.staged && (staged || !row.unstaged)) return 'staged';
  return row.unstaged ? 'worktree' : 'working';
}
