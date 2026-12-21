import assert from 'node:assert/strict';
import test from 'node:test';
import { collectPendingLocalEdits, onPwaReplacement, trackLocalEdits } from '../src/lib/pwaEdits.ts';
import { checkUpdate, createUpdateReview } from '../src/modules/phone/pwaUpdate.ts';

test('first install, disconnect and repeated controller claims show only one update', () => {
  const workers = Object.assign(new EventTarget(), { controller: null as ServiceWorker | null });
  let notices = 0;
  onPwaReplacement(workers, () => { notices++; });
  const replace = () => workers.dispatchEvent(new Event('controllerchange'));
  workers.controller = {} as ServiceWorker;
  replace();
  workers.controller = null;
  replace();
  assert.equal(notices, 0);
  workers.controller = {} as ServiceWorker;
  replace();
  replace();
  assert.equal(notices, 1);
});

test('a new edit after rendering and a save in flight both block reload until confirmed clean', () => {
  const target = new EventTarget();
  let dirty = false, saving = false, reloads = 0;
  const release = trackLocalEdits('Workflow', () => ({ dirty, saving }), target);
  const read = () => checkUpdate(collectPendingLocalEdits(target));
  const apply = createUpdateReview(read, () => { reloads++; });
  assert.equal(read().safe, true);
  dirty = true;
  assert.match(apply().summary, /Workflow/);
  saving = true;
  dirty = false;
  assert.match(apply().summary, /Saving Workflow/);
  saving = false;
  dirty = true; // save failed
  assert.equal(apply().safe, false);
  assert.equal(reloads, 0);
  dirty = false;
  assert.equal(apply().safe, true);
  apply();
  assert.equal(reloads, 1);
  release();
  assert.deepEqual(collectPendingLocalEdits(target), []);
});

test('the host respects pending work in the side pane and stored drafts without running actions', () => {
  const host = new EventTarget(), child = new EventTarget();
  const frames = [{ contentWindow: child } as HTMLIFrameElement];
  const release = trackLocalEdits('Phone pairing', () => ({ pending: true }), child);
  const read = () => checkUpdate(collectPendingLocalEdits(host, frames));
  assert.equal(read().safe, false);
  assert.match(read().summary, /Phone pairing in progress/);
  release();
  assert.equal(read().safe, true);
  assert.equal(checkUpdate([], [{ id: '1', label: 'Note', saved: false, savedAtMs: null }]).safe, false);
  trackLocalEdits('Unavailable editor', () => { throw Error(); }, host);
  assert.equal(read().safe, false);
});
