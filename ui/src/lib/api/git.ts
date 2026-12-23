// Git API client — thin typed wrappers over the generic `api` helper for the
// `/repos/{id}/…` routes that more than one view calls (status, refs, push,
// checkout, stage, pull, pull requests). Mirrors docs/contracts/api.md (the
// "Git" section).
//
// One place builds these URLs so a route change is one edit. This is the RAW
// transport: what happens AFTER a mutation (store the fresh status, bump
// `refsRev` so an open graph re-syncs) is the git store's job
// (`git.push` / `git.checkout` / `git.pull` in lib/stores/git.svelte.ts) — call
// the store for a mutation, never this, unless you own that follow-up.

import { api } from './client';
import { plural } from '../plural';
import type {
  BlameResp,
  CheckoutReq,
  CommitDetail,
  PrDetail,
  PrListResp,
  PrState,
  PrSummary,
  PullReq,
  PullResp,
  PushReq,
  PushOutlook,
  PushTarget,
  RefsResp,
  RepoFileAtRevResp,
  Repo,
  RepoStatusResp,
} from './types';

const repo = (repoId: string): string => `/repos/${encodeURIComponent(repoId)}`;

/** Commit records never change: one read per (repo, sha), failures retried. */
const commitDetails = new Map<string, Promise<CommitDetail>>();

/** Raster images git stores as binary: shown as a before/after pair (G-112). */
export function isImagePath(path: string): boolean {
  return /\.(png|jpe?g|gif|webp|bmp|ico|avif)$/i.test(path);
}

/** `GET /repos/{id}/file/raw`: a blob's exact bytes at `rev`. */
export function rawFileUrl(repoId: string, path: string, rev: string): string {
  return `${repo(repoId)}/file/raw?path=${encodeURIComponent(path)}&rev=${encodeURIComponent(rev)}`;
}

/** A commit's whole message: subject, a blank line, then the body. */
/** One file's history from HEAD (not every branch — Blame beside it reads
 *  HEAD too), followed across renames. */
export function fileLogUrl(repoId: string, path: string, limit: number, skip = 0): string {
  return `/repos/${encodeURIComponent(repoId)}/log?limit=${limit}&skip=${skip}&follow=true&path=${encodeURIComponent(path)}`;
}

export function fullMessage(d: Pick<CommitDetail, 'subject' | 'body'>): string {
  return d.body ? `${d.subject}\n\n${d.body}` : d.subject;
}

/** `readRefs`: the refs, or why they couldn't be read. */
export type RefsRead = { refs: RefsResp; error: null } | { refs: null; error: unknown };

/** Cheap structural equality for a repo status — scalars first, then a light
 *  per-file signature. Lets `setStatus` skip no-op writes so a fetch that found
 *  nothing new doesn't recompute the `$derived` status / re-render the toolbar +
 *  tab chips every round. NOTE: this is load-bearing for ALL status propagation
 *  (manual fetch/pull/push/checkout/merge route through `setStatus` too), so keep
 *  it in lockstep with the `RepoStatusResp` shape — any newly-rendered field must
 *  be compared here or a real change could be silently suppressed. */
export function statusEq(a: RepoStatusResp, b: RepoStatusResp): boolean {
  if (
    a.branch !== b.branch ||
    a.upstream !== b.upstream ||
    a.ahead !== b.ahead ||
    a.behind !== b.behind ||
    (a.op_in_progress ?? null) !== (b.op_in_progress ?? null) ||
    !!a.untracked_truncated !== !!b.untracked_truncated ||
    (a.untracked_total ?? null) !== (b.untracked_total ?? null) ||
    a.changes.length !== b.changes.length
  ) {
    return false;
  }
  if (a.large_files !== b.large_files) {
    const paths = Object.keys(a.large_files ?? {});
    if (paths.length !== Object.keys(b.large_files ?? {}).length ||
        paths.some(path => a.large_files?.[path] !== b.large_files?.[path])) return false;
  }
  for (let i = 0; i < a.changes.length; i++) {
    const x = a.changes[i];
    const y = b.changes[i];
    if (
      x.path !== y.path ||
      x.orig_path !== y.orig_path ||
      x.kind !== y.kind ||
      x.xy !== y.xy ||
      x.staged !== y.staged ||
      x.unstaged !== y.unstaged
    ) {
      return false;
    }
  }
  return true;
}

/** "1 file needs resolution" / "3 files need resolution". */
export function needResolution(n: number): string {
  return `${plural(n, 'file')} ${n === 1 ? 'needs' : 'need'} resolution`;
}

/** Whether Otto can open pull requests for this repo: its remote is a
 *  supported forge. No remote, or an unrecognized host, can't. */
export function canOpenPrs(repo: Pick<Repo, 'forge' | 'remote_url'> | null | undefined): boolean {
  if (!repo || repo.forge === 'unrecognized') return false;
  return !!repo.forge || !!repo.remote_url;
}

/** What a finished pull says (one wording for the toolbar, the graph menus and
 *  the agent command). A pull whose merge conflicted comes back 200 with
 *  unmerged paths — not a failure: it needs the resolver. */
export function pullReport(r: PullResp): { tone: 'warn' | 'success'; title: string; body?: string } {
  const conflicts = r.status.changes.filter((c) => c.kind === 'conflicted').length;
  if (conflicts > 0) {
    return { tone: 'warn', title: 'Pulled with conflicts', body: r.note ?? `${needResolution(conflicts)} — open "Resolve conflicts"` };
  }
  return { tone: 'success', title: 'Pulled', body: r.note ?? undefined };
}

export const gitApi = {
  status: (repoId: string, opts?: { fresh?: boolean }): Promise<RepoStatusResp> =>
    api.get<RepoStatusResp>(`${repo(repoId)}/status${opts?.fresh ? '?fresh=true' : ''}`, undefined, { noDedupe: opts?.fresh }),
  fileAtRev: (
    repoId: string,
    path: string,
    rev = 'HEAD',
    signal?: AbortSignal,
  ): Promise<RepoFileAtRevResp> =>
    api.get<RepoFileAtRevResp>(
      `${repo(repoId)}/file?path=${encodeURIComponent(path)}&rev=${encodeURIComponent(rev)}`,
      signal,
    ),
  blame: (
    repoId: string,
    path: string,
    rev?: string,
    opts?: { signal?: AbortSignal; background?: boolean },
  ): Promise<BlameResp> =>
    (opts?.background ? api.bg : api).get<BlameResp>(
      `${repo(repoId)}/blame?path=${encodeURIComponent(path)}${rev ? `&rev=${encodeURIComponent(rev)}` : ''}`,
      opts?.signal,
    ),
  refs: (repoId: string): Promise<RefsResp> => api.get<RefsResp>(`${repo(repoId)}/refs`),
  commitDetail: (repoId: string, sha: string): Promise<CommitDetail> => {
    const key = `${repoId}:${sha}`;
    let p = commitDetails.get(key);
    if (!p) {
      p = api.get<CommitDetail>(`${repo(repoId)}/commits/${encodeURIComponent(sha)}`);
      p.catch(() => commitDetails.delete(key));
      if (commitDetails.size > 500) commitDetails.clear();
      commitDetails.set(key, p);
    }
    return p;
  },
  /** The one `/refs` loader with one error policy: never throws, a failure
   *  comes back as `error` (the raw cause — show it via `loadErrorText`), and
   *  each caller decides only what a miss means on its own screen. */
  readRefs: (repoId: string): Promise<RefsRead> =>
    api.get<RefsResp>(`${repo(repoId)}/refs`).then(
      (refs): RefsRead => ({ refs, error: null }),
      (error: unknown): RefsRead => ({ refs: null, error }),
    ),
  push: (repoId: string, body: PushReq = {}): Promise<RepoStatusResp> =>
    api.post<RepoStatusResp>(`${repo(repoId)}/push`, body),
  /** Local source, destination and lease. The toolbar and composer share a
   *  preview. An explicit push must read again after a commit completes. */
  pushTarget: (repoId: string): Promise<PushTarget> => api.get<PushTarget>(`${repo(repoId)}/push-target`, undefined, { noDedupe: true }),
  /** What a push sends and a force push drops (G-194, G-195; local-only). */
  pushOutlook: (repoId: string): Promise<PushOutlook> => api.get<PushOutlook>(`${repo(repoId)}/push-outlook`),
  checkout: (repoId: string, body: CheckoutReq): Promise<RepoStatusResp> =>
    api.post<RepoStatusResp>(`${repo(repoId)}/checkout`, body),
  stage: (repoId: string, paths: string[], stage = true): Promise<RepoStatusResp> =>
    api.post<RepoStatusResp>(`${repo(repoId)}/${stage ? 'stage' : 'unstage'}`, { paths }),
  pull: (repoId: string, body?: PullReq): Promise<PullResp> => api.post<PullResp>(`${repo(repoId)}/pull`, body),
  prs: {
    list: (repoId: string, state: PrState | 'all', page: number, perPage: number, signal?: AbortSignal): Promise<PrListResp> =>
      api.get<PrListResp>(`${repo(repoId)}/prs?state=${encodeURIComponent(state)}&page=${page}&per_page=${perPage}`, signal),
    get: (repoId: string, number: number): Promise<PrDetail> => api.get<PrDetail>(`${repo(repoId)}/prs/${number}`),
    create: (repoId: string, body: Record<string, unknown>): Promise<PrSummary> =>
      api.post<PrSummary>(`${repo(repoId)}/prs`, body),
  },
};
