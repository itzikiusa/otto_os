// One sidebar, like T3 (the person's choice — design §7.9): while a page with its own list
// column is open (Threads, Agents) Otto's navigator folds to its icon rail —
// not persisted, the shell's own preference is untouched — and comes back on
// leaving. Expanding the rail there is remembered as "don't fold" (`pref`),
// folding it again as "fold". A phone has no rail: nothing happens.
// Call from `onMount`; returns the cleanup.
import { ui } from './stores/ui.svelte';
import { viewport } from './stores/viewport.svelte';

export interface FoldPref {
  /** Fold the navigator while the page is open. */
  get(): boolean;
  set(on: boolean): void;
}

// A split can host both pages. Releasing either must leave the other
// override intact, even if the pages unmount in a different order.
const pages = new Set<FoldPref>();

function applyLastPage(): void {
  const active = [...pages].at(-1);
  ui.railOverride = active ? { folded: active.get(), set: (value) => active.set(value) } : null;
}

export function foldNavWhileMounted(pref: FoldPref, isActive: () => boolean = () => true): () => void {
  return $effect.root(() => {
    $effect(() => {
      if (!viewport.isDesktop || !isActive()) return;
      pages.add(pref);
      applyLastPage();
      return () => {
        pages.delete(pref);
        applyLastPage();
      };
    });
  });
}
