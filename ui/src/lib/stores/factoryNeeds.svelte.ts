// The Factory entry's badge (lib/navBadge.ts): work items that need the person,
// plus the flow runs Factory did not start that wait for an answer (its
// "Earlier runs"). A failed item is not one of them. The numbers of the
// workspace on screen; factoryNeedsLive.svelte.ts keeps them current.
class FactoryNeeds {
  items = $state(0);
  runs = $state(0);
  /** Work items whose agents are working now: the Factory part of "N working". */
  working = $state(0);
  /** The flow runs behind them: their threads are that same work (workingNow.ts). */
  workingRuns: readonly string[] = $state.raw([]);

  get count(): number {
    return this.items + this.runs;
  }
}

export const factoryNeeds = new FactoryNeeds();
