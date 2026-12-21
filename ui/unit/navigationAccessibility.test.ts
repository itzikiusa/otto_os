import test from 'node:test';
import { windowLocations } from '../src/shell/windowLocations.ts';
import type { Command } from '../src/lib/commands.svelte.ts';
import assert from 'node:assert/strict';
import { approvalUpdates, matchesPane, navigationCommands, offeredCommand, paneTarget } from '../src/lib/navigationIntent.ts';
import { readHostMsg, SIDE_NS } from '../src/lib/sidePane.ts';
import { availableModules, goToEntries, moduleHome } from '../src/lib/sidebar.ts';
import { shortcutConflict } from '../src/lib/shortcutConflicts.ts';
import { draftKey, readBarDraft, saveBarDraft } from '../src/lib/barDraft.ts';
import { layerCounters, pngFingerprint } from '../src/modules/snip/editableLayers.ts';

test('unbound, wrong, stale and ambiguous writes fail closed, including a reloaded document on the same route', () => {
  const msg = { ns: SIDE_NS, type: 'run-command', id: 'save' };
  assert.equal(readHostMsg(msg), null);
  assert.equal(readHostMsg({ ...msg, target: '' }), null);
  const live = paneTarget('new', 'me', 'a', 'ide/file');
  assert.deepEqual(readHostMsg({ ...msg, target: live }), { ...msg, target: live });
  let writes = 0;
  const save = { id: msg.id, title: 'Save', run() { writes++; } };
  for (const bad of ['', 'invalid', paneTarget('old', 'me', 'a', 'ide/file'), paneTarget('new','you','a','ide/file'),
      paneTarget('new','me','b','ide/file'), paneTarget('new','me','a','ide/other')]) {
    offeredCommand([save], msg.id, bad, live)?.run();
  }
  offeredCommand([save, save], msg.id, live, live)?.run();
  offeredCommand([{ ...save, disabled: true }], msg.id, live, live)?.run();
  assert.equal(writes, 0);
  assert.equal(matchesPane('invalid', 'me', 'a', 'ide/file'), false);
  assert.equal(matchesPane(live, 'me', 'b', 'ide/file'), false);
  assert.equal(matchesPane(live, 'me', 'a', 'ide/file'), true);
  offeredCommand([save], msg.id, live, live)?.run();
  assert.equal(writes, 1);
});

test('every Go to command resolves to the same canonical route including hidden modules', () => {
  const entries = goToEntries(availableModules(() => true, []));
  assert.ok(entries.length >= 20);
  const routes: string[] = [];
  const commands = navigationCommands(entries, ['git'], route => routes.push(route), moduleHome);
  commands.forEach(c => c.run());
  assert.deepEqual(routes, entries.map(e => e.viaModule ? moduleHome(e.route) : e.route));
  assert.equal(commands[entries.findIndex(e => e.route === 'git')].detail, 'Hidden in sidebar');
});

test('announce an approval once per account despite refreshes', () => {
  const report = approvalUpdates();
  const list = [{id:'one', title:'Review this'}];
  assert.equal(report('me', list), 'Approval requested. Review this. Press Command Shift A to review the evidence.');
  assert.equal(report('me', []), '');
  assert.equal(report('me', list), '');
  assert.match(report('you', list), /Review this/);
});

test('approval speech separates a title from its shortcut without duplicating sentence punctuation', () => {
  const report = approvalUpdates();
  for (const title of ['Inspect it?', 'Inspect it!', 'Inspect it.', 'לבדוק?', '确认。', 'هل تريد ذلك؟', '“Proceed?”']) {
    assert.equal(report('me', [{ id: title, title: title + ' ' }]), 'Approval requested. ' + title + ' Press Command Shift A to review the evidence.');
  }
  assert.equal(report('me', [{ id: 'empty', title: ' ' }]), 'Approval requested. Press Command Shift A to review the evidence.');
  assert.equal(report('me', [{ id: '1', title: 'One' }, { id: '2', title: 'Two' }]), '2 new approval requests. Press Command Shift A to review the evidence.');
});

test('native and page conflicts are distinct and modifier order is irrelevant', () => {
  assert.match(shortcutConflict('Cmd+Q'), /Desktop menu · Quit/);
  assert.match(shortcutConflict('Cmd+K'), /Floating bar/);
  assert.match(shortcutConflict('Cmd+Alt+B'), /details pane/);
  assert.equal(shortcutConflict('Cmd+Ctrl+Shift+F9'), '');
});

test('quota failure preserves a draft for the same account, workspace and space', () => {
  const key = draftKey('me', 'w', 1);
  Object.defineProperty(globalThis, 'sessionStorage', {configurable:true, get(){ throw new Error('quota'); }});
  try {
    assert.equal(saveBarDraft(key, 'draft'), false);
    assert.equal(readBarDraft(key), 'draft');
    assert.equal(readBarDraft(draftKey('you','w',1)), '');
    assert.equal(readBarDraft(draftKey('me','q',1)), '');
    assert.equal(readBarDraft(draftKey('me','w',2)), '');
    saveBarDraft(key, '');
    assert.equal(readBarDraft(key), '');
  } finally { Reflect.deleteProperty(globalThis, 'sessionStorage'); }
});

test('editable snip uses the precise exported image and resumes badge and layer numbering', async () => {
  assert.notEqual(await pngFingerprint(new Blob(['a'])), await pngFingerprint(new Blob(['b'])));
  assert.deepEqual(layerCounters([{id:9, tool:'badge', n:3, x1:0, y1:0, x2:1, y2:1, color:'red', stroke:2, font:16}]), {nextBadge:4,nextId:10});
});

test('live window search advertises only the same account and workspace, then focuses that window', async () => {
  let resolveFocus!: () => void;
  const focused = new Promise<void>(r => { resolveFocus = r; });
  let resolveSide!: () => void;
  const sideFocused = new Promise<void>(r => { resolveSide = r; });
  let resolveOffer!: () => void;
  const offered = new Promise<void>(r => { resolveOffer = r; });
  let commands: Command[] = [];
  const host = {
    user:'a', workspace:'w', label:'Main window', title:'Documents',
    focus: async () => {}, unavailable: () => assert.fail('unexpected unavailable'),
    offer: (items: Command[]) => { commands = items; if (items.length === 2) resolveOffer(); return () => {}; },
  };
  const other = { ...host, offer: () => () => {} };
  const windows = [
    windowLocations(host),
    windowLocations({ ...other, label:'Window 2', title:'Proposal', focus: async () => resolveFocus(),
      side: { label:'Detached window', title:'summary.md', focus: async () => resolveSide() } }),
    windowLocations({ ...other, user:'b', title:'Other user' }),
    windowLocations({ ...other, workspace:'elsewhere', title:'Other workspace' }),
  ];
  try {
    windows[0].refresh();
    await offered;
    assert.deepEqual(commands.map(c => [c.title, c.detail]), [['Show Proposal','Window 2'],['Show summary.md','Detached window']]);
    commands[0].run();
    await focused;
    commands[1].run();
    await sideFocused;
  } finally { windows.forEach(w => w.stop()); }
});
