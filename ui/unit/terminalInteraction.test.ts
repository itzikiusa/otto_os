import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { componentFunctions } from './componentFunctions.ts';
import { TermInputRecoveryController } from '../src/lib/components/termInputRecovery.ts';
import { inputFrames } from '../src/lib/components/termRoom.ts';
import { terminalReply } from '../src/lib/components/terminalInput.ts';

const src = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
const require = createRequire(import.meta.url);
const { Terminal } = require('@xterm/xterm') as typeof import('@xterm/xterm');
const { SearchAddon } = require('@xterm/addon-search') as typeof import('@xterm/addon-search');

// Use xterm's real buffer and search addon. Only the DOM selection needs a stand-in.
async function findFixture(t: import('node:test').TestContext) {
  const term = new Terminal({ cols: 40, rows: 10, allowProposedApi: true });
  t.after(() => term.dispose());
  let selection: ReturnType<typeof term.getSelectionPosition>;
  term.getSelectionPosition = () => selection;
  term.clearSelection = () => { selection = undefined; };
  term.select = (x, y, size) => { selection = { start: {x, y}, end: {x: x + size, y} }; };
  const search = new SearchAddon();
  term.loadAddon(search);
  await new Promise<void>(resolve => term.write('Error\r\nerror\r\nError', resolve));
  const results: number[] = [];
  search.onDidChangeResults(evt => results.push(evt.resultCount));
  let task = () => {};
  const p = componentFunctions(src, ['refreshFind', 'cancelLocalFind', 'scheduleLocalFind', 'runLocalSearch', 'findNext',
    'searchOpts', 'goToServerMatch', 'resetFind', 'clearLocalHighlights'], {
    findOpen: true, parkFind() {}, keyContext: {}, openFind() {}, serverSearchQueue: [], serverSearchTimer: null, serverSearchPending: false,
    term, search, findQuery: 'Error', findCaseSensitive: false, findRegex: false, searchDecorations: {},
    localFindTimer: null, LOCAL_FIND_DEBOUNCE_MS: 100, localMiss: false, localIdx: -1, localCount: 0,
    serverMatches: [{ line: 0, text: 'Error' }, { line: 2, text: 'Error' }], serverMatchIdx: -1,
    scheduleServerSearch() {}, setTimeout(fn: () => void) { task = fn; return 1; }, queueMicrotask() {},
  });
  return {term, results, p, run() { p.refreshFind(); task(); }};
}

test('changing case mode refreshes the local highlight count for the same query', async t => {
  const f = await findFixture(t);
  f.run();
  f.p.findCaseSensitive = true;
  f.run();
  assert.deepEqual(f.results, [3, 2]);
});

test('Enter after a single-character preview counts and highlights every occurrence', async t => {
  const f = await findFixture(t);
  f.p.findQuery = 'E';
  f.run();
  assert.deepEqual(f.results, []);
  f.p.findNext();
  assert.deepEqual(f.results, [3]);
});

test('clicking a repeated matching line selects that occurrence even after the same local search', async t => {
  const f = await findFixture(t);
  f.run();
  for (const idx of [0, 1, 0]) {
    f.p.goToServerMatch(idx);
    assert.equal(f.term.getSelectionPosition()?.start.y, idx * 2);
  }
});

test('closing Find replaces the previous Add to chat selection, including a miss', () => {
  const seen: string[] = [];
  const textarea = {value: 'previous', select() {}};
  let current = 'new';
  const p = componentFunctions(src, ['closeFind'], {
    resetFind() {}, composing: false, onselection: (text: string) => seen.push(text),
    term: { focus() {}, textarea, hasSelection: () => !!current, getSelection: () => current },
  });
  p.closeFind(); current = ''; p.closeFind();
  assert.deepEqual(seen, ['new', '']);
  assert.equal(textarea.value, '');
});

test('parking another split preserves terminal keyboard ownership', () => {
  const active = () => {};
  const keyContext = { terminalFocused: true, openFind: active };
  const p = componentFunctions(src, ['onTermBlur'], { keyContext, openFind() {} });
  p.onTermBlur();
  assert.equal(keyContext.terminalFocused, true);
  assert.equal(keyContext.openFind, active);
  p.openFind = active; p.onTermBlur();
  assert.equal(keyContext.terminalFocused, false);
  assert.equal(keyContext.openFind, null);
});

test('Shift+Enter confirming an IME candidate does not send a standalone terminal newline', () => {
  const inputs: string[] = [];
  const p = componentFunctions(src, ['termKeyHandler', 'onTermData', 'sendTrackedUserInput'], {
    readOnly: false, noteTerminalKey() {}, optionMetaHintDeps: {}, composing: false,
    dormantView: false, keyLat: null, terminalReply, inputFrames, resyncOnInput() {},
    inputRecovery: new TermInputRecoveryController(), sock: {readyState: 1}, WebSocket: {OPEN: 1}, socketFactory: null,
    sendJson(frame: {data: string; seq: number; user: boolean}) {
      assert.equal(frame.user, true);
      assert.equal(frame.seq, 1);
      inputs.push(Buffer.from(frame.data, 'base64').toString());
      return true;
    },
  });
  let prevented = 0;
  const key = {type: 'keydown', key: 'Enter', shiftKey: true, preventDefault() { prevented++; }, stopPropagation() {}};
  // false prevents xterm's Enter mapping; leave the IME's native default intact.
  assert.equal(p.termKeyHandler({...key, isComposing: true}), false);
  assert.equal(p.termKeyHandler({...key, keyCode: 229}), false);
  assert.equal(prevented, 0);
  assert.deepEqual(inputs, []);
  assert.equal(p.termKeyHandler(key), false);
  assert.equal(prevented, 1);
  assert.deepEqual(inputs, ['\x1b\r']);
});

test('an access refresh leaves a pending reconnect handshake in flight', () => {
  let attempts = 0;
  const p = componentFunctions(src, ['reconnect'], {
    connected: false, exitCode: null, closedByUs: false, disconnected: false, reconnecting: true,
    WebSocket: {CONNECTING: 0}, sock: {readyState: 0}, resetRetries() {}, connect() { attempts++; },
  });
  p.reconnect();
  assert.equal(attempts, 0);
  p.sock.readyState = 3; p.reconnect();
  assert.equal(attempts, 1);
});

test('a process already ended on attach, or a failed resume, shows the correct overlay until revival', () => {
  const p = componentFunctions(src, ['onTermFrame'], {
    exitCode: null, socketFactory: null, dormantView: false, resumable: false, viewAttach: false,
    onstatus: null, probingAfterExit: false, exitProbes: 0,
  });
  const status = (status: string) => p.onTermFrame({type: 'status', status});
  status('exited');
  assert.equal(p.exitCode, 0);
  status('starting');
  assert.equal(p.exitCode, null);
  status('reconnectable');
  assert.equal(p.exitCode, 0);
  status('running');
  assert.equal(p.exitCode, null);
  p.viewAttach = true;
  status('reconnectable');
  assert.equal(p.dormantView, true);
  status('running');
  assert.equal(p.dormantView, false);
  p.onTermFrame({type: 'exit', code: 7}); status('exited');
  assert.equal(p.exitCode, 7);
});

test('Enter during the mode-change debounce refreshes cached decorations too', async t => {
  const f = await findFixture(t);
  f.run();
  f.p.findCaseSensitive = true;
  f.p.refreshFind();
  f.p.findNext();
  assert.deepEqual(f.results, [3, 2]);
});

test('a pending output refresh after Find closes cannot erase the next manual selection', async t => {
  const f = await findFixture(t);
  f.run();
  await new Promise<void>(done => f.term.write(' output', done));
  f.p.resetFind();
  f.term.select(1, 1, 2);
  await new Promise(resolve => setTimeout(resolve, 250));
  assert.equal(f.term.getSelectionPosition()?.start.y, 1);
});

test('an incomplete regex clears the preceding match instead of leaving it ready to copy', async t => {
  const f = await findFixture(t);
  f.run();
  assert.ok(f.term.getSelectionPosition());
  f.p.serverMatches = [];
  f.p.findRegex = true;
  f.p.findQuery = 'Error[';
  f.run();
  assert.equal(f.p.localMiss, true);
  assert.equal(f.term.getSelectionPosition(), undefined);
});

test('Ctrl+Shift+V explains clipboard denial after consuming the native paste shortcut', async () => {
  const notices: string[] = [];
  const p = componentFunctions(src, ['termKeyHandler', 'pasteFromClipboard'], {
    readOnly: false, noteTerminalKey() {}, optionMetaHintDeps: {}, term: {}, sessionId: 't', sock: {}, transformFrame: null,
    navigator: {clipboard: {readText: async () => { throw new Error('denied'); }}},
    toasts: {info: (message: string) => notices.push(message)},
  });
  const key = {type: 'keydown', key: 'V', shiftKey: true, ctrlKey: true, preventDefault() {}, stopPropagation() {}};
  assert.equal(p.termKeyHandler(key), false);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(notices.length, 1);
  p.navigator.clipboard = undefined;
  assert.equal(p.termKeyHandler(key), false);
  assert.equal(notices.length, 2);
});
