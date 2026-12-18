// Story → development links (backlog E1/E2). Pure.
//
// Identity: a repository is its canonical id + workspace + path, never its
// name. A Jira branch is tied to a repository automatically only when the
// branch URL matches exactly one registered repository's remote; a name-only
// or ambiguous match is shown as "needs a choice" — two repositories named
// alike never exchange links. A person's correction (pick, or remove) is kept
// per person and story, survives reloads and workspace switches, and is
// re-checked against the live repository list (a repository that is gone or
// no longer visible shows as a lost link, never as a silent re-match).

import { safeJsonParseObject } from '../../../lib/safeJson.ts';
export type RepoRef = { id: string; workspace_id: string; name: string; path: string; remote_url: string | null };
export type JiraBranch = { name: string; url: string; repo: string };
export type JiraPr = { id: string; name: string; url: string; status: string; repo: string };

export type Correction = { repoId: string; workspaceId: string; path: string; at: number } | { removed: true; at: number };
export type Corrections = Record<string, Correction>;

export type LinkRow = {
  key: string;
  branch: JiraBranch;
  state: 'matched' | 'picked' | 'choose' | 'lost' | 'removed';
  repo: RepoRef | null;
  candidates: RepoRef[];
  /** Why it is in this state, in plain words. */
  why: string;
};

export const branchKey = (b: Pick<JiraBranch, 'repo' | 'name'>) => JSON.stringify([b.repo, b.name]);
export const storeKey = (user: string, story: string) => 'otto.storyLinks.v1.' + JSON.stringify([user, story]);

const CUT = /\/(?:-\/|tree\/|src\/|branch\/|branches\/|pull\/|pulls\/|pull-requests\/|merge_requests\/|commits?\/|blob\/).*$/;
/** host/owner/name of a remote or web URL ("git@h:o/n.git", "https://u@h/o/n/tree/x" → "h/o/n"). */
export function repoAddress(url: string | null | undefined): string | null {
  if (!url) return null;
  let s = url.trim().toLowerCase();
  const ssh = s.match(/^(?:ssh:\/\/)?[^@/\s]+@([^:/\s]+)[:/](.+)$/);
  if (ssh) s = ssh[1] + '/' + ssh[2];
  else s = s.replace(/^[a-z+]+:\/\//, '').replace(/^[^@/]+@/, '');
  s = s.replace(/[?#].*$/, '').replace(CUT, '').replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = s.split('/').filter(Boolean);
  if (parts.length < 3) return null;
  parts[0] = parts[0].replace(/:\d+$/, '');
  return parts.join('/');
}

export function correctionsOf(raw: string | null): Corrections {
  if (!raw) return {};
  try {
    const v = safeJsonParseObject<{ v?: number; entries?: Record<string, unknown> }>(raw, {});
    if (v?.v !== 1 || !v.entries || typeof v.entries !== 'object') return {};
    const out: Corrections = {};
    for (const [k, c] of Object.entries(v.entries).slice(0, 200)) {
      const o = c as Record<string, unknown>;
      if (!o || typeof o.at !== 'number' || k.length > 600) continue;
      if (o.removed === true) out[k] = { removed: true, at: o.at };
      else if (typeof o.repoId === 'string' && typeof o.workspaceId === 'string' && typeof o.path === 'string') out[k] = { repoId: o.repoId, workspaceId: o.workspaceId, path: o.path, at: o.at };
    }
    return out;
  } catch { return {}; }
}
export const serialize = (c: Corrections) => JSON.stringify({ v: 1, entries: c });

/** Every Jira branch resolved against the visible repositories and the person's corrections. */
export function resolve(branches: JiraBranch[], repos: RepoRef[], corrections: Corrections): LinkRow[] {
  const byRemoteMap = new Map<string, RepoRef[]>();
  const byNameMap = new Map<string, RepoRef[]>();
  const byExactMap = new Map<string, RepoRef>();
  for (const r of repos) {
    byExactMap.set(`${r.id}\0${r.workspace_id}\0${r.path}`, r);
    const rAddr = repoAddress(r.remote_url);
    if (rAddr) {
      const list = byRemoteMap.get(rAddr);
      if (list) list.push(r); else byRemoteMap.set(rAddr, [r]);
    }
    const nameKey = r.name.toLowerCase();
    const seenKeys = new Set<string>([nameKey]);
    if (rAddr) {
      let slash = rAddr.indexOf('/');
      while (slash !== -1 && slash + 1 < rAddr.length) {
        seenKeys.add(rAddr.slice(slash + 1));
        slash = rAddr.indexOf('/', slash + 1);
      }
    }
    for (const k of seenKeys) {
      const list = byNameMap.get(k);
      if (list) list.push(r); else byNameMap.set(k, [r]);
    }
  }
  return branches.map((branch) => {
    const key = branchKey(branch);
    const addr = repoAddress(branch.url);
    const byRemote = addr ? (byRemoteMap.get(addr) ?? []) : [];
    const byName = byNameMap.get(branch.repo.toLowerCase()) ?? [];
    const candidates = byRemote.length ? byRemote : byName;
    const c = corrections[key];
    if (c && 'removed' in c) return { key, branch, state: 'removed', repo: null, candidates, why: 'You removed this link.' };
    if (c) {
      const repo = byExactMap.get(`${c.repoId}\0${c.workspaceId}\0${c.path}`) ?? null;
      return repo
        ? { key, branch, state: 'picked', repo, candidates, why: 'You picked this repository.' }
        : { key, branch, state: 'lost', repo: null, candidates, why: 'The repository you picked is gone, moved or no longer visible to you. Pick again or remove the link.' };
    }
    if (byRemote.length === 1) return { key, branch, state: 'matched', repo: byRemote[0], candidates, why: 'Matched by the repository’s remote.' };
    const why = byRemote.length > 1
      ? byRemote.length + ' repositories share this remote — pick the one you work in.'
      : byName.length > 1
        ? byName.length + ' repositories are named “' + branch.repo + '” — pick the right one.'
        : byName.length === 1
          ? 'Only the name matches (“' + branch.repo + '”), not the remote — confirm it is the right repository.'
          : 'No registered repository matches “' + branch.repo + '”.';
    return { key, branch, state: 'choose', repo: null, candidates, why };
  });
}

export function pick(c: Corrections, key: string, repo: RepoRef, now: number): Corrections {
  return { ...c, [key]: { repoId: repo.id, workspaceId: repo.workspace_id, path: repo.path, at: now } };
}
export const remove = (c: Corrections, key: string, now: number): Corrections => ({ ...c, [key]: { removed: true, at: now } });
export function restore(c: Corrections, key: string): Corrections { const { [key]: _, ...rest } = c; return rest; }

/** PR number from a forge URL (GitHub /pull/N, Bitbucket /pull-requests/N, GitLab /merge_requests/N). */
export function prNumber(url: string): number | null {
  const m = url.match(/\/(?:pull|pull-requests|merge_requests)\/(\d+)/);
  return m ? Number(m[1]) : null;
}
/** The open PR for a branch's repository (by repository address), if Jira lists one. */
export function prFor(row: LinkRow, prs: JiraPr[]): { number: number; status: string } | null {
  const addr = repoAddress(row.repo?.remote_url) ?? repoAddress(row.branch.url);
  for (const p of prs) {
    const n = prNumber(p.url);
    if (n && addr && repoAddress(p.url) === addr && (p.name.includes(row.branch.name) || p.status.toUpperCase() === 'OPEN')) return { number: n, status: p.status };
  }
  return null;
}

export const branchRoute = (repo: RepoRef, branch: string) => 'git/' + repo.id + '/graph/' + encodeURIComponent(branch);
export const prRoute = (repo: RepoRef, n: number) => 'git/' + repo.id + '/pr/' + n;

/** A story with no branch gets a draft only: a suggested name and a prompt to edit. */
export function draftFor(key: string, title: string): { branch: string; prompt: string } {
  const slug = title.toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40).replace(/-+$/, '');
  const k = key.trim().toUpperCase().replace(/[^A-Z0-9-]/g, '');
  return {
    branch: 'feature/' + [k, slug].filter(Boolean).join('-'),
    prompt: 'Work on ' + (k || 'this story') + ' — ' + title.trim() + '.\nRead the story first, propose a plan, and wait for my approval before changing files.',
  };
}
