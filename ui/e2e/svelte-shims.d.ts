// Type-only shim for the e2e tsconfig (plain tsc, no svelte-check here):
// Svelte 5.61+ removed its global `declare module '*.svelte'` wildcard in favor
// of `@sveltejs/ts-content-mapper`, while browser-loaded fixtures and Vite-root
// dynamic imports under `e2e/` still reference `.svelte` components directly.
declare module '*.svelte' {
  import type { Component } from 'svelte';
  const component: Component<Record<string, any>, Record<string, any>, string>;
  // Type-only imports in the built-in page registry. svelte-check enforces the actual icon names.
  export type IconName = string;
  export default component;
}
