import { untrack } from 'svelte';
import type { ApiRequest } from '../../lib/api/types';
import type { EditableStep } from './automationInput';
import { requestVariables } from './automationBatch';

// Saved-request summaries lack headers, auth, query and body. Read full
// definitions only when a later extraction can invalidate a preceding
// consumer. Retain just the variable names and cap concurrent loads.
export function automationSources(
  steps: () => EditableStep[],
  revision: (id: string) => string | undefined,
  fetchRequest: (id: string) => Promise<ApiRequest | null>,
) {
  let inputs = $state.raw(new Map<string, string[]>());
  let loading = $state(false);
  let error = $state<string | null>(null);
  let reload = $state(0);
  const ids = $derived.by(() => {
    const all = steps();
    const last = all.findLastIndex(s => s.extract.some(ex => ex.var.trim() && ex.path.trim()));
    return [...new Set(all.slice(0, last+1).map(s => s.request_id))].sort();
  });
  // A move can leave the set of dependencies unchanged.
  const key = $derived(JSON.stringify(ids.map(id => [id, revision(id)])));
  $effect(() => {
    void key;
    void reload;
    const pending = untrack(() => ids);
    const found = new Map<string, string[]>();
    inputs = new Map();
    error = null;
    loading = pending.length > 0;
    let canceled = false;
    async function load() {
      for (let i = 0; i < pending.length; i += 4) {
        const defs = await Promise.all(pending.slice(i, i+4).map(fetchRequest));
        if (canceled) return;
        for (const def of defs) {
          if (def) found.set(def.id, requestVariables(def));
          else {
            error = 'Couldn’t check the saved requests.';
            loading = false;
            return;
          }
        }
      }
      inputs = found;
      loading = false;
    }
    untrack(() => void load());
    return () => { canceled = true; };
  });
  return {
    get inputs() {return inputs;},
    get loading() {return loading;},
    get error() {return error;},
    retry() {reload++;},
  };
}
