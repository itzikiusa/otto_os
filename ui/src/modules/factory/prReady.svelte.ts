// Whether a pull request can be opened for a finished item, asked before one
// is offered: the daemon's own preview, and whether the repository has a Git
// host Otto can open one on.
import { api } from '../../lib/api/client';
import * as factoryApi from '../../lib/api/factory';
import type { FactoryItemDetail, Repo } from '../../lib/api/types';
import { latestOnly } from '../../lib/latest';
import { loadErrorText } from '../../lib/loadError';
import { noHost, prFailure } from './factoryRun';

/** Why no pull request can be opened: null = it can, or it is not known yet.
 *  `item` null = nobody asks now. Call during a component's init. */
export function usePrObstacle(item: () => FactoryItemDetail | null) {
  let why = $state<string | null>(null);
  let turn = $state(0);
  const seq = latestOnly();
  const id = $derived(item()?.id ?? null);
  // A new state of the item may lift what was in the way.
  const at = $derived(item()?.rev ?? 0);
  $effect(() => {
    void at;
    void turn;
    const d = item();
    if (!id || !d) {
      why = null;
      return;
    }
    const t = seq.begin();
    void (async () => {
      const repos = d.repo_id ? await api.get<Repo[]>(`/workspaces/${d.workspace_id}/repos`).catch(() => []) : [];
      let found = noHost(repos.find((r) => r.id === d.repo_id));
      if (!found) {
        try {
          const p = await factoryApi.previewFactoryPr(d.id, t.signal);
          if (!p.can_open) found = [p.reason ?? 'It can’t be opened yet', p.blocked_files.join(', ')].filter(Boolean).join(': ').replace(/[^.]$/, '$&.');
        } catch (e) {
          found = prFailure(loadErrorText(e)).words;
        }
      }
      if (t.current) why = found;
    })();
    return () => seq.cancel();
  });
  return {
    get why() { return why; },
    again(): void { turn++; },
  };
}
