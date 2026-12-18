import { getCollator } from '../../../lib/intlCache.ts';
// Workspace `@file` mention typeahead + chip helpers for Composer.svelte.
import type { FsEntry } from '../../../lib/api/types';
import { browseWorkspaceFiles } from './api';

export interface MentionQuery {
  /** Path fragment typed after `@` (may be empty right after typing `@`). */
  query: string;
  /** Index of the `@` character in `text`. */
  start: number;
  /** Caret index where the mention token ends. */
  end: number;
}

export interface MentionEntry {
  name: string;
  relPath: string;
  absPath: string;
  isDir: boolean;
}

const MENTION_AT_CARET_RE = /(?:^|\s)@([\w./_-]*)$/;
const MENTION_CHIP_RE = /(?:^|\s)@([\w./_-]*[\w/_-])(?=\s|$|[.,;:!?])/g;
const IGNORED_DIRS = new Set([
  '.git',
  'node_modules',
  'target',
  'dist',
  'build',
  '.svelte-kit',
  '.next',
  '.turbo',
  '__pycache__',
]);

const CACHE_TTL_MS = 30_000;
const DIR_CACHE_MAX = 100;
const dirCache = new Map<string, { at: number; entries: FsEntry[] }>();
const inflightDirs = new Map<string, Promise<FsEntry[]>>();

function pruneDirCache(now: number): void {
  for (const [k, v] of dirCache) {
    if (now - v.at >= CACHE_TTL_MS) dirCache.delete(k);
  }
  while (dirCache.size > DIR_CACHE_MAX) {
    const oldest = dirCache.keys().next().value;
    if (oldest === undefined) break;
    dirCache.delete(oldest);
  }
}

function normRoot(root: string): string {
  return root.replace(/\/+$/, '');
}

function toRel(absPath: string, root: string): string {
  const base = normRoot(root);
  if (!base) return absPath;
  if (absPath === base) return '';
  return absPath.startsWith(`${base}/`) ? absPath.slice(base.length + 1) : absPath;
}

async function listDirCached(dirPath: string, signal?: AbortSignal): Promise<FsEntry[]> {
  const clean = normRoot(dirPath) || '/';
  const now = Date.now();
  const hit = dirCache.get(clean);
  if (hit && now - hit.at < CACHE_TTL_MS) {
    dirCache.delete(clean);
    dirCache.set(clean, hit);
    return hit.entries;
  }
  if (hit) dirCache.delete(clean);
  // Deduplicate concurrent in-flight directory listings so rapid typing never
  // triggers duplicate HTTP fetches for the same directory.
  let pending = inflightDirs.get(clean);
  if (!pending) {
    // Do not cancel the shared fetch on one caller's abort; the result warms
    // dirCache for the next keystroke and individual callers still observe signal.
    pending = browseWorkspaceFiles(clean)
      .then((res) => {
        const filtered = (res.entries ?? []).filter((e) => !IGNORED_DIRS.has(e.name) && !e.name.startsWith('.DS_Store'));
        const at = Date.now();
        dirCache.set(clean, { at, entries: filtered });
        if (dirCache.size > DIR_CACHE_MAX) pruneDirCache(at);
        return filtered;
      })
      .finally(() => {
        if (inflightDirs.get(clean) === pending) inflightDirs.delete(clean);
      });
    inflightDirs.set(clean, pending);
  }
  if (signal?.aborted) throw new DOMException('Aborted', 'AbortError');
  if (!signal) return pending;
  return new Promise<FsEntry[]>((resolve, reject) => {
    const onAbort = (): void => reject(new DOMException('Aborted', 'AbortError'));
    signal.addEventListener('abort', onAbort, { once: true });
    pending!.then(
      (entries) => {
        signal.removeEventListener('abort', onAbort);
        resolve(entries);
      },
      (err) => {
        signal.removeEventListener('abort', onAbort);
        reject(err);
      },
    );
  });
}

/** Detect an active `@path` mention immediately before `caret`. */
export function detectMentionAtCaret(text: string, caret: number): MentionQuery | null {
  if (caret < 1 || caret > text.length) return null;
  const head = text.slice(0, caret);
  const m = MENTION_AT_CARET_RE.exec(head);
  if (!m) return null;
  const query = m[1] ?? '';
  const atOffset = m[0].lastIndexOf('@');
  return {
    query,
    start: m.index + atOffset,
    end: caret,
  };
}

/** Extract unique `@rel/path` file mentions currently present in `text`. */
export function extractMentionedFiles(text: string): string[] {
  if (!text.includes('@')) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  MENTION_CHIP_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = MENTION_CHIP_RE.exec(text)) !== null) {
    const p = m[1]?.trim();
    if (p && !p.endsWith('/') && !seen.has(p)) {
      seen.add(p);
      out.push(p);
    }
  }
  return out;
}

/** Remove all `@relPath` occurrences from `text`, tidying adjacent spaces. */
export function removeMentionFromDraft(text: string, relPath: string): string {
  // Use the same greedy path match as the chip strip. A dot can belong
  // to a longer file name, and whitespace elsewhere may be pasted code.
  let out = '', cursor = 0;
  for (const match of text.matchAll(MENTION_CHIP_RE)) {
    if (match[1] !== relPath) continue;
    const end = match.index + match[0].length;
    const start = end - relPath.length - 1;
    out += text.slice(cursor, start);
    cursor = end;
    if (text[cursor] === ' ' && (!out || /\s$/.test(out))) cursor++;
    else if (out.endsWith(' ') && (cursor === text.length || /[\n.,;:!?]/.test(text[cursor]))) out = out.slice(0, -1);
  }
  return out + text.slice(cursor);
}

const MENTION_COLLATOR = getCollator();

/** Search workspace files/folders under `rootPath` for `@` typeahead. */
export async function searchWorkspaceFiles(
  rootPath: string,
  query: string,
  signal?: AbortSignal,
  limit = 24,
): Promise<MentionEntry[]> {
  const root = normRoot(rootPath);
  if (!root) return [];

  const cleanQuery = query.replace(/^\/+/, '');
  const slashIdx = cleanQuery.lastIndexOf('/');

  // Scoped folder path (`@ui/src/lib/te`) → browse that exact parent folder.
  if (slashIdx >= 0) {
    const dirRel = cleanQuery.slice(0, slashIdx);
    const leaf = cleanQuery.slice(slashIdx + 1).toLowerCase();
    const targetDir = dirRel ? `${root}/${dirRel}` : root;
    const entries = await listDirCached(targetDir, signal);
    const mapped: Array<{ entry: MentionEntry; starts: number }> = [];
    for (const e of entries) {
      const nameLower = e.name.toLowerCase();
      if (leaf && !nameLower.includes(leaf)) continue;
      mapped.push({
        entry: { name: e.name, relPath: toRel(e.path, root), absPath: e.path, isDir: e.is_dir },
        starts: nameLower.startsWith(leaf) ? 0 : 1,
      });
    }
    mapped.sort((a, b) => {
      if (a.starts !== b.starts) return a.starts - b.starts;
      if (a.entry.isDir !== b.entry.isDir) return a.entry.isDir ? -1 : 1;
      return MENTION_COLLATOR.compare(a.entry.name, b.entry.name);
    });
    return mapped.slice(0, limit).map((x) => x.entry);
  }

  // Flat query (`@` or `@comp`) → root entries + shallow top-level folders so
  // common files (`src/...`, `ui/...`) match immediately without typing `/`.
  const rootEntries = await listDirCached(root, signal);
  const pool = new Map<string, MentionEntry>();
  const addEntries = (entries: FsEntry[]) => {
    for (const e of entries) {
      const relPath = toRel(e.path, root);
      if (!relPath || pool.has(relPath)) continue;
      pool.set(relPath, { name: e.name, relPath, absPath: e.path, isDir: e.is_dir });
    }
  };
  addEntries(rootEntries);

  if (cleanQuery.length > 0) {
    const subDirs = rootEntries.filter((e) => e.is_dir).slice(0, 8);
    const nested = await Promise.all(
      subDirs.map((d) => listDirCached(d.path, signal).catch(() => [] as FsEntry[])),
    );
    for (const list of nested) addEntries(list);
  }

  const needle = cleanQuery.toLowerCase();
  const candidates: Array<{ entry: MentionEntry; nameStart: number; pathStart: number }> = [];
  for (const e of pool.values()) {
    if (needle) {
      const nameLower = e.name.toLowerCase();
      const pathLower = e.relPath.toLowerCase();
      if (!nameLower.includes(needle) && !pathLower.includes(needle)) continue;
      candidates.push({
        entry: e,
        nameStart: nameLower.startsWith(needle) ? 0 : 1,
        pathStart: pathLower.startsWith(needle) ? 0 : 1,
      });
    } else {
      candidates.push({ entry: e, nameStart: 0, pathStart: 0 });
    }
  }
  candidates.sort((a, b) => {
    if (needle) {
      if (a.nameStart !== b.nameStart) return a.nameStart - b.nameStart;
      if (a.pathStart !== b.pathStart) return a.pathStart - b.pathStart;
      if (a.entry.isDir !== b.entry.isDir) return a.entry.isDir ? 1 : -1;
    } else if (a.entry.isDir !== b.entry.isDir) {
      return a.entry.isDir ? -1 : 1;
    }
    return getCollator().compare(a.entry.relPath, b.entry.relPath);
  });
  return candidates.slice(0, limit).map((x) => x.entry);
}
