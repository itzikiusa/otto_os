import { untrack } from 'svelte';
import type { PushTarget } from '../../lib/api/types';

const previews = new Map<string, { request: Promise<PushTarget | null>; readers: number }>();

export interface Scope {
  repoId: string;
  branch: string;
  upstream: string | null;
  enabled: boolean;
  revision?: number;
}

export function pushPreviewState(
  read: () => Scope,
  resolvePreview: (scope: Scope) => Promise<PushTarget | null>,
) {
  let noRemote = $state(false);
  let stale = $state(false);
  let target = $state.raw<PushTarget | null>(null);
  // Replacing the status object without changing branch used to cancel the
  // in-flight reply and then skip its replacement as a duplicate.
  const destination = $derived.by(() => {
    const { repoId, branch, upstream, enabled } = read();
    return enabled && branch && branch !== '(detached)' ? `${repoId}\0${branch}\0${upstream ?? ''}` : '';
  });
  // A background refs refresh must not temporarily turn Ctrl+Enter into
  // Commit only. Keep the last label for the same destination while reading,
  // and discard it immediately when the branch, repository or upstream changes.
  const revision = $derived.by(() => read().revision ?? 0);
  let previous = '';
  $effect(() => {
    const owner = destination;
    if (!owner || previous !== owner) {
      stale = false;
      target = null;
      noRemote = false;
    }
    previous = owner;
    if (!owner) return;
    const id = `${owner}\0${revision}`;
    const scope = untrack(read);
    const entry = previews.get(id) ?? { request: resolvePreview(scope), readers: 0 };
    previews.set(id, entry);
    entry.readers++;
    let live = true;
    entry.request.then((pt) => {
      if (!live) return;
      stale = false;
      noRemote = pt === null;
      target = pt?.branch === scope.branch ? pt : null;
    }, () => {
      // Keep the last known destination on a transport failure. The push
      // flow independently resolves and compares the target before sending.
      if (live) stale = target !== null;
      if (previews.get(id) === entry) previews.delete(id);
    });
    return () => {
      live = false;
      if (--entry.readers === 0 && previews.get(id) === entry) previews.delete(id);
    };
  });
  return { get stale() { return stale; }, get target() { return target; }, get noRemote() { return noRemote; } };
}
