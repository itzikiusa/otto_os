// What an empty model choice runs: each flow names its own agent and model.
// Pure, so node:test covers it (unit/factoryRun.test.ts).
import type { FactoryFlowRole } from '../../../lib/api/types';

/** The model behind "the flow's own" for one role (the daemon resolved it): one
 *  name when the flows agree, else that it varies and which flow runs which. */
export function flowsOwn(r: FactoryFlowRole | undefined): { label: string; by: string | null } {
  const by = new Map<string, string[]>();
  for (const f of r?.flows ?? []) {
    const l = `${f.provider_name} · ${f.model_label ?? f.model ?? 'its default model'}`;
    by.set(l, [...(by.get(l) ?? []), f.flow_name]);
  }
  if (!by.size) return { label: 'the flow’s own', by: null };
  if (by.size === 1) return { label: [...by.keys()][0], by: null };
  return { label: 'varies by flow', by: [...by].sort((a, b) => b[1].length - a[1].length).map(([l, names]) => `${l}: ${names.join(', ')}`).join(' · ') };
}
