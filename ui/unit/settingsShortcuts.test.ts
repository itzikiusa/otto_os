import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chordFromKey, prettyChord } from '../src/lib/chords.ts';
import { shortcutConflict } from '../src/lib/shortcutConflicts.ts';
import { componentFunctions } from './componentFunctions.ts';

test('shifted punctuation stays one parseable physical key in a desktop shortcut', () => {
  const chord = (key: string, code: string) => chordFromKey({ key, code, metaKey: true, shiftKey: true } as KeyboardEvent);
  assert.equal(chord('+', 'Equal'), 'Cmd+Shift+=');
  assert.equal(chord('?', 'Slash'), 'Cmd+Shift+/');
  assert.equal(chord('{', 'BracketLeft'), 'Cmd+Shift+[');
  assert.equal(prettyChord(chord('@', 'Digit2')!), '⌘⇧2');
  assert.equal(chord('+', 'NumpadAdd'), 'Cmd+Shift+NumpadAdd');
  assert.equal(chord('2', 'Numpad2'), 'Cmd+Shift+Numpad2');
});

function recorder(component: string) {
  const saved: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/' + component + '.svelte', import.meta.url),
    ['onRecordKey'], { recording: true, chordFromKey,
      stopRecording: () => { c.recording = false; },
      save: (v: string) => saved.push(v), setChord: (v: string) => saved.push(v) });
  return (key: string, extra: object) => {
    let prevented = false;
    c.onRecordKey({ key, code: key, ...extra, preventDefault() { prevented = true; }, stopPropagation() {} });
    return { prevented, saved };
  };
}

test('Tab and Shift+Tab leave either shortcut recorder without rebinding the shortcut', () => {
  for (const component of ['SnipSettings', 'ShortcutRow']) {
    for (const shiftKey of [false, true]) {
      assert.deepEqual(recorder(component)('Tab', { shiftKey }), { prevented: false, saved: [] });
    }
  }
});

test('Reset cannot overwrite a custom snip shortcut before the desktop reports its saved chord', async () => {
  const calls: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/SnipSettings.svelte', import.meta.url), ['save'],
    { loading: true, unavailable: false, saving: null, saveError: '', accel: '', pretty: prettyChord, toasts: { success() {} } },
    { '#desktop/core': { invoke: async (name: string) => { calls.push(name); } } });
  await c.save('Cmd+Ctrl+Shift+2');
  assert.deepEqual(calls, []);
  c.loading = false;
  c.accel = 'Cmd+Alt+D';
  await c.save('Cmd+Ctrl+Shift+2');
  assert.deepEqual(calls, ['snip_set_shortcut']);
});

test('keyboard recording returns focus once Change is enabled, unless the user moved on', async () => {
  for (const component of ['SnipSettings', 'ShortcutRow']) {
    for (const move of [false, true]) {
      const body = {};
      let disabled = false;
      let focused = false;
      const document = { activeElement: body, body };
      let finish!: () => void;
      function save() {
        disabled = true;
        return new Promise<void>(resolve => { finish = () => { disabled = false; resolve(); }; });
      }
      const c = componentFunctions(new URL('../src/modules/settings/' + component + '.svelte', import.meta.url),
        ['onRecordKey', 'stopRecording', 'restoreFocus'], {
          recording: true, chordFromKey, saveError: '', shortcutConflict, save, setChord: save, queueMicrotask, document, tick: async () => {},
          changeBtn: { focus() { if (!disabled) focused = true; } },
        });
      c.onRecordKey({ key: 'F9', code: 'F9', metaKey: true, ctrlKey: true, preventDefault() {}, stopPropagation() {} });
      await new Promise<void>(resolve => setImmediate(resolve));
      if (move) document.activeElement = {};
      finish();
      await new Promise<void>(resolve => setImmediate(resolve));
      assert.equal(focused, !move, component);
    }
  }
});
