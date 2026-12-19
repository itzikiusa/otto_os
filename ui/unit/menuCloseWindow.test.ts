// S13-306: ⌘W (File ▸ Close Tab) off the Agents page used to be a silent
// no-op, so a Git / Vault pop-out could not be closed from the keyboard.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';
import { modalKeyVerdict } from '../src/lib/keys.ts';

function menu(closedTab: boolean, attached = false, embedded = false) {
  const calls: string[] = [];
  const ui = { overlayOpen: false, newSessionOpen: false };
  const { handleMenu } = loadSource(new URL('../src/lib/menu.ts', import.meta.url), {
    './stores/ui.svelte': { ui },
    './stores/workspace.svelte': { ws: { activeSessionId: 'local', requestRestart: () => calls.push('restart'), requestCloseTab: () => calls.push('kill'), closeActiveTab: () => { calls.push('tab'); return closedTab; } } },
    './router.svelte': { router: { go: (route: string) => calls.push(route) } },
    './snip': { startSnip() {} },
    './keepAwake.svelte': { keepAwake: { promptCustom() {} } },
    './selectall': { selectAllInFocus() {} },
    './undoredo': { undoRedoInFocus() {}, installUndoKeyGuard: () => () => {} },
    './stores/computerPane.svelte': { computerPane: { active: attached ? {} : null } },
    './stores/sidePane.svelte': { sidePane: { handleMenu: () => false, nativeState: null, focused: false } },
    './nativePane': { nativePane: { focus: async () => {} } },
    './desktop': { isEmbedded: embedded, closePopoutWindow: async () => { calls.push('window'); return true; } },
    './embedGuest': { postToHost: (message: { type: string }) => calls.push(message.type) },
    './keys': { dismissTopDialog: () => calls.push('dismiss'), modalKeyVerdict, keyContext: { terminalFocused: false }, pageClaimsAlias: () => false },
    './stores/sessionScope': { sessionVerbsApply: () => true },
    './stores/updates.svelte': { updates: { openDialog: (check?: boolean) => calls.push(`updates:${!!check}`), restartNow: async () => { calls.push('restartNow'); } } },
  });
  return { handleMenu, calls, ui };
}

test('Close Tab with no tab to close closes the pop-out window', () => {
  const m = menu(false);
  m.handleMenu('close-tab');
  assert.deepEqual(m.calls, ['tab', 'window']);
});

test('Close Tab that closed a session tab leaves the window alone', () => {
  const m = menu(true);
  m.handleMenu('close-tab');
  assert.deepEqual(m.calls, ['tab']);
});

test('a focused guest consumes Close Tab in its dialog, then asks the host to close an unclaimed pane', () => {
  const m = menu(false, false, true);
  m.ui.overlayOpen = true;
  for (const id of ['new-session', 'settings', 'walkthroughs', 'session-kill', 'close-tab']) m.handleMenu(id);
  assert.equal(m.ui.newSessionOpen, false);
  assert.deepEqual(m.calls, ['dismiss']);
  m.ui.overlayOpen = false;
  m.handleMenu('close-tab');
  assert.deepEqual(m.calls, ['dismiss', 'tab', 'close']);
});

test('Otto ▸ Check for Updates… opens the Update dialog (the shell runs the check)', () => {
  const m = menu(true);
  m.handleMenu('check-updates');
  assert.deepEqual(m.calls, ['updates:false']);
});

test('Otto ▸ Restart to Update to … runs the footer’s restart (count, confirm once, install)', () => {
  const m = menu(true);
  m.handleMenu('restart-update');
  assert.deepEqual(m.calls, ['restartNow']);
});

test('closePopoutWindow never closes the main window or a pane', () => {
  const src = readFileSync(new URL('../src/lib/desktop.ts', import.meta.url), 'utf8');
  assert.match(src, /if \(!isPopout \|\| isEmbedded\) return false;/);
  const rs = readFileSync(new URL('../../apps/desktop/src-tauri/src/lib.rs', import.meta.url), 'utf8');
  assert.match(rs, /"close-window",\s*"Close Window",\s*true,\s*Some\("Cmd\+Shift\+W"\)/, 'File ▸ Close Window (⌘⇧W)');
});

test('a remote computer keeps native session actions away from the hidden local tab', () => {
  const m = menu(true, true);
  for (const action of ['new-session', 'close-tab', 'session-restart', 'session-kill']) m.handleMenu(action);
  assert.equal(m.ui.newSessionOpen, false);
  assert.deepEqual(m.calls, []);
});
