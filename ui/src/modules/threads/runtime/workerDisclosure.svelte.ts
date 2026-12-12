import { SvelteMap } from 'svelte/reactivity';

// Remember explicit choices when the timeline window or the whole pane
// unmounts. Keys contain session/item ids only, never worker names or output.
const selections = new SvelteMap<string, boolean>();

export function workerDisclosure(key: () => string, fallback: () => boolean) {
  return {
    get open(): boolean { return selections.get(key()) ?? fallback(); },
    set open(value: boolean) {
      const id = key();
      if (selections.size >= 512 && !selections.has(id)) {
        const oldest = selections.keys().next().value;
        if (oldest) selections.delete(oldest);
      }
      selections.set(id, value);
    },
  };
}
