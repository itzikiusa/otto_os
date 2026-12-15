// +/− line counts for the WIP lists (split out of WipPanel.svelte): one
// `summary=true` numstat per side, no patches. Refreshed (debounced) on every
// status / live change. Past COUNTS_MAX files the counts are skipped: the
// list must never wait on them, and a failed read just leaves the rows
// without counts.
import { api } from '../../../lib/api/client';
import type { DiffResp } from '../../../lib/api/types';
import type { LineCounts } from './wipTree';

const COUNTS_MAX = 2000;

function countsOf(d: DiffResp): LineCounts {
  const m: LineCounts = new Map();
  for (const f of d.files) {
    m.set(f.path, f.is_binary ? { added: null, deleted: null } : { added: f.added ?? 0, deleted: f.deleted ?? 0 });
  }
  return m;
}

/** Track index (`stagedKey`) and worktree (`unstagedKey`) independently so
 *  editing an unstaged file never reruns the staged summary subprocess. */
export function wipLineCounts(
  src: () => {
    repoId: string;
    unstaged: number;
    staged: number;
    unstagedKey: string;
    stagedKey: string;
  },
) {
  let unstagedCounts = $state.raw<LineCounts | null>(null);
  let stagedCounts = $state.raw<LineCounts | null>(null);

  const unstagedSpec = $derived.by(() => {
    const { repoId, unstaged, unstagedKey } = src();
    return { repoId, want: unstaged > 0 && unstaged <= COUNTS_MAX, key: unstagedKey };
  });
  const stagedSpec = $derived.by(() => {
    const { repoId, staged, stagedKey } = src();
    return { repoId, want: staged > 0 && staged <= COUNTS_MAX, key: stagedKey };
  });

  function bindSide(
    spec: () => { repoId: string; want: boolean; key: string },
    target: 'worktree' | 'staged',
    set: (m: LineCounts | null) => void,
  ): void {
    $effect(() => {
      const { repoId: id, want, key } = spec();
      void key;
      if (!want) {
        set(null);
        return;
      }
      const ctl = new AbortController();
      const t = setTimeout(() => {
        void api.bg
          .get<DiffResp>(`/repos/${id}/diff?target=${target}&summary=true`, ctl.signal)
          .then((d) => {
            if (!ctl.signal.aborted) set(countsOf(d));
          })
          .catch(() => {});
      }, 250);
      return () => {
        clearTimeout(t);
        ctl.abort();
      };
    });
  }

  bindSide(() => unstagedSpec, 'worktree', (m) => (unstagedCounts = m));
  bindSide(() => stagedSpec, 'staged', (m) => (stagedCounts = m));
  const totals = $derived.by(() => {
    let added = 0;
    let deleted = 0;
    for (const m of [unstagedCounts, stagedCounts]) {
      for (const v of m?.values() ?? []) {
        added += v.added ?? 0;
        deleted += v.deleted ?? 0;
      }
    }
    return added + deleted > 0 ? { added, deleted } : null;
  });
  return {
    get unstaged() {
      return unstagedCounts;
    },
    get staged() {
      return stagedCounts;
    },
    get totals() {
      return totals;
    },
  };
}
