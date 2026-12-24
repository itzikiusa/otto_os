// Path links, wired: which folders a session's printed paths are tried
// against, asking the daemon (`POST /fs/resolve`, falling back to `GET /fs/stat`),
// and what a click or the link menu does with the answer. The terminal
// (Terminal.svelte) and the chat / Threads markdown (Markdown.svelte,
// ToolStep.svelte) all come here, so a path resolves the same way wherever it
// was printed.
import { api, baseUrl } from '../api/client';
import type { FsResolveRequest, FsResolveResponse, FsStat, Repo } from '../api/types';
import { copyWithToast } from '../clipboard';
import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
import { isEmbedded, isDesktopApp } from '../desktop';
import { statPath } from '../folderCheck';
import { isLoopbackHost } from '../prefetchGate';
import { openFile } from '../stores/openfile.svelte';
import { ws } from '../stores/workspace.svelte';
import { toasts } from '../toast.svelte';
import { toastError } from '../toastError';
import {
  PathResolveCache,
  notFoundDetail,
  orderRoots,
  resolvePathRef,
  type BatchResolveResult,
  type PathRef,
  type PathResolution,
  type StatAnswer,
} from './resolve';

/** Where a link was printed: the session (PTY or runtime thread) and the
 *  folder it started in. Anything unknown is simply skipped. */
export interface PathLinkTarget {
  sessionId?: string | null;
  cwd?: string | null;
  workspaceId?: string | null;
  extraRoots?: readonly (string | null | undefined)[];
}

/** Svelte context key: a host that renders chat markdown without the
 *  conversation view (a Threads runtime thread) hands in `() => PathLinkTarget`
 *  so its file references resolve against THAT thread's folders. */
export const PATH_LINK_CTX = 'pathLinkTarget';

/** A parsed link (a TerminalLink, a chat file-ref): its path may be absent. */
export type PathLinkRef = {
  path?: string;
  resolvedPath?: string;
  isDir?: boolean;
  matches?: string[];
  line?: number;
  endLine?: number;
  col?: number;
  endCol?: number;
};

/** How the host shows a resolved FILE (the chat's in-place preview); the
 *  default is the side panel's Files viewer. */
export interface PathLinkOpts {
  openFileLabel?: string;
  openFile?: (path: string, line?: number, col?: number) => void;
  /** Where the click was: a name that fits several files asks which there. */
  at?: { clientX: number; clientY: number };
}

// A paired editor can override where the conversation opens a file. Capture
// its owner at activation, before the asynchronous path lookup starts.
export const PATH_LINK_OPTS_CTX = Symbol('pathLinkOptions');

/** `/fs/stat` as a resolver answer: `exists: false` or 404/400 = missing;
 *  403 (a folder only a session route may read), 409/502 (busy) or offline = no answer. */
async function statViaApi(path: string): Promise<StatAnswer> {
  try {
    const st = await api.get<FsStat & { exists?: boolean }>(`${statPath(path)}&allow_missing=1`);
    if (st.exists === false) return 'missing';
    return { kind: st.is_dir ? 'dir' : 'file', path: st.path };
  } catch (e) {
    const status = (e as { status?: unknown } | null)?.status;
    return status === 404 || status === 400 ? 'missing' : 'unknown';
  }
}

// Registered repos per workspace, fetched on demand and kept briefly.
const REPO_TTL_MS = 30_000;
const repoCache = new Map<string, { at: number; paths: Promise<string[]> }>();
function workspaceRepoPaths(workspaceId: string): Promise<string[]> {
  const hit = repoCache.get(workspaceId);
  if (hit && Date.now() - hit.at < REPO_TTL_MS) return hit.paths;
  const paths = api
    .get<Repo[]>(`/workspaces/${encodeURIComponent(workspaceId)}/repos`)
    .then((repos) => repos.map((r) => r.path).filter(Boolean))
    .catch(() => [] as string[]);
  repoCache.set(workspaceId, { at: Date.now(), paths });
  return paths;
}

// Memoize `pathLinkRoots` for hot hover/render lookups (`getCachedPathLink`) so
// we don't rescan `ws.workspaces` or re-allocate roots arrays on every link.
interface RootsMemoEntry {
  session: unknown;
  workspaces: unknown;
  cwd: string;
  roots: string[];
  more: () => Promise<string[]>;
}
const ROOTS_MEMO_MAX = 64;
const rootsMemo = new Map<string, RootsMemoEntry>();

/** The candidate roots, in order: the session's folder, extraRoots and
 *  `meta.extra_dirs` now; the repo holding that folder, the workspace's other
 *  repos and the workspace folder on demand. */
export function pathLinkRoots(target: PathLinkTarget): { cwd: string; roots: string[]; more: () => Promise<string[]> } {
  const session = ws.getSession(target.sessionId ?? null);
  const workspaceId = target.workspaceId ?? session?.workspace_id ?? ws.currentId ?? null;
  const extraRootsKey = target.extraRoots?.length ? target.extraRoots.join('\x1f') : '';
  const memoKey = `${target.sessionId ?? ''}\0${target.cwd ?? ''}\0${workspaceId ?? ''}\0${extraRootsKey}`;
  const hit = rootsMemo.get(memoKey);
  if (hit && hit.session === session && hit.workspaces === ws.workspaces) {
    return { cwd: hit.cwd, roots: hit.roots, more: hit.more };
  }
  const cwd = (target.cwd || session?.cwd || '').replace(/\/+$/, '');
  const extra = session?.meta?.extra_dirs;
  const extraDirs = Array.isArray(extra) ? extra.filter((d): d is string => typeof d === 'string') : [];
  const wsRoot = ws.workspaces.find((w) => w.id === workspaceId)?.root_path ?? null;
  const roots = orderRoots([cwd], target.extraRoots ?? [], extraDirs, [wsRoot]);
  const more = async (): Promise<string[]> => {
    const repos = workspaceId ? await workspaceRepoPaths(workspaceId) : [];
    const own = repos.filter((r) => cwd === r || cwd.startsWith(`${r.replace(/\/+$/, '')}/`)).sort((a, b) => b.length - a.length);
    return orderRoots(own, repos, [wsRoot]).filter((r) => !roots.includes(r));
  };
  if (rootsMemo.size >= ROOTS_MEMO_MAX) {
    const oldest = rootsMemo.keys().next().value;
    if (oldest !== undefined) rootsMemo.delete(oldest);
  }
  rootsMemo.set(memoKey, { session, workspaces: ws.workspaces, cwd, roots, more });
  return { cwd, roots, more };
}

// Shared 512-entry LRU cache + in-flight deduplication across terminal hover,
// chat Markdown verification, and click resolution.
const batchCache = new PathResolveCache();
let resolveEndpointUnavailable = false;

async function batchResolveViaApi(req: FsResolveRequest): Promise<BatchResolveResult[]> {
  if (!resolveEndpointUnavailable) {
    try {
      const resp = await api.post<FsResolveResponse>('/fs/resolve', req);
      if (resp && Array.isArray(resp.results)) return resp.results;
    } catch (e) {
      const status = (e as { status?: unknown } | null)?.status;
      if (status === 404 || status === 405) {
        resolveEndpointUnavailable = true;
      } else {
        throw e;
      }
    }
  }
  // Fallback for older daemons without `POST /fs/resolve`: per-candidate `/fs/stat`.
  const allRoots = orderRoots([req.cwd], req.roots ?? []);
  return Promise.all(
    req.candidates.map(async (candidate): Promise<BatchResolveResult> => {
      const res = await resolvePathRef({ path: candidate }, allRoots, statViaApi);
      if (res.found && res.verified) {
        return { candidate, exists: true, path: res.path, is_dir: res.dir };
      }
      return { candidate, exists: false, is_dir: false };
    }),
  );
}

const isAbsolute = (path: string): boolean => path.startsWith('/') || path === '~' || path.startsWith('~/');

// The workspace's other repositories, once a lookup has fetched them, so that
// a cached answer from them is found again without waiting.
const extraRoots = new WeakMap<object, string[]>();
const NO_ROOTS: string[] = [];

/** Ask for `paths`: the session's own folders first (with the daemon looking
 *  names up in its repositories), then the workspace's other repositories. */
async function lookUp(paths: readonly string[], target: PathLinkTarget, retryMiss = false): Promise<{ answers: Map<string, BatchResolveResult>; extra: string[] }> {
  const { cwd, roots, more } = pathLinkRoots(target);
  const scope = target.sessionId ?? '';
  const ask = (candidates: readonly string[], rootSet: string[], from?: string) => batchCache.resolveBatch(candidates, {
    retryMiss, cwd: from || undefined, roots: rootSet, scope,
    batchResolve: (req) => batchResolveViaApi(scope ? { ...req, search: true, session_id: scope } : req),
  });
  const answers = await ask(paths, roots, cwd);
  const missing = scope ? paths.filter((p) => !answers.get(p)?.exists && !isAbsolute(p)) : [];
  if (!missing.length) return { answers, extra: NO_ROOTS };
  const extra = await more().catch(() => NO_ROOTS);
  extraRoots.set(roots, extra);
  if (extra.length) for (const [path, hit] of await ask(missing, extra)) if (hit.exists) answers.set(path, hit);
  return { answers, extra };
}

/** Synchronous cache lookup (0 ms) for hover/render hot paths. */
export function getCachedPathLink(candidate: string, target: PathLinkTarget): BatchResolveResult | null {
  if (!candidate) return null;
  const { cwd, roots } = pathLinkRoots(target);
  const scope = target.sessionId ?? '';
  const own = batchCache.getCached(cwd, roots, candidate, scope);
  if (!own || own.exists || !scope || isAbsolute(candidate)) return own;
  const extra = extraRoots.get(roots);
  if (!extra) return null;
  return extra.length ? batchCache.getCached('', extra, candidate, scope) : own;
}

/** Verify a batch of candidate paths (one daemon call, a second one for what
 *  only another repository of the workspace may have), with an LRU cache and
 *  in-flight dedupe. */
export async function resolvePathLinksBatch(
  candidates: readonly string[],
  target: PathLinkTarget,
): Promise<Map<string, BatchResolveResult>> {
  const unique = Array.from(new Set(candidates.filter(Boolean)));
  return unique.length ? (await lookUp(unique, target)).answers : new Map();
}

export async function resolvePathLink(link: PathLinkRef, target: PathLinkTarget, retryMiss = false): Promise<PathResolution> {
  const at = { line: link.line, endLine: link.endLine, col: link.col, endCol: link.endCol };
  if (link.resolvedPath) return { found: true, path: link.resolvedPath, dir: !!link.isDir, ...at, verified: true, matches: link.matches };
  const path = link.path ?? '';
  if (!path) return { found: false, path: '', tried: [] };
  const { answers, extra } = await lookUp([path], target, retryMiss);
  const hit = answers.get(path);
  if (hit?.exists && hit.path) return { found: true, path: hit.path, dir: hit.is_dir, ...at, verified: true, matches: hit.matches };
  const tried = isAbsolute(path) ? [path] : [...pathLinkRoots(target).roots, ...extra].map((r) => `${r}/${path}`);
  return { found: false, path, tried };
}

/** Finder exists only in the desktop app talking to THIS Mac's daemon (paths
 *  are on the daemon host); a browser, a phone or a remote daemon hides it. */
export function canRevealInFinder(): boolean {
  if (!isDesktopApp || isEmbedded) return false;
  try {
    return isLoopbackHost(new URL(baseUrl(), location.href).hostname);
  } catch {
    return false;
  }
}

export async function revealInFinder(path: string): Promise<void> {
  try {
    const { invoke } = await import('#desktop/core');
    await invoke('plugin:opener|reveal_item_in_dir', { paths: [path] });
  } catch (e) {
    toastError('Couldn’t show it in Finder', e);
  }
}

function notFound(res: { path: string; tried: string[] }): void {
  toasts.push('warn', `Not found: ${res.path}`, notFoundDetail(res), 8000, {
    action: { label: 'Copy path', run: () => void copyWithToast(res.path, 'the path') },
  });
}

/** Hover text of a link the daemon has found. */
export function pathLinkTitle(path: string, dir?: boolean, matches?: readonly string[]): string {
  if (matches && matches.length > 1) return `${matches.length < 20 ? matches.length : 'Many'} ${dir ? 'folders' : 'files'} have this name — click to choose`;
  return `${path}${dir ? ' (folder)' : ''} — right-click for more`;
}

/** One menu row per file a name fits, each named by the part that differs. */
function matchItems(res: PathResolution & { found: true }, opts: PathLinkOpts): MenuItem[] {
  const paths = res.matches ?? [];
  const parts = paths.map((p) => p.split('/'));
  let shared = 0;
  while (parts.every((p) => p.length > shared + 1 && p[shared] === parts[0][shared])) shared++;
  return paths.map((path, i) => ({
    label: parts[i].slice(shared).join('/'), icon: res.dir ? 'folder' : 'file', title: path,
    action: () => openResolved({ ...res, path, matches: undefined }, opts),
  }));
}

/** Show a resolved link: a file in the viewer, a folder in the side panel, and
 *  a name that fits several of them as a menu to choose from. */
export function openResolved(res: PathResolution, opts: PathLinkOpts = {}): void {
  if (!res.found) notFound(res);
  else if (res.matches && res.matches.length > 1) {
    const at = opts.at ?? { clientX: window.innerWidth / 2, clientY: window.innerHeight / 3 };
    ctxMenu.show(new MouseEvent('contextmenu', { clientX: at.clientX, clientY: at.clientY }), matchItems(res, opts));
  } else if (res.dir) openFile.openDir(res.path);
  else if (opts.openFile) opts.openFile(res.path, res.line, res.col);
  else openFile.open(res.path, res.line, res.col);
}

/** Where a chooser for this link opens: the click, or under the link for a
 *  keyboard press. */
export function linkPoint(e: Event, link: Element): { clientX: number; clientY: number } {
  if (e instanceof MouseEvent && (e.clientX || e.clientY)) return { clientX: e.clientX, clientY: e.clientY };
  const box = link.getBoundingClientRect();
  return { clientX: box.left, clientY: box.bottom };
}

// A slow lookup must never win over the next click or a context switch.
let activation = 0;
function currentContext(): string {
  return JSON.stringify([baseUrl(), location.hash, ws.currentId, ws.activeThreadId, ws.activeSessionId]);
}

/** A plain click: resolve against the session's folders, then open. */
export async function activatePathLink(ref: PathLinkRef, target: PathLinkTarget, opts: PathLinkOpts = {}): Promise<void> {
  const ticket = ++activation;
  const owner = currentContext();
  // The event's position is gone once its handlers have run.
  if (opts.at) opts = { ...opts, at: { clientX: opts.at.clientX, clientY: opts.at.clientY } };
  const result = await resolvePathLink(ref, target, true);
  if (ticket === activation && owner === currentContext()) openResolved(result, opts);
}

/** The menu rows for a resolved link (exported for tests). */
export function pathLinkMenuItems(res: PathResolution, opts: PathLinkOpts, finder: boolean): MenuItem[] {
  const copy: MenuItem = { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(res.path, 'the path') };
  if (!res.found) {
    return [{ label: `Not found · ${notFoundDetail(res)}`, icon: 'warning', disabled: true, title: res.tried.join('\n') }, copy];
  }
  if (res.matches && res.matches.length > 1) {
    return matchItems(res, opts).map((row, i) => ({ ...row, action: undefined, children: pathLinkMenuItems({ ...res, path: res.matches![i], matches: undefined }, opts, finder) }));
  }
  const items: MenuItem[] = res.dir
    ? [{ label: 'Open in side panel', icon: 'folder', action: () => openFile.openDir(res.path) }]
    : [{ label: opts.openFile ? opts.openFileLabel ?? 'Preview' : 'Open in side panel', icon: opts.openFile ? 'eye' : 'file', action: () => openResolved(res, opts) }];
  if (!res.dir && opts.openFile) items.push({ label: 'Reveal in side panel', icon: 'folder', action: () => openFile.open(res.path, res.line, res.col) });
  if (finder) items.push({ label: 'Show in Finder', icon: 'external', action: () => void revealInFinder(res.path) });
  items.push({ separator: true }, copy);
  return items;
}

/** Right-click on a link: the menu, opened where the click was once the
 *  link is resolved. From the keyboard (⇧F10 / context-menu key) it hangs
 *  under `anchor`, the link itself. */
export function showPathLinkMenu(e: MouseEvent, ref: PathLinkRef, target: PathLinkTarget, opts: PathLinkOpts = {}, anchor?: Element | null): void {
  e.preventDefault();
  e.stopPropagation();
  const keyboard = e.detail === 0 && e.clientX === 0 && e.clientY === 0;
  const at = { clientX: e.clientX, clientY: e.clientY };
  const ticket = ++activation;
  const owner = currentContext();
  void resolvePathLink(ref, target).then((res) => {
    if (ticket !== activation || owner !== currentContext() || (anchor && !anchor.isConnected)) return;
    const items = pathLinkMenuItems(res, opts, canRevealInFinder());
    if (keyboard && anchor?.isConnected) ctxMenu.showAt(anchor, items);
    else ctxMenu.show(new MouseEvent('contextmenu', at), items);
  });
}

/** Hover text: the printed path at once, the resolved one when known. */
export function hoverPathLink(ref: PathLinkRef, target: PathLinkTarget, apply: (title: string) => void): void {
  if (!ref.path) return;
  if (ref.resolvedPath) {
    apply(pathLinkTitle(ref.resolvedPath, ref.isDir, ref.matches));
    return;
  }
  apply(ref.path);
  void resolvePathLink(ref, target).then((res) => {
    apply(res.found ? pathLinkTitle(res.path, res.dir, res.matches) : `${ref.path} — not found`);
  });
}
