// The lobby and the recap archives follow rooms started, joined or ended
// elsewhere: no loading state, a failed read keeps the list, and the archive
// being read stays open.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const src = (p: string) => new URL(`../src/modules/rooms/${p}`, import.meta.url);
const lobby = (get: () => Promise<unknown>, more = {}) => componentFunctions(src('RoomLobby.svelte'), ['load', 'refresh'], {
  rooms: [{ room_id: 'r1' }], loading: false, error: '', loadSeq: 0, destroyed: false, loadErrorText: String, api: { get, bg: { get } }, ...more,
});

test('a room started elsewhere joins the lobby without a loading state', async () => {
  const d = deferred<unknown>();
  const page = lobby(() => d.promise);
  const pending = page.refresh();
  assert.equal(page.loading, false);
  d.resolve([{ room_id: 'r1' }, { room_id: 'r2' }]);
  await pending;
  assert.equal(page.rooms.length, 2);
});

test('a failed refresh keeps the rooms; a good one clears an earlier error', async () => {
  let down = true;
  const page = lobby(async () => { if (down) throw new Error('offline'); return []; });
  assert.equal(await page.refresh(), false);
  assert.equal(page.rooms.length, 1);
  assert.equal(page.error, '');
  page.error = 'offline';
  down = false;
  await page.refresh();
  assert.equal(page.error, '');
  assert.equal(page.rooms.length, 0);
});

test('a refresh never overtakes a load in progress and never strands its loading state', async () => {
  const answers: ReturnType<typeof deferred<unknown>>[] = [];
  const page = lobby(() => { const d = deferred<unknown>(); answers.push(d); return d.promise; });
  const first = page.load();
  const second = page.refresh();
  answers.at(-1)!.resolve([{ room_id: 'new' }]);
  await second;
  answers[0].resolve([{ room_id: 'old' }]);
  await first;
  assert.equal(page.loading, false);
  assert.equal(page.rooms[0].room_id, 'new');
});

const recaps = (answer: () => Promise<unknown>, selected = 'b') => componentFunctions(src('RoomRecapsPage.svelte'), ['load', 'refresh', 'show'], {
  archives: [{ id: 'a' }, { id: 'b' }], selected, loading: false, error: '', loadSeq: 0, destroyed: false, loadErrorText: String, recapRequest: answer,
});

test('a recap finished elsewhere joins the archives and the open one stays open', async () => {
  const page = recaps(async () => [{ id: 'c' }, { id: 'a' }, { id: 'b' }]);
  const pending = page.refresh();
  assert.equal(page.loading, false);
  await pending;
  assert.equal(page.archives.length, 3);
  assert.equal(page.selected, 'b');
});

test('the open recap deleted elsewhere opens the newest; a failure changes nothing', async () => {
  const page = recaps(async () => [{ id: 'a' }]);
  await page.refresh();
  assert.equal(page.selected, 'a');
  const offline = recaps(async () => { throw new Error('offline'); });
  assert.equal(await offline.refresh(), false);
  assert.equal(offline.archives.length, 2);
  assert.equal(offline.selected, 'b');
  assert.equal(offline.error, '');
});
