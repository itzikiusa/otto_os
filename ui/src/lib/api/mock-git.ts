import type { BranchInfo, CommitInfo, RefsResp, DiffResp, PushTarget, RepoStatusResp } from './types';

/** File requests are scoped on the daemon, including a rename's previous name. */
export function mockSelectedDiff(diff: DiffResp, path: string | null): DiffResp {
  if (!path) return diff;
  return { ...diff, files: diff.files.filter((file) => file.path === path || file.old_path === path) };
}

export function mockPushTarget(status: RepoStatusResp, sha: string): PushTarget {
  return {
    branch: status.branch, source_sha: sha, remote: 'origin',
    destination_ref: 'refs/heads/' + status.branch, destination_hash: 'mock-origin',
    upstream_hash: status.upstream ?? '', remote_sha: null,
  };
}

// Give branches real tips from the fixture, so the graph and the tree agree.
export function mockRefs(branches: BranchInfo[], log: CommitInfo[]): RefsResp {
  const local = branches.map((b, i) => ({ ...b, remote: false, sha: log[i]?.sha }));
  const remote = local.flatMap((b) => b.upstream ? [{ name: b.upstream, upstream: null, remote: true, is_current: false, sha: b.sha }] : []);
  return { local, remote, tags: [] };
}
