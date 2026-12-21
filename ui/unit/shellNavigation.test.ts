import test from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { BUILTIN_PAGES, builtinEnabled, moveWithinGroup } from '../src/lib/sidebar.ts';
import { knownRoute } from '../src/lib/routeKeys.ts';

const shell = (name: string) => new URL('../src/shell/' + name, import.meta.url);

function panel() {
  const a = { id: 'a', settings: { notes: 'old' } };
  const b = { id: 'b', settings: { notes: 'other' } };
  const saving = deferred<void>();
  const writes: string[][] = [];
  const ctx = componentFunctions(shell('RightPanel.svelte'), ['loadNotes', 'flushNotes', 'onNotesInput'], {
    notes: '', notesLoadedFor: null, saveState: 'idle', notesError: '',
    saveTimer: null, pendingNotes: null, notesSaveSeq: 0,
    notesDrafts: new Map(),
    notesKey: (id: string, token: string) => token + id, getToken: () => 'same', untrack: (f: () => void) => f(),
    loadErrorText: String, toastError: () => {},
    ws: { current: a, saveNotes: async (text: string, id: string) => {
      writes.push([id, text]);
      if (writes.length === 1) await saving.promise;
      (id === 'a' ? a : b).settings.notes = text;
    } },
  });
  ctx.loadNotes();
  ctx.onNotesInput('new');
  const pending = ctx.flushNotes();
  ctx.ws.current = b;
  ctx.loadNotes();
  assert.equal(ctx.notes, 'other');
  ctx.ws.current = a;
  ctx.loadNotes();
  return { ctx, saving, writes, pending };
}

test('returning to a workspace while notes save retains edits for the next keystroke', async () => {
  const { ctx, saving, writes, pending } = panel();
  ctx.onNotesInput('new!');
  saving.resolve();
  await pending;
  await ctx.flushNotes();
  ctx.loadNotes();
  assert.deepEqual(writes, [['a', 'new'], ['a', 'new!']]);
  assert.equal(ctx.notes, 'new!');
});

test('an offline save after leaving and returning exposes the same draft for Retry', async () => {
  const { ctx, saving, pending, writes } = panel();
  saving.reject(new Error('offline'));
  await pending;
  ctx.loadNotes();
  assert.equal(ctx.saveState, 'error');
  assert.equal(ctx.notes, 'new');
  await ctx.flushNotes();
  assert.deepEqual(writes, [['a', 'new'], ['a', 'new']]);
});

test('removing the last workspace clears its notes from the inspector', async () => {
  const { ctx, saving, pending } = panel();
  saving.resolve();
  await pending;
  ctx.ws.current = null;
  ctx.loadNotes();
  assert.equal(ctx.notes, '');
  assert.equal(ctx.notesLoadedFor, null);
});

test('unrecognized page names that overlap object keys still show the route gate', () => {
  const c = componentFunctions(shell('pages.svelte.ts'), ['pageKeyOf', 'canPrefetch'], {
    knownRoute, NOT_SHELL: new Set(), BUILTIN_PAGES, builtinEnabled, ROUTE_GATE: 'gate',
    lightMode: { active: false }, lightRouteAllowed: (id: string) => id === 'home', routeLocked: () => false,
  });
  for (const key of ['toString', 'constructor', '__proto__']) {
    assert.equal(c.pageKeyOf([key]), 'gate');
    assert.equal(c.canPrefetch(key), false);
  }
  assert.equal(c.pageKeyOf(['home']), 'home');
  assert.equal(c.pageKeyOf(['ide?ws=second&mode=full']), 'gate');
});

test('moving a navigator item in edit mode skips modules displayed only in Favorites', () => {
  const resolved = ['home', 'agents', 'threads'].map(id => ({ id, label: id, group: 'work' }));
  let order = resolved.map(m => m.id);
  const c = componentFunctions(shell('Navigator.svelte'), ['move'], {
    isFav: () => false, favIds: ['agents'], resolved, moveWithinGroup, refocus() {}, moveBtn() {},
    ui: { sidebarFavorites: ['agents'], setSidebarOrder: (next: string[]) => { order = next; } },
  });
  c.move(resolved[0], 1);
  assert.deepEqual(order.filter(id => id !== 'agents'), ['threads', 'home']);
});

test('clearing notifications only dismisses confirmed IDs and does not blame new arrivals on a failed clear', async () => {
  const answer = deferred<boolean>();
  const messages: string[] = [];
  const notices = [{ id: 'seen', created_at: '1' }, { id: 'reused', created_at: '2' }];
  const c = componentFunctions(shell('NotificationBell.svelte'), ['clearAll', 'noticeSelection'], {
    close() {}, plural: String, confirmer: { ask: () => answer.promise },
    notifications: { notices, displayed: notices, clear() { notices.splice(0); }, dismissMany(ids: string[]) {
      for (const id of ids) notices.splice(notices.findIndex(n => n.id === id), 1);
    } },
    toasts: { error: (message: string) => messages.push(message) },
  });
  const clearing = c.clearAll();
  notices[1].created_at = '3';
  notices.push({ id: 'unseen', created_at: '4' });
  answer.resolve(true);
  await clearing;
  assert.deepEqual(notices, [{ id: 'reused', created_at: '3' }, { id: 'unseen', created_at: '4' }]);
  assert.deepEqual(messages, []);
});

test('a failed command reports to its original space even after switching', async () => {
  const run = deferred<void>();
  const spaces: number[] = [];
  const c = componentFunctions(new URL('../src/lib/components/FloatingBar.svelte', import.meta.url),
    ['runCommand', 'addTurn', 'newId', 'replyPatch'], {
      spaceIdx: 0, closeBar() {}, recordUsage() {}, loadErrorText: String,
      barStore: { addTurn: (idx: number) => spaces.push(idx) },
    });
  const pending = c.runCommand({ title: 'Open', run: () => run.promise });
  c.spaceIdx = 1;
  run.reject(new Error('offline'));
  await pending;
  assert.deepEqual(spaces, [0]);
});

test('a debounced edit interrupted by a sign-in change remains retryable only for the original session', async () => {
  const { ctx, saving, pending, writes } = panel();
  saving.resolve();
  await pending;
  ctx.onNotesInput('unsent');
  ctx.getToken = () => 'other';
  await ctx.flushNotes();
  assert.deepEqual(writes, [['a', 'new']]);
  ctx.loadNotes();
  assert.equal(ctx.notes, 'new');
  ctx.getToken = () => 'same';
  ctx.loadNotes();
  assert.equal(ctx.saveState, 'error');
  await ctx.flushNotes();
  assert.deepEqual(writes, [['a', 'new'], ['a', 'unsent']]);
});
