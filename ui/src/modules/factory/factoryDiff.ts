// The Build view's diff: the daemon sends one file's unified `patch`
// (GET /factory/items/{id}/diff?path=); the shared DiffViewer reads the
// structured `DiffResp`. This turns the one into the other, and keeps the
// person's "viewed" ticks per item in localStorage. Pure (node:test).
import type { DiffLine, DiffResp, FileChangeStatus, Hunk } from '../../lib/api/types/git.ts';
import type { FactoryFileChange, FactoryItemDetail, FactoryRepoChanges, FactoryTaskChanges } from '../../lib/api/types/factory.ts';
import { plural } from '../../lib/plural.ts';
import { safeJsonParse } from '../../lib/safeJson.ts';

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** One file's unified diff → the viewer's `DiffResp` (one file). */
export function patchToDiff(patch: string, change: Pick<FactoryFileChange, 'path' | 'status' | 'additions' | 'deletions'>): DiffResp {
  const hunks: Hunk[] = [];
  let cur: Hunk | null = null;
  let oldNo = 0;
  let newNo = 0;
  let oldPath: string | null = null;
  let binary = false;
  for (const raw of patch.replace(/\r\n/g, '\n').split('\n')) {
    const m = HUNK.exec(raw);
    if (m) {
      cur = { header: raw, lines: [] };
      hunks.push(cur);
      oldNo = Number(m[1]);
      newNo = Number(m[2]);
      continue;
    }
    if (!cur) {
      if (raw.startsWith('rename from ')) oldPath = raw.slice('rename from '.length);
      if (raw.startsWith('Binary files ')) binary = true;
      continue;
    }
    if (raw.startsWith('\\')) continue; // "\ No newline at end of file"
    const sign = raw[0];
    let line: DiffLine;
    if (sign === '+') line = { origin: 'add', content: raw.slice(1), old_line: null, new_line: newNo++ };
    else if (sign === '-') line = { origin: 'del', content: raw.slice(1), old_line: oldNo++, new_line: null };
    else if (sign === ' ' || raw === '') line = { origin: 'context', content: raw.slice(1), old_line: oldNo++, new_line: newNo++ };
    else continue;
    cur.lines.push(line);
  }
  // A trailing empty line from the final "\n" is not a context row.
  const last = hunks.at(-1);
  if (last && last.lines.at(-1)?.origin === 'context' && last.lines.at(-1)?.content === '' && patch.endsWith('\n')) last.lines.pop();
  const status: FileChangeStatus = change.status;
  return {
    files: [{ path: change.path, old_path: oldPath, is_binary: binary, hunks, added: change.additions, deleted: change.deletions, status }],
    total_added: change.additions,
    total_deleted: change.deletions,
  };
}

/** A file tree's rows: directories once, files indented under them. */
export interface TreeRow { kind: 'dir' | 'file'; name: string; path: string; depth: number; change?: FactoryFileChange }
/** `root`: the folder all of them are in, which is then left out. */
export function fileTree(files: readonly FactoryFileChange[], root = ''): TreeRow[] {
  const top = root ? root.split('/').length : 0;
  const rows: TreeRow[] = [];
  const seen = new Set<string>();
  for (const f of [...files].sort((a, b) => a.path.localeCompare(b.path))) {
    const parts = f.path.split('/');
    for (let i = top; i < parts.length - 1; i++) {
      const dir = parts.slice(0, i + 1).join('/');
      if (seen.has(dir)) continue;
      seen.add(dir);
      rows.push({ kind: 'dir', name: parts[i], path: dir, depth: i - top });
    }
    rows.push({ kind: 'file', name: parts.at(-1) ?? f.path, path: f.path, depth: parts.length - 1 - top, change: f });
  }
  return rows;
}

// ── A run's repositories and what is still being written ────────────────

type Changes = FactoryItemDetail['changes'];

/** "6 files, +587 −0", or that nothing is finished there. */
export function repoState(r: Pick<FactoryRepoChanges, 'files' | 'additions' | 'deletions'>, over: boolean): string {
  if (!r.files) return over ? 'No changes' : 'No finished changes yet';
  return `${plural(r.files, 'file')}, +${r.additions} −${r.deletions}`;
}

export interface RepoGroup { repo: string; name: string; state: string; rows: TreeRow[] }
/** The finished files by repository; none for a run in one repository, whose
 *  files are simply the list. `over`: the run has ended. */
export function repoGroups(changes: Pick<Changes, 'files' | 'repos'>, over: boolean): RepoGroup[] {
  const repos = changes.repos ?? [];
  if (repos.length < 2) return [];
  return repos.map((r) => ({
    repo: r.repo,
    name: r.name,
    state: repoState(r, over),
    rows: fileTree(changes.files.filter((f) => f.path.startsWith(`${r.repo}/`)), r.repo),
  }));
}

/** A changed file: on the branch, or (`task`) still being written by one. */
export interface ShownFile { change: FactoryFileChange; task: FactoryTaskChanges | null }
export function shownFiles(changes: Pick<Changes, 'files' | 'working'>): ShownFile[] {
  return [
    ...changes.files.map((change) => ({ change, task: null })),
    ...(changes.working ?? []).flatMap((task) => task.files.map((change) => ({ change, task }))),
  ];
}

/** What the page shows: the person's pick, also once its task has finished,
 *  else the file a link named, else the first one. */
export function openFile(files: readonly ShownFile[], picked: { path: string; task: string | null } | null, focus: string | null): ShownFile | null {
  const at = (path: string) => files.find((f) => f.change.path === path);
  return (
    (picked && (files.find((f) => f.change.path === picked.path && (f.task?.task_id ?? null) === picked.task) ?? at(picked.path))) ||
    (focus && at(focus)) ||
    files[0] ||
    null
  );
}

const ASSET = /\.(html?|svg|png|jpe?g|webp|gif|pdf)$/i;
/** A mockup or picture: it opens as what it looks like, not as a diff. */
export const isAsset = (f: ShownFile): boolean => f.change.status !== 'deleted' && ASSET.test(f.change.path);
/** The mockups and pictures among the changes, finished ones first. */
export const assetsOf = (files: readonly ShownFile[]): ShownFile[] => files.filter(isAsset);

/** What an HTML page may use and `GET …/file` serves. */
const PART = /\.(html?|css|m?js|svg|png|jpe?g|webp|gif|woff2?|ttf|otf)$/i;
/** The files a page of `task` (null: of the branch) can load and link to, each
 *  with the task to read it from: that task's own version, else the branch's. */
export function pageParts(files: readonly ShownFile[], task: string | null): Map<string, string | null> {
  const parts = new Map<string, string | null>();
  // Finished ones come first, so the task's version replaces them.
  for (const f of files) {
    const of = f.task?.task_id ?? null;
    if ((of !== null && of !== task) || !PART.test(f.change.path)) continue;
    if (f.change.status === 'deleted') parts.delete(f.change.path);
    else parts.set(f.change.path, of);
  }
  return parts;
}

// ── Viewed ticks (local, per item) ──────────────────────────────────────

const VIEWED_KEY = (itemId: string) => `otto.factory.viewed.${itemId}`;
/** A tick is pinned to the file's +/- counts, so a new change to it clears it. */
export const viewedSig = (f: Pick<FactoryFileChange, 'path' | 'additions' | 'deletions'>): string => `${f.path}:${f.additions}:${f.deletions}`;

export function readViewed(itemId: string, store: Pick<Storage, 'getItem'> | null = globalStore()): Set<string> {
  let raw: string | null | undefined = null;
  try {
    raw = store?.getItem(VIEWED_KEY(itemId));
  } catch {
    /* blocked storage: no ticks */
  }
  const arr = safeJsonParse<unknown>(raw, []);
  return new Set(Array.isArray(arr) ? arr.filter((x): x is string => typeof x === 'string') : []);
}
export function writeViewed(itemId: string, viewed: ReadonlySet<string>, store: Pick<Storage, 'setItem'> | null = globalStore()): void {
  try {
    store?.setItem(VIEWED_KEY(itemId), JSON.stringify([...viewed]));
  } catch {
    /* storage full or blocked: the ticks stay for this visit */
  }
}
function globalStore(): Storage | null {
  return typeof localStorage === 'undefined' ? null : localStorage;
}
