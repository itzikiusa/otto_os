// The plan limit that is nearly used up, for the sidebar's Usage row
// (lib/navFact.ts); null while none is. planLeftLive.svelte.ts keeps it current.
import type { LimitLeft } from '../limitsLeft';

class PlanLeft {
  low = $state.raw<LimitLeft | null>(null);
}

export const planLeft = new PlanLeft();
