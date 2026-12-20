import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { componentFunctions } from './componentFunctions.ts';
import * as remote from '../src/lib/remoteComputer.ts';

const current = 'https://desk.example';
const origin = 'https://studio.example';
const fingerprint = 'ab'.repeat(32);
const first = '00000000-0000-4000-8000-000000000001';
const second = '00000000-0000-4000-8000-000000000002';
const next = '00000000-0000-4000-8000-000000000003';

// Each access goes through disk. A child gets only the working directory,
// never the parent's preferences, marker values or expected results.
function fileStore(path: string) {
  writeFileSync(path, '{}', { flag: 'wx' });
  const read = (): Record<string, string> => JSON.parse(readFileSync(path, 'utf8'));
  function update(key: string, value?: string) {
    const entries = read();
    if (value === undefined) delete entries[key];
    else entries[key] = value;
    writeFileSync(path, JSON.stringify(entries));
  }
  return {
    get: (key: string) => read()[key] ?? null,
    set: (key: string, value: string) => update(key, value),
    remove: (key: string) => update(key),
  };
}

test('saved profile preferences survive fresh readers, failed removal and changed pairing independently', async t => {
  const dir = mkdtempSync(join(tmpdir(), 'otto-remote-preferences-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const prefs = fileStore(join(dir, 'preferences.json'));
  const markers = fileStore(join(dir, 'markers.json'));
  const source = new URL('../src/modules/settings/RemoteComputers.svelte', import.meta.url);
  const handlers = ['store', 'saveLabels', 'currentEntries', 'openPaired', 'openWindow', 'forget'];
  const calls: string[] = [];
  const body = {};
  const document = { body, activeElement: body };
  const trigger = { focus() { document.activeElement = trigger; }, closest() { return null; } };
  const confirmations: string[] = [];
  let refuse = false;

  function launch(...owners: string[]) {
    const reader = fileURLToPath(new URL('./fixtures/remoteComputerReader.ts', import.meta.url));
    const child = spawnSync(process.execPath, [reader, current, ...owners], {
      cwd: dir, env: {}, encoding: 'utf8', timeout: 15_000,
    });
    assert.ifError(child.error);
    assert.equal(child.status, 0, child.stderr);
    return JSON.parse(child.stdout);
  }

  function settings(owner: string, id: string, pin = fingerprint) {
    const key = remote.remoteComputerKey(current, owner);
    return componentFunctions(source, handlers, {
      ...remote, key, current, saved: remote.savedComputers(prefs.get(key), current),
      canPair: true, opening: '', error: '', removing: false, labels: {}, field: null,
      Event, document, window: { dispatchEvent() {} }, tick: async () => {},
      changedElsewhere: 'This computer changed in another window. Check the saved entry and try again.',
      forgottenProfile: '', toasts: { success(title: string) { confirmations.push(title); } },
      lsGet: prefs.get, lsSet: prefs.set, lsRemove: prefs.remove,
      newId: () => id, loadErrorText: (e: Error) => e.message,
      confirmer: { ask: async () => true, promptText: async () => pin },
    }, {
      '#desktop/core': {
        async invoke(command: string, item: remote.SavedComputer) {
          calls.push(command);
          assert.equal(item.origin, origin);
          assert.equal(item.fingerprint, pin);
          assert.equal(item.profile, id);
          if (command === 'open_remote_otto') return;
          assert.equal(command, 'forget_remote_profile');
          if (refuse) throw new Error('Profile still open');
          markers.remove(id);
        },
      },
    });
  }

  async function remember(owner: string, id: string, name: string, marker: string, pin = fingerprint) {
    const page = settings(owner, id, pin);
    await page.openPaired(page.key, origin, undefined, 'remember');
    assert.equal(page.error, '');
    page.saveLabels(page.key, { [origin]: name });
    markers.set(id, marker);
    return { origin, fingerprint: pin, profile: id, name, marker };
  }

  const a = await remember('A', first, 'Desk A', 'amber');
  const b = await remember('B', second, 'Desk B', 'blue');
  assert.deepEqual(launch('B', 'A', 'unused'), [[b], [a], []]);

  // A display marker may disappear independently of the remembered choice.
  markers.remove(first);
  assert.deepEqual(launch('A', 'B'), [[{ ...a, marker: null }], [b]]);
  markers.set(first, 'amber');
  refuse = true;
  const page = settings('A', first);
  await page.forget(a, trigger);
  assert.match(page.error, /Profile still open/);
  assert.equal(page.forgottenProfile, '');
  assert.deepEqual(confirmations, []);
  assert.deepEqual(launch('B', 'A'), [[b], [a]]);

  refuse = false;
  await page.forget(a, trigger);
  assert.equal(page.error, '');
  assert.equal(page.forgottenProfile, origin);
  assert.equal(markers.get(first), null);
  const privatePair = { origin, fingerprint, name: a.name, marker: null };
  assert.deepEqual(launch('A', 'B'), [[privatePair], [b]]);
  await page.forget(privatePair);
  assert.deepEqual(confirmations, ['Computer forgotten']);
  assert.deepEqual(launch('B', 'A'), [[b], []]);
  const changed = await remember('A', next, 'New desk', 'green', 'cd'.repeat(32));
  await page.forget(a, trigger);
  assert.match(page.error, /changed in another window/);
  assert.deepEqual(launch('A', 'B'), [[changed], [b]]);
  assert.deepEqual(calls, [
    'open_remote_otto', 'open_remote_otto', 'forget_remote_profile', 'forget_remote_profile', 'open_remote_otto',
  ]);
});
