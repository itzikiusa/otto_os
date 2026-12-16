// Working includes untracked files, unlike worktree (index → tracked files).
// Keep the separate worktree read for partially staged changes. All reads
// stay debounced on the background lane and never download patches.
import { api } from '../../../lib/api/client';
import type { DiffResp } from '../../../lib/api/types';
import { countsOf, sumLines, type LineCounts, type wipCountInputs } from './wipTree';

export function wipLineCounts(src: () => ReturnType<typeof wipCountInputs>) {
  const input = $derived.by(src);
  const needsWorking = $derived(input.untracked.length > 0 || (input.net && input.staged > 0 && input.unstaged > 0));
  const useWorking = $derived(needsWorking && !input.staged);

  // A staged deletion and an untracked replacement can share a path.
  // The new-file row must never inherit the staged deletion.
  let replacements = $state.raw<LineCounts | null>(null);

  function summary(target: 'working' | 'worktree' | 'staged', key: () => string | null) {
    let counts = $state.raw<LineCounts | null>(null);
    const revision = $derived.by(key);
    const id = $derived(input.repoId);
    $effect(() => {
      const repo = id;
      counts = null;
      if (target === 'working') replacements = null;
      if (!revision) return;
      const ctl = new AbortController();
      const t = setTimeout(() => {
        void api.bg
          .get<DiffResp>(`/repos/${repo}/diff?target=${target}&summary=true`, ctl.signal)
          .then((d) => {
            if (ctl.signal.aborted) return;
            counts = countsOf(d, target === 'working' ? input.untracked : []);
            if (target === 'working' && input.staged && input.untracked.length && d.files.some(f => f.status === 'deleted')) {
              replacements = countsOf({ files: d.files.filter(f => f.status !== 'deleted') }, input.untracked);
            }
          })
          .catch(() => { if (!ctl.signal.aborted) counts = new Map(); });
      }, 250);
      return () => {
        clearTimeout(t);
        ctl.abort();
      };
    });
    return () => counts;
  }

  const working = summary('working', () => needsWorking ? input.unstagedKey + input.stagedKey : null);
  const worktree = summary('worktree', () => input.unstaged && !useWorking ? input.unstagedKey : null);
  const staged = summary('staged', () => input.staged ? input.stagedKey : null);
  return {
    get unstaged() { return useWorking ? working() : worktree(); },
    get untracked() { return replacements ?? working(); },
    get staged() { return staged(); },
    get totals() {
      const counts = needsWorking ? working() : input.staged ? staged() : worktree();
      return counts && sumLines(input.paths, counts);
    },
  };
}
