import { untrack } from 'svelte';
import { api, isAbortError } from '../../lib/api/client';
import type { DiffResp, RepoStatusResp } from '../../lib/api/types';
import { loadErrorText } from '../../lib/loadError';
import { git } from '../../lib/stores/git.svelte';

interface Revision {
  id: string;
  retry: number;
  working: number;
  refs: number;
}

/** The details card subscribes to this repository. Its watcher already
 *  debounces file writes and refreshes status. Read the selected diff again
 *  even when the list of modified files hasn't changed. */
export function threadChangesLive(opts: {
  repoId: () => string | undefined;
  path: () => string | null;
  retry: () => number;
  visible: () => boolean;
  reviewing: () => boolean;
}) {
  let status = $state.raw<RepoStatusResp | null>(null);
  let summary = $state.raw<Record<string, { added: number; deleted: number }>>({});
  let loadedFor = $state<string | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let applied = $state.raw<Revision | null>(null);
  let fileRevision = $state(0);
  let refsRevision = $state(0);

  const observed = $derived.by((): Revision | null => {
    const id = opts.repoId();
    return id ? { id, retry: opts.retry(), working: git.liveRev[id] ?? 0, refs: git.refsRev[id] ?? 0 } : null;
  });
  const behind = $derived(observed && applied && observed.id === applied.id &&
    (observed.working !== applied.working || observed.refs !== applied.refs));

  // Avoid restarting a request when an unrelated checkout changes. Keep
  // the displayed code stable while composing a line note. On return to a
  // hidden panel, include every missed revision even if paths don't overlap.
  $effect(() => {
    const next = observed;
    const last = untrack(() => applied);
    if (!next || next.id !== last?.id || next.retry !== last.retry) {
      applied = next;
      return;
    }
    if (next.working === last.working && next.refs === last.refs) return;
    if (!opts.visible() || opts.reviewing()) return;
    untrack(() => {
      const path = opts.path();
      if (next.refs !== last.refs) refsRevision++;
      if (!path || next.refs !== last.refs || next.working !== last.working + 1 || git.liveTouches(next.id, path)) fileRevision++;
      applied = next;
    });
  });

  let previous: Revision | null = null;
  $effect(() => {
    const next = applied;
    const same = previous?.id === next?.id;
    const manual = previous?.retry !== next?.retry;
    previous = next;
    if (!same || !next) {
      loadedFor = status = null;
      summary = {};
    }
    if (!next) return;
    const { id } = next;
    const ctl = new AbortController();
    const root = `/repos/${encodeURIComponent(id)}`;
    const cached = same && !manual && untrack(() => !git.statusErrorById[id] && git.statusById[id]);
    error = null;
    loading = true;
    void Promise.all([
      cached || api.get<RepoStatusResp>(root + '/status', ctl.signal),
      api.get<DiffResp>(root + '/diff?target=working&summary=true', ctl.signal).catch(() => ({ files: [] })),
    ]).then(([st, sum]) => {
      if (ctl.signal.aborted) return;
      status = st;
      loadedFor = id;
      summary = Object.fromEntries(sum.files.map(f => [f.path, { added: f.added ?? 0, deleted: f.deleted ?? 0 }]));
    }).catch(e => {
      if (!ctl.signal.aborted && !isAbortError(e)) error = loadErrorText(e);
    }).finally(() => { if (!ctl.signal.aborted) loading = false; });
    return () => ctl.abort();
  });

  return {
    get status() { return status; },
    get summary() { return summary; },
    get loading() { return loading; },
    get loadedFor() { return loadedFor; },
    get error() { return error; },
    get paused() { return !!behind && opts.reviewing(); },
    get fileRevision() { return fileRevision; },
    get refsRevision() { return refsRevision; },
  };
}
