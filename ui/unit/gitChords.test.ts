import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { GIT_CHORDS, gitChordFor } from '../src/lib/gitChords.ts';
import { KEYMAP } from '../src/lib/shortcutSheet.ts';

const { gitRepoCommands } = loadSource(new URL('../src/modules/git/gitCommands.ts', import.meta.url), {
  '../../lib/gitChords': { GIT_CHORDS, gitShortcut: (id: string) => GIT_CHORDS.find((c) => c.id === id)?.keys },
});

// G-545 / G-543 / G-544: Git's chords, its ⌘K entries, and that no chord shadows an app-level one.

const ev = (c: { code: string; shift?: boolean; alt?: boolean }) => ({
  code: c.code, key: c.code.slice(3).toLowerCase(), metaKey: true, ctrlKey: false, shiftKey: !!c.shift, altKey: !!c.alt,
  defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, target: null,
});

test('no two Git chords are the same, and each maps back to its command', () => {
  const keys = GIT_CHORDS.map((c) => c.keys);
  assert.equal(new Set(keys).size, keys.length);
  for (const c of GIT_CHORDS) assert.equal(gitChordFor(ev(c) as unknown as KeyboardEvent), c.id);
  assert.equal(gitChordFor({ ...ev(GIT_CHORDS[0]), metaKey: false } as unknown as KeyboardEvent), null, 'needs ⌘');
});

test('no Git chord is an app-level chord: the global key map ignores every one', () => {
  let handler: ((e: unknown) => void) | null = null;
  const win = { addEventListener: (type: string, fn: (e: unknown) => void) => { if (type === 'keydown') handler = fn; }, removeEventListener() {} };
  const doc = { activeElement: null };
  const { installKeyMap, keyContext } = loadSource(new URL('../src/lib/keys.ts', import.meta.url), {}, { window: win, document: doc, navigator: { platform: 'MacIntel', userAgent: 'Mac' }, KeyboardEvent: class {} }, { relative: true });
  const fired: string[] = [];
  installKeyMap((action: string) => fired.push(action));
  keyContext.pageChords = null;
  for (const c of GIT_CHORDS) {
    const e = ev(c);
    handler!(e);
    assert.equal(e.defaultPrevented, false, `${c.keys} is taken by the app`);
  }
  assert.deepEqual(fired, []);
  // The probe itself works: a real app chord fires.
  handler!(ev({ code: 'KeyJ' }));
  assert.deepEqual(fired, ['toggleRight']);
});

const actions = () => {
  const ran: string[] = [];
  const a = new Proxy({}, { get: (_t, k: string) => () => ran.push(k) });
  return { ran, a: a as never };
};

test('every Git chord and every toolbar verb has a ⌘K entry; one that can\'t run says why', () => {
  const { ran, a } = actions();
  const cmds: { id: string; shortcut?: string; disabled?: boolean; detail?: string; title: string; run: () => void }[] = gitRepoCommands({ branch: 'main', upstream: null, clean: true, noStash: true, pullWhy: 'HEAD is detached', pushWhy: 'HEAD is detached' }, a);
  const ids = cmds.map((c) => c.id);
  for (const id of ['git.fetch', 'git.pull', 'git.push', 'git.commit', 'git.switch-branch', 'git.branch', 'git.stash', 'git.stash-named', 'git.pop', 'git.stashes', 'git.search']) {
    assert.ok(ids.includes(id), id);
  }
  for (const c of GIT_CHORDS) assert.equal(cmds.find((x) => x.id === c.id)?.shortcut, c.keys, c.id);
  const pull = cmds.find((c) => c.id === 'git.pull')!;
  assert.equal(pull.disabled, true);
  assert.equal(pull.detail, 'HEAD is detached');
  pull.run();
  assert.deepEqual(ran, [], 'a disabled entry runs nothing');
  assert.match(cmds.find((c) => c.id === 'git.stash')!.detail!, /clean/);
  assert.equal(cmds.find((c) => c.id === 'git.push')!.title, 'Publish branch');
  cmds.find((c) => c.id === 'git.switch-branch')!.run();
  assert.deepEqual(ran, ['switchBranch']);
});

test('the ? sheet lists every Git chord', () => {
  const rows = KEYMAP.flatMap((g) => g.bindings).map((b) => `${b.keys} → ${b.label}`);
  for (const c of GIT_CHORDS) assert.ok(rows.includes(`${c.keys} → On the Git page: ${c.label}`), c.keys);
});
