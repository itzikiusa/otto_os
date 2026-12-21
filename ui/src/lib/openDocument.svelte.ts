// Kept-alive pages know their selected document. Publish only its display
// name so window search never has to import an editor or expose a file path.
import { usePageActive } from './pageActive.svelte';

const titles = $state<Record<string, string | undefined>>({});

export function trackDocument(module: string, read: () => string | null | undefined): void {
  const active = usePageActive();
  $effect(() => {
    if (!active()) return;
    titles[module] = read()?.trim().slice(0, 256);
    return () => { delete titles[module]; };
  });
}

export function documentName(module: string): string | undefined {
  return Object.hasOwn(titles, module) ? titles[module] : undefined;
}
