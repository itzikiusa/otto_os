// lazyComponent routes a failed FOREGROUND load through the one stale-chunk
// hook, so overlays (⌘K palette, new-session sheet, context menus) reload
// after an update like pages do (audit VS-04). A silent prefetch never does.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load(recovered: unknown[]) {
  return loadSource(new URL('../src/lib/lazy-component.svelte.ts', import.meta.url), {
    './staleChunk': { recoverFromChunkError: (e: unknown) => { recovered.push(e); return true; } },
  }) as { lazyComponent: (l: () => Promise<{ default: unknown }>) => { component: unknown; error: string | null; prefetch(): void; retry(): void } };
}
const tick = () => new Promise((r) => setTimeout(r, 0));

test('a foreground load failure surfaces the error and asks the stale-chunk hook', async () => {
  const recovered: unknown[] = [];
  const { lazyComponent } = load(recovered);
  const err = new TypeError('Failed to fetch dynamically imported module: /assets/Palette-old.js');
  const lazy = lazyComponent(() => Promise.reject(err));
  assert.equal(lazy.component, null); // starts the load
  await tick();
  await tick();
  assert.match(lazy.error ?? '', /dynamically imported module/);
  assert.deepEqual(recovered, [err]);
});

test('a silent prefetch failure never reloads', async () => {
  const recovered: unknown[] = [];
  const { lazyComponent } = load(recovered);
  const lazy = lazyComponent(() => Promise.reject(new TypeError('Failed to fetch dynamically imported module')));
  lazy.prefetch();
  await tick();
  await tick();
  assert.equal(lazy.error, null);
  assert.deepEqual(recovered, []);
});
