// Saving the boxes ticked on a story's plan. A save replaces the whole plan
// text, and another window may have ticked other boxes since this one read it,
// so ours are put on the plan as it is now.
import { product } from '../../lib/stores/product.svelte';
import { parsePlan, setItemStatus, type Item } from './plan_parse';
import type { ProductStoryVersion } from './types';

export function latestPlan(): ProductStoryVersion | null {
  let best: ProductStoryVersion | null = null;
  for (const v of product.versions) {
    if (v.kind === 'plan' && (!best || v.version_no > best.version_no)) best = v;
  }
  return best;
}

interface Step extends Item { task: string }
const steps = (md: string): Step[] => parsePlan(md).tasks.flatMap((t) => t.items.map((i) => ({ ...i, task: t.title })));

/** `theirs` with the boxes that differ between `base` and `mine` set as in
 *  `mine`. `lost`: ticks whose step `theirs` no longer has. */
export function mergeTicks(base: string, mine: string, theirs: string): { body: string; lost: number } {
  if (theirs === base) return { body: mine, lost: 0 };
  const before = new Map(steps(base).map((s) => [s.lineIndex, s.status]));
  const now = steps(theirs);
  let body = theirs, lost = 0;
  for (const s of steps(mine)) {
    if (before.get(s.lineIndex) === s.status) continue;
    const same = now.filter((n) => n.text === s.text && n.task === s.task);
    const at = same.find((n) => n.lineIndex === s.lineIndex) ?? (same.length === 1 ? same[0] : undefined);
    if (at) body = setItemStatus(body, at.lineIndex, s.status);
    else lost++;
  }
  return { body, lost };
}

/** Save `mine` (ticked from `base`); returns the plan as it is afterwards. */
export async function saveTicks(base: string, mine: string, owns: () => boolean): Promise<{ plan: ProductStoryVersion; body: string; lost: number } | null> {
  await product.loadVersions();
  const latest = owns() ? latestPlan() : null;
  if (!latest) return null;
  const plan = await product.getVersion(latest.id);
  if (!owns()) return null;
  const theirs = plan.body_md ?? '';
  const next = mergeTicks(base, mine, theirs);
  if (next.body !== theirs) await product.savePlan(next.body);
  return { plan, ...next };
}
