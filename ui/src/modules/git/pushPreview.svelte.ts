// The toolbar and the Changes pane show the same destination. Share one
// preview while either is visible. A push itself always resolves a fresh
// target (including the source SHA and lease) immediately before preflight.
import { untrack } from 'svelte';
import { gitApi } from '../../lib/api/git';
import type { PushTarget } from '../../lib/api/types';

const previews = new Map<string, { request: Promise<PushTarget>; readers: number }>();

interface Scope {
  repoId: string;
  branch: string;
  upstream: string | null;
  enabled: boolean;
}

export function createPushPreview(read: () => Scope): () => PushTarget | null {
  let target = $state.raw<PushTarget | null>(null);
  // Replacing the status object without changing branch used to cancel the
  // in-flight reply and then skip its replacement as a duplicate.
  const key = $derived.by(() => {
    const { repoId, branch, upstream, enabled } = read();
    return enabled && branch && branch !== '(detached)' ? `${repoId}\0${branch}\0${upstream ?? ''}` : '';
  });
  $effect(() => {
    target = null;
    const id = key;
    if (!id) return;
    const { repoId, branch } = untrack(read);
    const entry = previews.get(id) ?? { request: gitApi.pushTarget(repoId), readers: 0 };
    previews.set(id, entry);
    entry.readers++;
    let live = true;
    entry.request.then((pt) => {
      if (live && pt.branch === branch) target = pt;
    }, () => {
      if (previews.get(id) === entry) previews.delete(id);
    });
    return () => {
      live = false;
      if (--entry.readers === 0 && previews.get(id) === entry) previews.delete(id);
    };
  });
  return () => target;
}
