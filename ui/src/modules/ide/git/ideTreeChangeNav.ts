// Going to a change: open the tree down to the file, mark and scroll to its row, and open it at
// its first changed line. Loaded with the marks; everything here runs on a click or a command,
// never by itself.

import { toasts } from '../../../lib/toast.svelte';
import { api } from '../../../lib/api/client';
import type { IdeGitBaseResp } from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import { git } from '../../../lib/stores/git.svelte';
import { runResolveIdeGitBaseContent } from '../editor/ideEditorActionsLazy';
import { ide, ideBasename, type IdeFsEntry, type IdeProjectRoot } from '../ideStore.svelte';
import { ideLayout } from '../shell/ideLayout.svelte';
import { normalizeRootPath } from '../shell/ideProjectHelpers';
import { ideGit } from './ideGitController.svelte';
import { gitTreeKey } from './ideGitTreeOverlay';
import { extractGutterHunks, type IdeGutterHunk } from './ideGutterHunks';
import { EXPAND_CAP, newFolderAround, placesUnder, stepChange, stepHunk, type TreeChangePlace } from './ideTreeChangeMarks';
import { ideTreeChangeState } from './ideTreeChangeState.svelte';

/** Folders opened while looking for the first file of a new folder. */
const SEARCH_LIMIT = 40;

/** Only the latest click or command goes on; an earlier one still loading folders stops. */
let turn = 0;
/** Where the last step stood: a deleted file has no editor of its own to remember it. */
let at: { key: string; active: string | null; line: number } | null = null;

const mark = (key: string): void => { at = { key, active: ide.activePath, line: ide.cursorInfo.line }; };
/** The place the last step went to, while the person has not moved on. */
const stood = (): string | null =>
  at && at.active === ide.activePath && at.line === ide.cursorInfo.line ? at.key : null;

/** The open file as a changed place: itself, or the new folder Git named around it. */
function activeKey(): string | null {
  if (!ide.activePath) return null;
  const key = gitTreeKey(ide.activePath);
  return newFolderAround(ideTreeChangeState.index, key)?.key ?? key;
}

/** The deepest project folder around `key`. */
function rootOf(key: string): IdeProjectRoot | null {
  let best: IdeProjectRoot | null = null, bestLen = -1;
  for (const root of ide.projectFolders) {
    const k = gitTreeKey(root.path);
    if (k.length > bestLen && (key === k || key.startsWith(k === '/' ? '/' : k + '/'))) { best = root; bestLen = k.length; }
  }
  return best;
}

type Listings = Map<string, Promise<readonly IdeFsEntry[]>>;

/** A folder's entries: the listing the tree holds, else read now (a folder never opened before). */
function entriesOf(dir: string, root: IdeProjectRoot, seen: Listings, fresh = false): Promise<readonly IdeFsEntry[]> {
  const isTop = root.isPrimary && dir === normalizeRootPath(root.path);
  const held = (): readonly IdeFsEntry[] => (isTop ? ide.treeRootEntries : (ide.childrenByDir[dir] ?? []));
  const hit = seen.get(dir);
  if (hit && !fresh) return hit;
  const p = !fresh && held().length
    ? Promise.resolve(held())
    // The top folder's own load would refresh the whole tree: read just its listing.
    : (isTop ? ide.relistDir(dir) : ide.loadTree(dir)).then(held);
  seen.set(dir, p);
  return p;
}

interface Walk {
  /** The folders to open, outermost first, as the tree spells them. */
  chain: string[];
  entry: IdeFsEntry | null;
  /** The file's path in the tree's spelling, listed or not. */
  path: string;
}

async function walkTo(place: TreeChangePlace, seen: Listings): Promise<Walk | null> {
  const root = rootOf(place.key);
  if (!root) return null;
  const top = normalizeRootPath(root.path);
  const rel = place.key.slice(gitTreeKey(top).length).replace(/^\/+/, '');
  const parts = rel.split('/').filter(Boolean);
  const chain = [top];
  const path = `${top}/${rel}`;
  for (let i = 0; i < parts.length; i++) {
    const dir = chain[chain.length - 1];
    const find = (list: readonly IdeFsEntry[]): IdeFsEntry | undefined => list.find((e) => e.name === parts[i]);
    let entry = find(await entriesOf(dir, root, seen));
    // Listed before the file was created.
    if (!entry && !place.gone) entry = find(await entriesOf(dir, root, seen, true));
    if (!entry) return { chain, entry: null, path };
    if (i === parts.length - 1) return { chain, entry, path: entry.path };
    if (entry.kind !== 'dir') return { chain, entry: null, path };
    chain.push(entry.path);
  }
  return { chain, entry: null, path };
}

/** The first file below a new folder, in tree order (folders before files). */
async function firstFileIn(dir: string, root: IdeProjectRoot, seen: Listings, budget = { left: SEARCH_LIMIT }): Promise<string | null> {
  if (budget.left-- <= 0) return null;
  const list = (await entriesOf(dir, root, seen)).filter((e) => !e.ignored && e.name !== '.git');
  for (const e of list) {
    const found = e.kind === 'dir' ? await firstFileIn(e.path, root, seen, budget) : null;
    if (found) return found;
  }
  return list.find((e) => e.kind !== 'dir')?.path ?? null;
}

/** Show a deleted file's diff: there is no file to open. */
export async function showDeletedChange(repoId: string, path: string, absolute: string): Promise<void> {
  if (ide.target.kind === 'local') {
    ideGit.selectRepo(repoId);
    ideGit.focusedChangePath = path;
    ideGit.activeSubTab = 'changes';
    ide.openBottomTab('git');
    if (ideLayout.stack) ideLayout.pane = 'tools';
    return;
  }
  // The Git window works on local repositories; the last committed text is one read away.
  try {
    const base = await api.get<IdeGitBaseResp>(`/ide/fs/git-base?${ide.targetQuery({ path: absolute })}`);
    window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
      detail: { mode: 'clipboard', path: absolute, clipboardText: base.content ?? '', leftLabel: 'Last commit' },
    }));
  } catch (e) {
    toasts.error(`Couldn’t show ${ideBasename(absolute)}`, loadErrorText(e));
  }
}

/** The changed places of an open file against the last commit, or [] when it has none to compare. */
async function hunksOf(path: string): Promise<IdeGutterHunk[]> {
  const tab = ide.tabs.find((t) => t.path === ide.resolvePath(path));
  if (!tab || tab.loading || tab.error || tab.binary || tab.truncated) return [];
  const base = await runResolveIdeGitBaseContent(tab.path, tab.savedContent).catch(() => undefined);
  return base == null ? [] : extractGutterHunks(base, ide.getBuffer(tab.path));
}

/** Open the rows of `chains` in one step: a folder someone closed meanwhile elsewhere stays closed. */
function expand(chains: readonly string[][]): void {
  const open: Record<string, boolean> = {};
  for (const chain of chains) for (const dir of chain) open[dir] = true;
  ide.expandedDirs = { ...ide.expandedDirs, ...open };
}

async function goTo(place: TreeChangePlace, seen: Listings, edge: 1 | -1, onarrive?: (path: string) => void): Promise<void> {
  const my = ++turn, target = ide.target;
  const stale = (): boolean => my !== turn || target !== ide.target;
  ide.treeFilter = '';
  const walk = await walkTo(place, seen);
  if (!walk || stale()) return;

  if (place.gone) {
    // The nearest folder that is still there, then the diff.
    await ide.revealInProjectTree(walk.chain[walk.chain.length - 1]);
    if (stale()) return;
    await showDeletedChange(place.repoId, place.path, walk.path);
    return mark(place.key);
  }

  let path = walk.path;
  if (walk.entry?.kind === 'dir') {
    // A submodule or a nested repository not looked into yet, else a new folder.
    if (ide.target.kind === 'local' && ideTreeChangeState.index.places.has(place.key)) {
      const repo = await ideGit.ensureRootDetected(path);
      if (stale()) return;
      if (repo && gitTreeKey(repo.path) === place.key) {
        if (!git.statusById[repo.id]) await git.refreshStatus(repo.id);
      }
      if (stale()) return;
      const inside = placesUnder(ideTreeChangeState.index, path).find((p) => p.key !== place.key);
      if (inside) return goTo(inside, seen, edge, onarrive);
    }
    const root = rootOf(place.key);
    const file = place.folder && root ? await firstFileIn(path, root, seen) : null;
    if (stale()) return;
    if (!file) {
      await ide.revealInProjectTree(path);
      onarrive?.(path);
      return mark(place.key);
    }
    path = file;
  }

  await ide.revealInProjectTree(path);
  if (stale()) return;
  onarrive?.(path);
  // A phone: the file is pushed over the list.
  ideLayout.pane = 'editor';
  await ide.openFile(path, { preview: false });
  if (stale()) return;
  if (place.letter !== 'U' && place.letter !== 'A') {
    const hunks = await hunksOf(path);
    const hunk = edge > 0 ? hunks[0] : hunks[hunks.length - 1];
    if (stale() || ide.activePath !== ide.resolvePath(path)) return;
    if (hunk) ide.jumpTo(ide.resolvePath(path), hunk.anchorLine);
  }
  at = null;
}

/** A mark was clicked: open every changed file's folders below `dir` and go to the first one.
 *  Returns false when there are too many; the caller then shows the list. */
export async function goToFolderChanges(dir: string, onarrive?: (path: string) => void): Promise<boolean> {
  const key = gitTreeKey(dir);
  const { index } = ideTreeChangeState;
  let places = placesUnder(index, dir);
  if (!places.length) {
    // The row sits inside a folder Git named as a whole.
    const around = index.order.find((p) => p.folder && key.startsWith(p.key + '/'));
    if (!around) return true;
    places = [{ ...around, key }];
  }
  if (places.length > EXPAND_CAP) return false;
  const seen: Listings = new Map();
  const target = ide.target, my = ++turn;
  const walks = await Promise.all(places.map((p) => walkTo(p, seen)));
  if (my !== turn || target !== ide.target) return true;
  expand(walks.flatMap((w) => (w ? [w.chain] : [])));
  await goTo(places[0], seen, 1, onarrive);
  return true;
}

function nothing(): void {
  const { pending } = ideTreeChangeState.checks;
  toasts.info('No changes', pending ? 'Some folders are still being checked.' : 'Nothing in this project differs from the last commit.');
}

/** The next changed file after the last one the header went to. */
export async function goToNextChangedFile(onarrive?: (path: string) => void): Promise<void> {
  const { index } = ideTreeChangeState;
  const from = stood() ?? activeKey();
  // The first click goes to the first change; from a changed file, to the one after it.
  const place = stepChange(index, from && index.places.has(from) ? from : null, 1);
  if (!place) return nothing();
  await goTo(place, new Map(), 1, onarrive);
}

/** Next change / Previous change: through the open file's changed places, then on to the next file. */
export async function stepToChange(delta: 1 | -1): Promise<void> {
  const last = stood();
  const active = ide.activePath;
  if (!last && active) {
    const my = ++turn;
    const line = stepHunk(await hunksOf(active), ide.cursorInfo.line, delta);
    if (my !== turn || active !== ide.activePath) return;
    if (line !== null) return ide.jumpTo(active, line);
  }
  const place = stepChange(ideTreeChangeState.index, last ?? activeKey(), delta);
  if (!place) return nothing();
  await goTo(place, new Map(), delta);
}
