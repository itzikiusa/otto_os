// UI ↔ daemon version skew (lib/versionSkew.ts, audit VS-01/VS-03).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  bannerState,
  compareVersions,
  dismissPair,
  hardReload,
  markReloaded,
  skewOf,
} from '../src/lib/versionSkew.ts';

const memory = () => {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
};

test('equal versions are no skew', () => {
  assert.equal(compareVersions('0.8.6-rc.9', '0.8.6-rc.9'), 0);
  assert.equal(skewOf('0.8.6-rc.9', '0.8.6-rc.9'), 'none');
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.9', memory(), memory()), null);
});

test('ui newer / daemon newer', () => {
  assert.equal(skewOf('0.8.6-rc.9', '0.8.6-rc.8'), 'daemon-older');
  assert.equal(skewOf('0.8.6-rc.8', '0.8.6-rc.9'), 'ui-older');
  assert.equal(skewOf('0.9.0', '0.8.12'), 'daemon-older');
});

test('pre-release ordering is numeric, and a release follows its rcs', () => {
  assert.equal(compareVersions('0.8.6-rc.9', '0.8.6-rc.10'), -1);
  assert.equal(compareVersions('0.8.6-rc.10', '0.8.6-rc.9'), 1);
  assert.equal(compareVersions('0.8.6-rc.10', '0.8.6'), -1);
  assert.equal(compareVersions('0.8.6', '0.8.6-rc.10'), 1);
  assert.equal(compareVersions('0.8.6-beta.1', '0.8.6-rc.1'), -1);
  assert.equal(skewOf('0.8.6-rc.9', '0.8.6-rc.10'), 'ui-older');
});

test('unknown versions: never warn on missing data, "unknown" when unparsable', () => {
  assert.equal(skewOf('', '0.8.6'), 'none');
  assert.equal(skewOf('0.8.6', undefined), 'none');
  assert.equal(skewOf('0.8.6', null), 'none');
  assert.equal(compareVersions('dev', '0.8.6'), null);
  assert.equal(skewOf('dev', '0.8.6'), 'unknown');
  const s = bannerState('dev', '0.8.6', memory(), memory());
  assert.equal(s?.mode, 'reload');
});

test('first sighting offers Reload with the exact copy, not dismissible', () => {
  const s = bannerState('0.8.6-rc.9', '0.8.6-rc.8', memory(), memory());
  assert.ok(s);
  assert.equal(s.mode, 'reload');
  assert.equal(s.text, 'This window is running Otto 0.8.6-rc.9; the daemon is 0.8.6-rc.8. Reload to update.');
  assert.equal(s.dismissible, false);
  assert.equal(s.advice, null);
});

test('after a reload for the same pair: says which side is older and what to do', () => {
  const session = memory();
  markReloaded(session, '0.8.6-rc.9', '0.8.6-rc.8');
  const daemonOld = bannerState('0.8.6-rc.9', '0.8.6-rc.8', session, memory());
  assert.equal(daemonOld?.mode, 'stuck');
  assert.equal(daemonOld?.skew, 'daemon-older');
  assert.match(daemonOld?.advice ?? '', /Restart the daemon on the host/);
  assert.equal(daemonOld?.dismissible, true);

  const s2 = memory();
  markReloaded(s2, '0.8.6-rc.8', '0.8.6-rc.9');
  const uiOld = bannerState('0.8.6-rc.8', '0.8.6-rc.9', s2, memory());
  assert.equal(uiOld?.mode, 'stuck');
  assert.match(uiOld?.advice ?? '', /Update Otto on this Mac/);

  // A reload for a DIFFERENT pair does not count: offer Reload again.
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.7', session, memory())?.mode, 'reload');
});

test('dismiss hides only that version pair', () => {
  const session = memory();
  const local = memory();
  markReloaded(session, '0.8.6-rc.9', '0.8.6-rc.8');
  dismissPair(local, '0.8.6-rc.9', '0.8.6-rc.8');
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.8', session, local), null);
  markReloaded(session, '0.8.6-rc.9', '0.8.6-rc.7');
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.7', session, local)?.mode, 'stuck');
});

test('blocked storage never throws', () => {
  const broken = {
    getItem: () => { throw new Error('denied'); },
    setItem: () => { throw new Error('denied'); },
    removeItem: () => {},
  };
  markReloaded(broken, 'a', 'b');
  dismissPair(broken, 'a', 'b');
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.8', broken, broken)?.mode, 'reload');
  assert.equal(bannerState('0.8.6-rc.9', '0.8.6-rc.8', null, null)?.mode, 'reload');
});

test('hardReload reloads even without a service worker or caches', async () => {
  let reloads = 0;
  await hardReload(() => void reloads++);
  assert.equal(reloads, 1);
});
