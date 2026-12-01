// Module-level workspace/route persistence helpers for ProductPage so returning
// to Product in the same workspace preserves the open story, active tab, and
// `#/product/learnings` view instead of tearing them down on remount.

let mountedWorkspaceId: string | null = null;

/** Record the mounted workspace. Returns true only when switching to a
 *  different workspace (the only time `product.teardown()` should run). */
export function syncProductWorkspace(wsId: string): boolean {
  const switched = mountedWorkspaceId !== null && mountedWorkspaceId !== wsId;
  mountedWorkspaceId = wsId;
  return switched;
}

/** Canonical Product route for the active view/selection (`product/learnings`,
 *  `product/<id>`, or `product`). */
export function productRouteFor(view: 'stories' | 'learnings', selectedId: string | null): string {
  return view === 'learnings' ? 'product/learnings' : selectedId ? `product/${selectedId}` : 'product';
}

/** Reset the story tab to `overview` only when switching to a different story. */
export function shouldResetProductTab(prevSelectedId: string | null, nextStoryId: string): boolean {
  return prevSelectedId !== nextStoryId;
}

export function resetProductPageStateForTests(): void {
  mountedWorkspaceId = null;
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => {
    mountedWorkspaceId = null;
  });
}
