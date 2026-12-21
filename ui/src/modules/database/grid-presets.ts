import { resourceAccess } from '../../lib/stores/resource-access.svelte';
import { toasts } from '../../lib/toast.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';

// Session-only. Filter literals can contain personal data and must never be
// included in saved SQL or copied across authenticated identities.
const saved = new Map<string, Record<number, string>>();
let generation = 0;
resourceAccess.subscribe(change => {
  if (change.type === 'reset' && change.identity) {
    generation++;
    saved.clear();
  }
});

export function filterPresetScope(identity: string | undefined, workspace: string | null, revision: number, connection: string | null | undefined, node: string | null | undefined, columns: string) {
  return JSON.stringify([identity,workspace,revision,connection,node,columns]);
}

export function filterPresetItems(scope: string, filters: Record<number,string>, apply: (next: Record<number,string>) => void): MenuItem[] {
  const previous = saved.has(scope);
  const issued = generation;
  return [
    { label: previous ? 'Update saved grid filters' : 'Save grid filters for this session', disabled: !Object.values(filters).some(t => t.trim()), action: () => {
      if (issued !== generation) return;
      if (saved.size >= 40 && !previous) saved.delete(saved.keys().next().value!);
      saved.set(scope, { ...filters });
      toasts.info('Grid filters saved', 'Available on matching columns for this session. SQL is unchanged.');
    } },
    { label: 'Restore saved grid filters', disabled: !previous, action: () => { const value = saved.get(scope); if (issued === generation && value) apply({...value}); } },
    { label: 'Forget saved grid filters', disabled: !previous, action: () => { if (issued === generation) saved.delete(scope); } },
  ];
}
