// The Factory entry's badge (lib/navBadge.ts): work items that need the person,
// plus the flow runs Factory did not start that wait for an answer (its
// "Earlier runs"). A failed item is not one of them. The numbers of the
// workspace on screen; factoryNeedsLive.svelte.ts keeps them current.
class FactoryNeeds {
  items = $state(0);
  runs = $state(0);
  /** Work items whose agents are working now: part of the status bar's "N working". */
  working = $state(0);

  get count(): number {
    return this.items + this.runs;
  }
}

export const factoryNeeds = new FactoryNeeds();
