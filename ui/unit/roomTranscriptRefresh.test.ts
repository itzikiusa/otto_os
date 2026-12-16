import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { stableGroupTurns } from '../src/modules/agents/conversation/format.ts';
import { ChatCadence } from '../src/modules/rooms/chatCadence.ts';
import { TURN_CAP } from '../src/lib/stores/transcriptTrim.ts';

const turn = (id: number, md = String(id)) => ({
  id: String(id), role: 'user', blocks: [{ kind: 'text', md }], system: [],
});
const page = (first: number, last: number) => ({
  turns: Array.from({ length: last - first + 1 }, (_, i) => turn(first + i)),
  cursor: String(first), has_earlier: first > 1,
});

function room(...pages: unknown[]) {
  return componentFunctions(new URL('../src/modules/rooms/RoomConversation.svelte', import.meta.url),
    ['refresh', 'loadEarlier', 'mergeTurns', 'nearBottom', 'transcriptKey', 'jumpToLatest', 'resumeTail', 'showEarlierWindow', 'showLaterWindow'], {
      origin: '', credential: {}, destroyed: false, error: '', loaded: false, unavailable: '',
      hasEarlier: false, earlierTurns: [], earlierCursor: null, loadingEarlier: false, earlierError: '',
      lastKey: '', tailDeferred: false, cadence: new ChatCadence(), ctx: {}, scroller: null, followTail: true, windowStart: 0,
      TURN_WINDOW: 50, TURN_WINDOW_STEP: 25, TURN_CAP, conv: { turns: [] }, items: [], itemCache: new Map(),
      stableGroupTurns, tick: async () => {}, loadErrorText: String,
      fetchRoomTranscript: async () => pages.shift(),
    });
}

test('a completed tool call updates the room even without a new block or turn', async () => {
  const tool = (result: unknown) => ({ ...page(1, 1), turns: [
    { ...turn(1), role: 'assistant', blocks: [{ kind: 'tool_call', id: 't', result }] },
  ] });
  const s = room(tool(null), tool(null), tool({ ok: true, text: 'done' }));
  await s.refresh();
  const first = s.items[0];
  await s.refresh();
  assert.equal(s.items[0], first);
  assert.equal(s.cadence.ms, 5000);
  await s.refresh();
  assert.equal(s.items[0].blocks[0].result?.text, 'done');
  assert.equal(s.cadence.ms, 2500);
});

test('a moving room tail cannot open a gap after loading older turns', async () => {
  const s = room(page(81, 160), page(1, 80), page(82, 161));
  await s.refresh();
  await s.loadEarlier();
  await s.refresh();
  assert.deepEqual(Array.from(s.conv.turns, (t: any) => t.id), page(1, 161).turns.map(t => t.id));
  assert.equal(s.hasEarlier, false);
});

test('a moving tail while paging retains the boundary until the older response arrives', async () => {
  const older = deferred<unknown>();
  const s = room(page(81, 160), older.promise, page(82, 161));
  await s.refresh();
  const pending = s.loadEarlier();
  await s.refresh();
  older.resolve(page(1, 80));
  await pending;
  assert.equal(s.conv.turns.length, 161);
  assert.equal(s.conv.turns[80].id, '81');
});

test('after a disjoint poll, a stale history response cannot suppress paging in the missing turns', async () => {
  const older = deferred<unknown>();
  const s = room(page(81, 160), older.promise, page(201, 280));
  await s.refresh();
  const pending = s.loadEarlier();
  await s.refresh();
  older.resolve(page(1, 80));
  await pending;
  assert.equal(s.earlierCursor, '201');
  assert.equal(s.hasEarlier, true);
  assert.equal(s.conv.turns.length, 80);
});

test('a long-running room does not accumulate unbounded tail pages behind a history reader', async () => {
  const pages = Array.from({ length: 12 }, (_, i) => page(1 + i * 60, 80 + i * 60));
  const s = room(...pages, pages.at(-1));
  await s.refresh();
  s.followTail = false;
  s.winStart = 0;
  s.wake = () => {};
  for (let i = 1; i < pages.length; i++) await s.refresh();
  assert.equal(s.conv.turns[0].id, '1');
  assert.ok(s.conv.turns.length <= TURN_CAP, String(s.conv.turns.length));
  await s.jumpToLatest();
  await s.refresh();
  assert.equal(s.conv.turns.at(-1).id, '740');
  assert.equal(s.earlierCursor, '661');
});

test('a room prompt stays pending across chat remounts and clears only on success', async () => {
  const delivered = deferred<void>();
  const composer = { draft: 'hello', sending: false, stopping: false, sendError: '' };
  let writes = 0;
  const attach = () => componentFunctions(new URL('../src/modules/rooms/RoomConversation.svelte', import.meta.url), ['submit'], {
    origin: '', credential: {}, grantEpoch: 1, composer, destroyed: false, cadence: new ChatCadence(),
    roomPrompt: () => { writes++; return delivered.promise; }, loadErrorText: String, scheduleWake() {},
  });
  const before = attach();
  const pending = before.submit();
  before.destroyed = true;
  const after = attach();
  const repeated = after.submit();
  delivered.resolve();
  await Promise.all([pending, repeated]);
  assert.equal(writes, 1);
  assert.equal(composer.draft, '');
  assert.equal(composer.sending, false);
  composer.draft = 'new attempt';
  after.roomPrompt = async () => { throw new Error('offline'); };
  await after.submit();
  assert.match(composer.sendError, /offline/);
  assert.equal(composer.draft, 'new attempt');
});

test('the room composer honors the advertised Escape interrupt while preserving IME input', () => {
  const calls: string[] = [];
  const s = componentFunctions(new URL('../src/modules/rooms/RoomConversation.svelte', import.meta.url), ['onKey'], {
    interrupt: () => calls.push('stop'), submit: () => calls.push('send'),
  });
  const e = {key: 'Escape', preventDefault() {}, stopPropagation() {}};
  s.onKey({...e, isComposing: true});
  s.onKey({...e, keyCode: 229, key: 'Enter'});
  s.onKey(e);
  assert.deepEqual(calls, ['stop']);
});

test('Show earlier moves back one step from the rendered tail even after returning to latest', async () => {
  const s = room(page(1, 80));
  await s.refresh();
  Object.defineProperty(s, 'winStart', { get: () => s.followTail ? s.items.length - s.TURN_WINDOW : s.windowStart });
  await s.showEarlierWindow();
  assert.equal(s.winStart, 5);
  await s.showEarlierWindow();
  assert.equal(s.winStart, 0);
  await s.jumpToLatest();
  assert.equal(s.winStart, 30);
  await s.showEarlierWindow();
  assert.equal(s.winStart, 5);
});

test('a reader away from the live tail keeps history across disjoint polls until jumping back', async () => {
  const s = room(page(81, 160), page(1, 80), page(250, 329), page(250, 329));
  s.wake = () => {};
  await s.refresh();
  await s.loadEarlier();
  await s.refresh();
  assert.equal(s.conv.turns[0].id, '1');
  assert.equal(s.tailDeferred, true);
  await s.jumpToLatest();
  await s.refresh();
  assert.equal(s.conv.turns[0].id, '250');
  assert.equal(s.earlierCursor, '250');
});

test('a delayed history response cannot undo Jump to latest or Show newer', async () => {
  for (const latest of [true, false]) {
    const older = deferred<unknown>();
    const s = room(page(81, 160), older.promise);
    await s.refresh();
    s.winStart = 0;
    s.followTail = false;
    const loading = s.loadEarlier();
    if (latest) await s.jumpToLatest();
    else s.showLaterWindow();
    older.resolve(page(1, 80));
    await loading;
    assert.equal(s.followTail, latest);
    assert.equal(s.windowStart, latest ? 0 : 25);
    assert.equal(s.loadingEarlier, false);
  }
});
