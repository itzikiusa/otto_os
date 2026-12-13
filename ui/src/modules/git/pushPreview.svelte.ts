// The toolbar and the Changes pane show the same destination. Share one
// preview while either is visible. A push itself always resolves a fresh
// target (including the source SHA and lease) immediately before preflight.
import { untrack } from 'svelte';
import { gitApi } from '../../lib/api/git';
import { api } from '../../lib/api/client';
import type { PushTarget, RemoteInfo } from '../../lib/api/types';

const previews = new Map<string, { request: Promise<PushTarget | null>; readers: number }>();

interface Scope {
  repoId: string;
  branch: string;
  upstream: string | null;
  enabled: boolean;
  revision?: number;
}

// The saved repository URL can outlive the actual remote. With no
// upstream, check the current configuration before resolving a target.
// The toolbar and composer share this read even for a local-only repo.
async function resolvePreview({ repoId, upstream }: Scope): Promise<PushTarget | null> {
  if (!upstream && !(await api.get<RemoteInfo[]>(`/repos/${repoId}/remotes`)).length) return null;
  return gitApi.pushTarget(repoId);
}

export function createPushPreview(read: () => Scope) {
  let noRemote = $state(false);
  let target = $state.raw<PushTarget | null>(null);
  // Replacing the status object without changing branch used to cancel the
  // in-flight reply and then skip its replacement as a duplicate.
  const key = $derived.by(() => {
    const { repoId, branch, upstream, enabled, revision } = read();
    return enabled && branch && branch !== '(detached)' ? `${repoId}\0${branch}\0${upstream ?? ''}\0${revision ?? 0}` : '';
  });
  $effect(() => {
    target = null;
    noRemote = false;
    const id = key;
    if (!id) return;
    const scope = untrack(read);
    const entry = previews.get(id) ?? { request: resolvePreview(scope), readers: 0 };
    previews.set(id, entry);
    entry.readers++;
    let live = true;
    entry.request.then((pt) => {
      if (!live) return;
      noRemote = pt === null;
      if (pt?.branch === scope.branch) target = pt;
    }, () => {
      if (previews.get(id) === entry) previews.delete(id);
    });
    return () => {
      live = false;
      if (--entry.readers === 0 && previews.get(id) === entry) previews.delete(id);
    };
  });
  return { get target() { return target; }, get noRemote() { return noRemote; } };
}
