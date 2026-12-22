// The skills a work item or a flow can name: Otto's library and the ones
// installed for each agent. Asked once;
// without them (no access, offline) a skill is still typed by hand.
import { contextApi } from '../../../lib/api/context';
import { skillLabApi } from '../../../lib/api/skillLab';

let names = $state.raw<readonly string[] | null>(null);
let asked = false;

/** Every skill's name, sorted; null = not known (yet). */
export const skillNames = (): readonly string[] | null => names;

/** Call from an effect. */
export function loadSkillNames(): void {
  if (asked) return;
  asked = true;
  void Promise.allSettled([contextApi.listSkills(), skillLabApi.listProvider()]).then(([library, provider]) => {
    const found = [library, provider].flatMap((r) => (r.status === 'fulfilled' ? r.value.map((s) => s.name) : []));
    if (library.status === 'rejected' && provider.status === 'rejected') asked = false; // Ask again on the next visit.
    else names = [...new Set(found)].sort((a, b) => a.localeCompare(b));
  });
}
