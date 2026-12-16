// The Connections hub's SSH / custom-CLI tabs: a dead tab is revived, not
// re-focused; closing a live one asks first (ssh-tab-rules.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const rules = loadSource(new URL('../src/lib/database/sshTabRules.ts', import.meta.url), {});

const tabs = [
  { connId: 'a', sessionId: 's-a' },
  { connId: 'b', sessionId: 's-b' },
];
const states: Record<string, 'live' | 'exited'> = { 's-a': 'live', 's-b': 'exited' };

test('opening a connection: new tab, focus a live one, reconnect an ended one', () => {
  const of = (s: string) => states[s];
  assert.equal(rules.sshOpenAction(tabs, of, 'z'), 'open');
  assert.equal(rules.sshOpenAction(tabs, of, 'a'), 'focus');
  assert.equal(rules.sshOpenAction(tabs, of, 'b'), 'reconnect');
  // Not reported yet (the pane has not attached): treat it as live.
  assert.equal(rules.sshOpenAction(tabs, () => undefined, 'b'), 'focus');
});

test('only an exited status ends a tab; a dormant (reconnectable) shell resumes in place', () => {
  assert.equal(rules.livenessOf('exited'), 'exited');
  assert.equal(rules.livenessOf('reconnectable'), 'live');
  assert.equal(rules.livenessOf('running'), 'live');
  assert.equal(rules.livenessOf('idle'), 'live');
});

test('closing asks while the session runs, names the connection, and not once it ended', () => {
  assert.equal(
    rules.sshCloseQuestion({ name: 'prod-bastion', kind: 'ssh' }, 'live'),
    'Close the SSH session to prod-bastion? Anything running in it stops.',
  );
  assert.equal(
    rules.sshCloseQuestion({ name: 'psql', kind: 'custom' }, undefined),
    'Close the terminal session to psql? Anything running in it stops.',
  );
  assert.equal(rules.sshCloseQuestion({ name: 'prod-bastion', kind: 'ssh' }, 'exited'), null);
});

test('Reconnect swaps the session id in place, keeping the tab order', () => {
  const next = rules.withSession(tabs, 'a', 's-a2');
  assert.deepEqual(next.map((t: { connId: string; sessionId: string }) => `${t.connId}:${t.sessionId}`), ['a:s-a2', 'b:s-b']);
  assert.equal(tabs[0].sessionId, 's-a', 'the input list is not mutated');
});

function sessions() {
  let current = true;
  let complete!: (session: { id: string }) => void;
  let confirm!: (ok: boolean) => void;
  const deleted: string[] = [];
  const database = {
    sshTabs: [{ connId: 'a', sessionId: 's1', name: 'A', kind: 'ssh' }],
    addSshTab(tab: { connId: string; sessionId: string; name: string; kind: string }) { this.sshTabs.push(tab); },
    closeSshTab(id: string) { this.sshTabs = this.sshTabs.filter(t => t.connId !== id); },
    focusSsh() {},
  };
  const { sshTabs } = loadSource(new URL('../src/lib/stores/sshTabs.svelte.ts', import.meta.url), {
    '../api/client': { api: {
      long: { post: () => new Promise<{ id: string }>(resolve => { complete = resolve; }) },
      del: async (path: string) => { deleted.push(path); },
    } },
    '../confirm.svelte': { confirmer: { ask: () => new Promise<boolean>(resolve => { confirm = resolve; }) } },
    './database.svelte': { database },
    './connectionList.svelte': { connectionList: { captureRevision: () => () => current } },
    './workbenchOpenState.svelte': { workbenchOpenState: { sshLiveness: new Map(), sshStatus: () => 'live' } },
    '../database/sshTabRules': rules,
  });
  return { database, sshTabs, deleted, changeHost: () => { current = false; }, complete: () => complete({ id: 's2' }), approve: () => confirm(true) };
}

test('closing the original SSH tab during reconnect retires the late session', async () => {
  const h = sessions();
  const pending = h.sshTabs.open({ id: 'a', name: 'A', kind: 'ssh' }, 'w');
  const close = h.sshTabs.close('a');
  h.approve();
  await close;
  h.complete();
  await pending;
  assert.deepEqual(h.database.sshTabs, []);
  assert.deepEqual(h.deleted, ['/sessions/s1', '/sessions/s2']);
});

test('closing a live SSH session cannot close a replacement after confirmation', async () => {
  const h = sessions();
  const close = h.sshTabs.close('a');
  const pending = h.sshTabs.open({ id: 'a', name: 'A', kind: 'ssh' }, 'w');
  h.complete();
  await pending;
  h.approve();
  await close;
  assert.equal(h.database.sshTabs[0]?.sessionId, 's2');
  assert.deepEqual(h.deleted, ['/sessions/s1']);
});

test('the SSH pane cannot reconnect a different live tab after approval', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  let reconnects = 0;
  const state = componentFunctions(new URL('../src/modules/database/SshPane.svelte', import.meta.url), ['reconnect'], {
    tab: { name: 'A', kind: 'ssh' }, sessionId: 's1', liveness: 'live', sshCloseQuestion: rules.sshCloseQuestion,
    confirmer: { ask: async () => true }, onreconnect: () => { reconnects++; },
  });
  const pending = state.reconnect();
  state.sessionId = 's2';
  await pending;
  assert.equal(reconnects, 0);
});

test('a reconnect to a superseded profile never replaces a live SSH session', async () => {
  const h = sessions();
  const pending = h.sshTabs.open({ id: 'a', name: 'A', kind: 'ssh' }, 'w');
  h.changeHost();
  h.complete();
  await pending;
  assert.equal(h.database.sshTabs[0]?.sessionId, 's1');
  assert.deepEqual(h.deleted, ['/sessions/s2']);
});
