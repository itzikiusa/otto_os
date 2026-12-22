// Global key map: chords a focused editor owns must never reach the global
// dispatcher (node:test, Node's built-in type stripping).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { editorOwnsChord, type FocusLike } from '../src/lib/keys.ts';

const key = (k: string, shiftKey = false, altKey = false) => ({ key: k, shiftKey, altKey });
const cm: FocusLike = { tagName: 'DIV', closest: (s) => (s === '.cm-editor' ? {} : null) };
const input: FocusLike = { tagName: 'INPUT', closest: () => null };
const body: FocusLike = { tagName: 'BODY', closest: () => null };

test('CodeMirror keeps ⌘D / ⌘[ / ⌘] / ⌘U / ⌘I', () => {
  for (const k of ['d', 'D', '[', ']', 'u', 'i']) assert.equal(editorOwnsChord(key(k), cm), true, k);
  assert.equal(editorOwnsChord(key('u', true), cm), true, '⌘⇧U is redoSelection');
});

test('global chords still work inside CodeMirror', () => {
  for (const k of ['k', 'w', 't', 'j', '1', 'f', '=', '-', '0']) {
    assert.equal(editorOwnsChord(key(k), cm), false, k);
  }
  assert.equal(editorOwnsChord(key('d', true), cm), false, '⌘⇧D horizontal split');
  assert.equal(editorOwnsChord(key('d', false, true), cm), false, '⌥ combos are not ours to judge');
});

test('⌘U never fires from a plain text field; ⌘D still splits there', () => {
  assert.equal(editorOwnsChord(key('u'), input), true);
  assert.equal(editorOwnsChord(key('u'), { tagName: 'DIV', isContentEditable: true }), true);
  assert.equal(editorOwnsChord(key('d'), input), false);
});

test('nothing focused / page body → the global map handles everything', () => {
  for (const k of ['d', '[', 'u', 'i']) {
    assert.equal(editorOwnsChord(key(k), body), false, k);
    assert.equal(editorOwnsChord(key(k), null), false, k);
  }
});

import { appModifier, installKeyMap, isMacPlatform, keyContext } from '../src/lib/keys.ts';

test('⌃ never stands in for ⌘ on a Mac — ⌃K/⌃T/⌃W are text editing there', () => {
  const ctrl = { metaKey: false, ctrlKey: true };
  assert.equal(appModifier(ctrl, false, true), false, 'Mac text field: ⌃ is not the app modifier');
  assert.equal(appModifier(ctrl, false, false), true, 'non-Mac remote client: ⌃ stands in for ⌘');
  assert.equal(appModifier(ctrl, true, false), false, 'terminal owns ⌃ everywhere');
  for (const mac of [true, false]) {
    for (const term of [true, false]) {
      assert.equal(appModifier({ metaKey: true, ctrlKey: false }, term, mac), true, 'real ⌘ always counts');
    }
  }
});

test('isMacPlatform recognises Mac / iOS clients only', () => {
  assert.equal(isMacPlatform({ platform: 'MacIntel' }), true);
  assert.equal(isMacPlatform({ platform: 'iPad' }), true);
  assert.equal(isMacPlatform({ platform: '', userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)' }), true);
  assert.equal(isMacPlatform({ platform: 'Win32' }), false);
  assert.equal(isMacPlatform({ platform: 'Linux x86_64' }), false);
});

test('installKeyMap routes Option+⌘ IDE chords (⌥⌘R, ⌥⌘L, ⌥⌘O, ⌥⌘S) to pageChords even inside CodeMirror', () => {
  const listenerBox: { fn: ((e: KeyboardEvent) => void) | null } = { fn: null };
  const prevWindow = (globalThis as Record<string, unknown>).window;
  const prevDocument = (globalThis as Record<string, unknown>).document;
  const prevNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const prevPageChords = keyContext.pageChords;
  const prevTermFocused = keyContext.terminalFocused;

  const focusedCmEl = {
    tagName: 'DIV',
    isContentEditable: true,
    closest: (sel: string) => (sel.includes('.cm-editor') ? {} : null),
  };

  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { platform: 'MacIntel', userAgent: 'Macintosh' },
  });
  (globalThis as Record<string, unknown>).window = {
    addEventListener: (type: string, fn: (e: KeyboardEvent) => void) => {
      if (type === 'keydown') listenerBox.fn = fn;
    },
    removeEventListener: (type: string) => {
      if (type === 'keydown') listenerBox.fn = null;
    },
  };
  (globalThis as Record<string, unknown>).document = { activeElement: focusedCmEl, body: {} };

  const claimed: string[] = [];
  const globalActions: string[] = [];
  keyContext.terminalFocused = false;
  keyContext.pageChords = (e: KeyboardEvent) => {
    if (e.metaKey && e.altKey) {
      claimed.push(e.code || e.key);
      e.preventDefault();
      return true;
    }
    return false;
  };

  const uninstall = installKeyMap((action) => { globalActions.push(action); });
  try {
    const dispatchKey = listenerBox.fn;
    assert.ok(dispatchKey);
    for (const [k, code] of [['r', 'KeyR'], ['l', 'KeyL'], ['o', 'KeyO'], ['s', 'KeyS']] as const) {
      let prevented = false;
      dispatchKey({
        key: k,
        code,
        metaKey: true,
        altKey: true,
        ctrlKey: false,
        shiftKey: false,
        preventDefault: () => { prevented = true; },
      } as unknown as KeyboardEvent);
      assert.equal(prevented, true, `expected ⌥⌘${k.toUpperCase()} to be handled by pageChords`);
    }
    assert.deepEqual(claimed, ['KeyR', 'KeyL', 'KeyO', 'KeyS']);
    assert.deepEqual(globalActions, []);

    // Plain ⌘D inside CodeMirror is still owned by the editor and never reaches pageChords or global dispatch.
    let cmdDClaimed = false;
    keyContext.pageChords = () => { cmdDClaimed = true; return true; };
    dispatchKey({
      key: 'd',
      code: 'KeyD',
      metaKey: true,
      altKey: false,
      ctrlKey: false,
      shiftKey: false,
      preventDefault: () => {},
    } as unknown as KeyboardEvent);
    assert.equal(cmdDClaimed, false);

    // Terminal focus keeps ownership of Option+⌘ keys away from pageChords.
    keyContext.terminalFocused = true;
    let termClaimed = false;
    keyContext.pageChords = () => { termClaimed = true; return true; };
    dispatchKey({
      key: 'r',
      code: 'KeyR',
      metaKey: true,
      altKey: true,
      ctrlKey: false,
      shiftKey: false,
      preventDefault: () => {},
    } as unknown as KeyboardEvent);
    assert.equal(termClaimed, false);
  } finally {
    uninstall();
    keyContext.pageChords = prevPageChords;
    keyContext.terminalFocused = prevTermFocused;
    if (prevWindow === undefined) delete (globalThis as Record<string, unknown>).window;
    else (globalThis as Record<string, unknown>).window = prevWindow;
    if (prevDocument === undefined) delete (globalThis as Record<string, unknown>).document;
    else (globalThis as Record<string, unknown>).document = prevDocument;
    if (prevNavigator) Object.defineProperty(globalThis, 'navigator', prevNavigator);
  }
});

test('⌘B folds the page\'s list, except in the IDE\'s code editor, where it is Go to Definition / Bold', () => {
  const box: { fn: ((e: KeyboardEvent) => void) | null } = { fn: null };
  const g = globalThis as Record<string, unknown>;
  const prev = { window: g.window, document: g.document, chords: keyContext.pageChords, toggle: keyContext.listPaneToggle, term: keyContext.terminalFocused };
  g.window = { addEventListener: (type: string, fn: (e: KeyboardEvent) => void) => { if (type === 'keydown') box.fn = fn; }, removeEventListener: () => {} };
  let toggled = 0;
  keyContext.terminalFocused = false;
  keyContext.pageChords = null;
  keyContext.listPaneToggle = () => () => { toggled++; };
  const uninstall = installKeyMap(() => {});
  const press = (inside: string[]): boolean => {
    let prevented = false;
    g.document = { activeElement: { tagName: 'DIV', closest: (sel: string) => (inside.includes(sel) ? {} : null) }, body: {} };
    box.fn!({ key: 'b', code: 'KeyB', metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, preventDefault: () => { prevented = true; } } as unknown as KeyboardEvent);
    return prevented;
  };
  try {
    assert.equal(press([]), true);
    assert.equal(toggled, 1, 'the page: its list folds');
    assert.equal(press(['.cm-editor']), true);
    assert.equal(toggled, 2, 'another CodeMirror (SQL, composer): unchanged');
    assert.equal(press(['.cm-editor', '.ide-editor-area .cm-editor']), false, 'left for the editor');
    assert.equal(toggled, 2);
    keyContext.pageChords = (e) => { e.preventDefault(); return true; };
    assert.equal(press(['.cm-editor', '.ide-editor-area .cm-editor']), true, 'the Standard keymap claims it first');
  } finally {
    uninstall();
    g.window = prev.window; g.document = prev.document;
    keyContext.pageChords = prev.chords; keyContext.listPaneToggle = prev.toggle; keyContext.terminalFocused = prev.term;
  }
});
