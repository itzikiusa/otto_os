import type { ListWindow } from '../../lib/listWindow.svelte';
import { createListDensity } from '../../lib/stores/listDensity.svelte';

export const gitDensity = createListDensity('git');

// A density change resizes the rows without resizing their scroll container.
// Reattach so ListWindow measures the new pitch before the next scroll.
export function densityRows(list: ListWindow) {
  return (element: HTMLElement) => {
    void gitDensity.compact;
    return list.attach(element);
  };
}
