// Home's one time zone and quiet hours (modules/home/homeTime.svelte.ts): kept in
// the briefing's record per user and workspace, so an old choice still loads.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as prefs from '../src/modules/home/briefing/prefs.ts';
import { loadSource } from './sourceHarness.ts';

const scope = { user: 'u1', workspace: 'ws-a' };

function setup(full = false) {
  const map = new Map<string, string>();
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: {
    get length() { return map.size; },
    clear: () => map.clear(),
    key: (i: number) => [...map.keys()][i] ?? null,
    getItem: (k: string) => map.get(k) ?? null,
    removeItem: (k: string) => { map.delete(k); },
    setItem: (k: string, v: string) => { if (full) throw new Error('quota'); map.set(k, String(v)); },
  } });
  const { homeTime } = loadSource(new URL('../src/modules/home/homeTime.svelte.ts', import.meta.url), { './briefing/prefs': prefs });
  return { homeTime, map };
}

test('a time zone saved by the briefing before is read back', () => {
  const { homeTime, map } = setup();
  map.set(prefs.briefingStorageKey(scope), JSON.stringify({ timezone: 'Asia/Tokyo', quietHours: { enabled: true, start: '21:00', end: '07:00' } }));
  homeTime.sync(scope);
  assert.equal(homeTime.timezone, 'Asia/Tokyo');
  assert.deepEqual(homeTime.quietHours, { enabled: true, start: '21:00', end: '07:00' });
  homeTime.sync({ user: 'u1', workspace: 'ws-b' });
  assert.equal(homeTime.quietHours.enabled, false, 'another workspace has its own');
});

test('saving keeps the last visit and what was dismissed', () => {
  const { homeTime } = setup();
  prefs.writeBriefingPrefs(scope, { ...prefs.defaultBriefingPrefs('UTC'), lastOpenedAt: 1000, dismissed: { a: 'r1' } });
  assert.equal(homeTime.save(scope, 'Europe/Paris', { enabled: true, start: '23:00', end: '06:00' }), true);
  const saved = prefs.readBriefingPrefs(scope);
  assert.deepEqual([saved.timezone, saved.quietHours.start, saved.lastOpenedAt, saved.dismissed.a], ['Europe/Paris', '23:00', 1000, 'r1']);
  assert.equal(homeTime.timezone, 'Europe/Paris');
});

test('a save the device refused changes nothing on screen', () => {
  const { homeTime } = setup(true);
  const before = homeTime.timezone;
  assert.equal(homeTime.save(scope, 'Asia/Tokyo', { enabled: true, start: '23:00', end: '06:00' }), false);
  assert.equal(homeTime.timezone, before);
  assert.equal(homeTime.quietHours.enabled, false);
});
