// The Build view's diff: the daemon sends one file's unified `patch`
// (GET /factory/items/{id}/diff?path=); the shared DiffViewer reads the
// structured `DiffResp`. This turns the one into the other, and keeps the
// person's "viewed" ticks per item in localStorage. Pure (node:test).
import type { DiffLine, DiffResp, FileChangeStatus, Hunk } from '../../lib/api/types/git.ts';
import type { FactoryFileChange } from '../../lib/api/types/factory.ts';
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
export function fileTree(files: readonly FactoryFileChange[]): TreeRow[] {
  const rows: TreeRow[] = [];
  const seen = new Set<string>();
  for (const f of [...files].sort((a, b) => a.path.localeCompare(b.path))) {
    const parts = f.path.split('/');
    for (let i = 0; i < parts.length - 1; i++) {
      const dir = parts.slice(0, i + 1).join('/');
      if (seen.has(dir)) continue;
      seen.add(dir);
      rows.push({ kind: 'dir', name: parts[i], path: dir, depth: i });
    }
    rows.push({ kind: 'file', name: parts.at(-1) ?? f.path, path: f.path, depth: parts.length - 1, change: f });
  }
  return rows;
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
