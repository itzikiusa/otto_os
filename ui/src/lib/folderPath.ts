// A path typed or pasted into a search box: is it one, and what is there?
// Shared by the folder picker's filter and Factory's repository search, so
// both take a path the same way and say the same four things about it (it
// exists, it is a file, it does not exist, it is not allowed).
import type { FsStat } from './api/types';
import { resolveJump } from './components/folderNavigation.ts';
import { statPath } from './folderCheck.ts';

/** `text` as an absolute or `~` path, or null when it is just words. Takes
 *  what a terminal or Finder copies: quotes, `\ ` escapes, `file://`. With
 *  `current` a relative path (`src/api`, `../x`) counts too. */
export function typedPath(text: string, current?: string): string | null {
  let t = text.trim();
  const quoted = /^(["'])(.*)\1$/.exec(t);
  if (quoted) t = quoted[2].trim();
  else t = t.replace(/\\([ ()&'"[\]$!;])/g, '$1');
  if (/^file:\/\//i.test(t)) {
    t = t.replace(/^file:\/\/(localhost)?/i, '');
    try {
      t = decodeURIComponent(t);
    } catch {
      /* A stray % stays as typed. */
    }
  }
  if (t.startsWith('/') || t === '~' || t.startsWith('~/')) return resolveJump(t, '/');
  return current && t.includes('/') && !/^[a-z][a-z0-9+.-]*:\/\//i.test(t) ? resolveJump(t, current) : null;
}

export type PathCheck =
  | { state: 'folder'; path: string; git: boolean }
  | { state: 'file'; path: string }
  | { state: 'missing' }
  | { state: 'denied'; reason: string }
  | { state: 'failed'; reason: string };

/** What is at `path` on the daemon's machine. `get` = `(url) => api.get(url)`. */
export async function checkPath(path: string, get: (url: string) => Promise<unknown>): Promise<PathCheck> {
  try {
    const st = (await get(`${statPath(path)}&allow_missing=true`)) as FsStat;
    if (st.exists === false) return { state: 'missing' };
    return st.is_dir ? { state: 'folder', path: st.path, git: st.is_git_repo } : { state: 'file', path: st.path };
  } catch (e) {
    const status = (e as { status?: unknown } | null)?.status;
    const reason = reasonOf(e);
    if (status === 403) return { state: 'denied', reason };
    if (status === 404) return { state: 'missing' };
    return { state: 'failed', reason };
  }
}

/** One sentence for a path that can't be chosen. */
export function pathProblem(c: PathCheck): string | null {
  switch (c.state) {
    case 'missing':
      return 'This folder does not exist. Check the path.';
    case 'file':
      return 'This is a file, not a folder.';
    case 'denied':
      return `Not allowed: ${sentence(c.reason || 'you can’t open this folder')}`;
    case 'failed':
      return `Couldn’t check this folder. ${sentence(c.reason || 'Try again')}`;
    default:
      return null;
  }
}
/** The daemon's reason without its error kind ("forbidden: …"). */
export const reasonOf = (e: unknown): string => (e instanceof Error ? e.message.replace(/^(forbidden|invalid|not found|upstream|conflict|internal):\s*/i, '') : '');
export const sentence = (s: string): string => (/[.!?]$/.test(s) ? s : `${s}.`);
