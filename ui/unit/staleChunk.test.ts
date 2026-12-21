// The once-per-minute automatic reload after a chunk fails to load
// (lib/staleChunk.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { reloadForStaleChunk, STALE_RELOAD_GUARD_MS } from '../src/lib/staleChunk.ts';

const memory = () => {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
};

test('reloads once, not again within the guard, again after it', () => {
  const store = memory();
  let reloads = 0;
  const reload = () => void reloads++;
  const t = Date.UTC(2026, 10, 13);
  assert.equal(reloadForStaleChunk(store, t, reload, true), true);
  assert.equal(reloadForStaleChunk(store, t + STALE_RELOAD_GUARD_MS - 1, reload, true), false);
  assert.equal(reloadForStaleChunk(store, t + STALE_RELOAD_GUARD_MS, reload, true), true);
  assert.equal(reloads, 2);
});

test('never reloads offline or without storage', () => {
  let reloads = 0;
  const reload = () => void reloads++;
  assert.equal(reloadForStaleChunk(memory(), Date.now(), reload, false), false);
  assert.equal(reloadForStaleChunk(null, Date.now(), reload, true), false);
  const broken = { getItem: () => null, setItem: () => { throw new Error('quota'); } };
  assert.equal(reloadForStaleChunk(broken, Date.now(), reload, true), false);
  assert.equal(reloads, 0);
});

test('lazy-load failures reload only for a stale chunk (VS-04)', async () => {
  const { isStaleChunkError, recoverFromChunkError } = await import('../src/lib/staleChunk.ts');
  assert.equal(isStaleChunkError(new TypeError('Failed to fetch dynamically imported module: http://x/assets/Palette-abc.js')), true);
  assert.equal(isStaleChunkError(new TypeError('Importing a module script failed.')), true);
  assert.equal(isStaleChunkError(new Error('Unable to preload CSS for /assets/a.css')), true);
  assert.equal(isStaleChunkError(new Error('x is not a function')), false);
  let reloads = 0;
  const reload = () => { reloads++; return true; };
  assert.equal(recoverFromChunkError(new TypeError('error loading dynamically imported module'), reload), true);
  assert.equal(recoverFromChunkError(new Error('boom'), reload), false);
  assert.equal(reloads, 1);
});
