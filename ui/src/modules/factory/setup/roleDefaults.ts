// What an empty model choice runs: each flow names its own agent and model.
// Pure, so node:test covers it (unit/factoryRun.test.ts).
import type { FlowPreset, FlowRole, FlowRoleAssignment } from '../../../lib/api/types';

/** The model behind "the flow's own" for one role: one name when every flow
 *  agrees, else that it varies and which flow runs which. */
export function flowsOwn(flows: readonly Pick<FlowPreset, 'name' | 'config'>[], role: FlowRole, label: (a: FlowRoleAssignment | null | undefined) => string): { label: string; by: string | null } {
  const by = new Map<string, string[]>();
  for (const f of flows) {
    const l = label(f.config.roles[role]);
    by.set(l, [...(by.get(l) ?? []), f.name]);
  }
  if (!by.size) return { label: 'the flow’s own', by: null };
  if (by.size === 1) return { label: [...by.keys()][0], by: null };
  const groups = [...by].sort((a, b) => b[1].length - a[1].length);
  const some = (names: string[]): string => (names.length > 3 ? `${names.slice(0, 2).join(', ')} and ${names.length - 2} more flows` : names.join(', '));
  return { label: 'varies by flow', by: groups.map(([l, names]) => `${l}: ${some(names)}`).join(' · ') };
}
