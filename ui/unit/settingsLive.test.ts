// Settings pages follow changes made in another window: a background read
// shows no loading state, keeps what is on screen when it fails, and never
// takes away unsaved edits, a selection or a loaded page.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const page = (name: string) => new URL(`../src/modules/settings/${name}.svelte`, import.meta.url);
const loadErrorText = (e: Error) => e.message;
/** A value from the component's own realm, as plain data. */
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

// ---- Sessions -------------------------------------------------------------

function sessions(loaded: number) {
  const urls: string[] = [];
  const row = (i: number) => ({ id: `s${i}`, title: `T${i}`, status: 'idle', live: true });
  const c = componentFunctions(page('AdminSessions'), ['load', 'follow', 'act', 'terminate', 'remove', 'onSessionEvent', 'overviewUrl'], {
    sessions: Array.from({ length: loaded }, (_, i) => row(i)), selected: new Set(['s1']),
    generation: 0, moreSeq: 0, loadingMore: false, loading: false, loadError: '', nextCursor: 'c', includeArchived: false,
    refreshing: false, missed: false, destroyed: false, busy: new Set(), bulkBusy: false, URLSearchParams, loadErrorText,
    confirmer: { ask: async () => true }, toasts: { success() {} }, toastError() {},
    PAGE: 200, MAX_PAGE: 1000,
    api: { get: async (url: string) => (urls.push(url), { sessions: [row(99), ...Array.from({ length: loaded }, (_, i) => row(i))], next_cursor: 'c2' }) },
  });
  return { c, urls };
}

test('Sessions: a background read keeps every loaded page and the selection', async () => {
  const { c, urls } = sessions(350);
  const pending = c.load(true);
  assert.equal(c.loading, false, 'no loading state');
  await pending;
  assert.match(urls[0], /limit=350/, 'reads as many rows as are on screen');
  assert.equal(c.sessions.length, 351);
  assert.deepEqual([...c.selected], ['s1']);
  assert.equal(c.nextCursor, 'c2');
});

test('Sessions: more rows than one read returns keep their tail and their cursor', async () => {
  const { c } = sessions(1200);
  c.api.get = async () => ({ sessions: c.sessions.slice(0, 1000).map((s: object) => ({ ...s, title: 'new' })), next_cursor: 'mid' });
  await c.load(true);
  assert.equal(c.sessions.length, 1200);
  assert.equal(c.sessions[0].title, 'new');
  assert.equal(c.nextCursor, 'c', 'Load more goes on after the last row shown');
});

test('Sessions: a failed background read keeps the rows and says nothing', async () => {
  const { c } = sessions(3);
  c.api.get = async () => { throw new Error('offline'); };
  assert.equal(await c.load(true), false, 'the poll backs off');
  assert.equal(c.sessions.length, 3);
  assert.equal(c.loadError, '');
});

test('Sessions: a background read that overtakes the first load finishes it', async () => {
  const { c } = sessions(0);
  c.loading = true;
  await c.load(true);
  assert.equal(c.loading, false);
  assert.equal(c.sessions.length, 1);
});

test('Sessions: a change that arrives under an action is read once the action ends, also when it fails', async () => {
  const { c, urls } = sessions(3);
  const slow = deferred<object>();
  c.api.post = () => slow.promise;
  const pending = c.terminate('s1', 'T1');
  await new Promise((r) => setImmediate(r)); // past the question
  assert.equal(c.busy.size, 1);
  assert.equal(await c.follow(), true);
  assert.equal(urls.length, 0, 'not under the action');
  slow.reject(new Error('refused'));
  await pending;
  await new Promise((r) => setImmediate(r));
  assert.equal(urls.length, 1);
  assert.equal(c.sessions.length, 4);
  c.api.post = async () => { throw new Error('refused'); };
  await c.terminate('s1', 'T1');
  assert.equal(urls.length, 1, 'nothing was missed');
});

test('Sessions: a status change is applied in place; an end is read again', () => {
  const { c } = sessions(3);
  const status = (session_id: string, s: string) => c.onSessionEvent({ type: 'session_status', session_id, status: s });
  assert.equal(status('s1', 'working'), false, 'no read for a status flip');
  assert.equal(c.sessions[1].status, 'working');
  assert.equal(status('elsewhere', 'working'), false, 'a session that is not shown');
  assert.equal(status('s1', 'exited'), true);
  assert.equal(c.onSessionEvent({ type: 'session_created' }), true);
  c.refreshing = true;
  assert.equal(status('s1', 'working'), true, 'a read under way may carry the older status');
});

// ---- Active share links ---------------------------------------------------

test('Sharing: a background read shows no loading state and keeps the list when it fails', async () => {
  const c = componentFunctions(page('ActiveShareLinks'), ['load'], {
    loadSeq: 0, destroyed: false, loading: false, error: '', shares: [{ id: 'a' }], loadErrorText,
    api: { get: async () => [{ id: 'b' }, { id: 'a' }] },
  });
  const pending = c.load(true);
  assert.equal(c.loading, false);
  await pending;
  assert.deepEqual(plain(c.shares), [{ id: 'b' }, { id: 'a' }]);
  c.api.get = async () => { throw new Error('offline'); };
  await c.load(true);
  assert.equal(c.shares.length, 2);
  assert.equal(c.error, '');
});

// ---- Groups & access ------------------------------------------------------

function access(over: Record<string, unknown> = {}) {
  const g = { id: 'g1', name: 'Readers', description: '' };
  const r = { id: 'r1', name: 'Analyst', description: '', kind: 'connection', operations: ['read'], grantable_operations: [] };
  const c = componentFunctions(page('AccessGroups'), ['refresh', 'refreshGroups', 'refreshRoles', 'editRole', 'newGroup', 'selectGroup'], {
    auth: { isRoot: true }, busy: false, destroyed: false, pending: { groups: false, presets: false }, failures: { groups: '', presets: '' },
    loadGeneration: { groups: 0, presets: 0 }, membershipGeneration: 0, error: '', newer: { groups: '', presets: '' }, missed: false,
    groups: [g], users: [], roles: [r], members: ['u1'], memberId: '', selected: g, name: 'Readers', description: '',
    roleId: 'r1', roleName: 'Analyst', roleDescription: '', roleKind: 'connection', operations: ['read'], grantable: [], savedRole: r,
    groupDirty: false, roleDirty: false, loadErrorText,
    api: { get: async () => [] },
    accessApi: {
      groups: async () => [{ ...g, name: 'Editors' }, { id: 'g2', name: 'New', description: '' }],
      roles: async () => [{ ...r, name: 'Senior analyst' }], members: async () => ['u1', 'u2'],
    },
    ...over,
  });
  return c;
}

test('Groups & access: an untouched form follows the saved group, its members and preset', async () => {
  const c = access();
  const pending = c.refresh();
  assert.deepEqual(plain(c.pending), { groups: false, presets: false }, 'no loading state');
  await pending;
  assert.equal(c.groups.length, 2);
  assert.equal(c.name, 'Editors');
  assert.deepEqual(plain(c.members), ['u1', 'u2']);
  assert.equal(c.roleName, 'Senior analyst');
  assert.deepEqual(plain(c.newer), { groups: '', presets: '' });
});

test('Groups & access: typed edits stay and the page says the saved one changed', async () => {
  const c = access({ name: 'My readers', groupDirty: true, roleName: 'Mine', roleDirty: true });
  await c.refresh();
  assert.equal(c.name, 'My readers');
  assert.equal(c.roleName, 'Mine');
  assert.deepEqual(plain(c.newer), { groups: 'changed', presets: 'changed' });
});

test('Groups & access: a group deleted elsewhere closes, or keeps typed text as a new group', async () => {
  const gone = { groups: async () => [{ id: 'g2', name: 'New', description: '' }], roles: async () => [], members: async () => [] };
  const clean = access({ accessApi: gone });
  await clean.refresh();
  assert.equal(clean.selected.id, 'g2');
  const typed = access({ accessApi: gone, name: 'My readers', groupDirty: true });
  await typed.refresh();
  assert.equal(typed.selected, null);
  assert.equal(typed.name, 'My readers');
  assert.equal(typed.newer.groups, 'deleted');
});

test('Groups & access: a failed background read, or one under a save, changes nothing', async () => {
  const c = access();
  c.accessApi.groups = async () => { throw new Error('offline'); };
  assert.equal(await c.refresh(), false);
  assert.equal(c.name, 'Readers');
  assert.equal(c.failures.groups, '');
  const saving = access({ busy: true });
  await saving.refresh();
  assert.equal(saving.name, 'Readers');
  assert.equal(saving.missed, true, 'read once the save is done');
});

// ---- Workspace context ----------------------------------------------------

function context(over: Record<string, unknown> = {}) {
  const value = { skills: null, soul: null, extra_context_md: 'saved', context_version: 2 };
  const accepted: unknown[] = [];
  const c = componentFunctions(page('ContextSoul'), ['refresh'], {
    wsId: 'w1', generation: 3, loading: false, saving: false, dirty: false, editing: true,
    cfg: { extra_context_md: 'saved' }, savedJson: JSON.stringify(value), newer: null, skills: [], souls: [], skillsError: '', soulsError: '',
    accept: (v: unknown) => { accepted.push(v); }, load: async () => { throw new Error('a full load resets the form'); },
    contextApi: {
      getWorkspaceContext: async () => ({ ...value, extra_context_md: 'theirs', context_version: 3 }),
      listSkills: async () => [{ name: 'grill' }], listSouls: async () => [{ name: 'calm' }],
    },
    ...over,
  });
  return { c, accepted, value };
}

test('Workspace context: an untouched form takes the saved version, with no loading state', async () => {
  const { c, accepted } = context();
  const pending = c.refresh();
  assert.equal(c.loading, false);
  await pending;
  assert.equal(accepted.length, 1);
  assert.equal(c.skills[0].name, 'grill');
  assert.equal(c.newer, null);
});

test('Workspace context: unsaved edits stay and the newer version is offered', async () => {
  const { c, accepted } = context({ dirty: true });
  await c.refresh();
  assert.equal(accepted.length, 0);
  assert.equal(c.newer.extra_context_md, 'theirs');
});

test('Workspace context: the same saved version changes nothing', async () => {
  const { c, accepted, value } = context();
  c.contextApi.getWorkspaceContext = async () => value;
  await c.refresh();
  assert.equal(accepted.length, 0);
  assert.equal(c.newer, null);
});

test('Workspace context: an answer for the workspace left behind, or under a save, is dropped', async () => {
  const { c, accepted } = context();
  const slow = deferred<object>();
  c.contextApi.getWorkspaceContext = () => slow.promise;
  const pending = c.refresh();
  c.saving = true;
  slow.resolve({ context_version: 9 });
  await pending;
  assert.equal(accepted.length, 0);
});

// ---- Remembered material --------------------------------------------------

function memory(over: Record<string, unknown> = {}) {
  const asked: string[] = [];
  const c = componentFunctions(page('memoryReview/MemoryReview'), ['load'], {
    loadReqId: 0, acts: 0, q: 'half typed', searched: '', loadErr: '', editing: '', workspaceId: 'w1',
    rows: [{ id: 'm1', title: 'Old' }], loadErrorText,
    mapi: { list: async () => (asked.push('list'), [{ id: 'm2', title: 'New' }]), search: async (_: string, q: string) => (asked.push(q), []) },
    ...over,
  });
  return { c, asked };
}

test('Remembered material: a background read keeps the search shown, not the one being typed', async () => {
  const { c, asked } = memory();
  await c.load(true);
  assert.deepEqual(asked, ['list']);
  assert.equal(c.rows[0].id, 'm2');
  assert.equal(c.q, 'half typed');
});

test('Remembered material: the entry being edited stays, and a change made here wins over an older read', async () => {
  const { c } = memory({ editing: 'm1' });
  await c.load(true);
  assert.deepEqual(plain(c.rows).map((r: { id: string }) => r.id), ['m1', 'm2']);
  const other = memory();
  const pending = other.c.load(true);
  other.c.acts++;
  await pending;
  assert.equal(other.c.rows[0].id, 'm1');
});

// ---- Plugins --------------------------------------------------------------

test('Plugins: a background read shows no loading state and keeps the list when it fails', async () => {
  const c = componentFunctions(page('PluginsSettings'), ['load'], {
    alive: true, loadSeq: 0, loading: false, loadError: '', retryTimer: null, list: [{ slug: 'a', running: true }], loadErrorText,
    api: { get: async () => [{ slug: 'a', running: false }] },
  });
  const pending = c.load({ quiet: true });
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.list[0].running, false);
  c.api.get = async () => { throw new Error('offline'); };
  await c.load({ quiet: true });
  assert.equal(c.loadError, '');
  assert.equal(c.list.length, 1);
});

// ---- Users ----------------------------------------------------------------

function users(over: Record<string, unknown> = {}) {
  const c = componentFunctions(page('Users'), ['refreshAccess', 'loadGrants', 'loadMatrix', 'loadAllMembers', 'loadUsers'], {
    auth: { isRoot: true }, grantUserId: 'u1', grantRead: 0, grantLoading: false, grantError: '', grantSaving: false, grantMap: { git: 'view' },
    membershipAxis: 'workspace', matrixWs: 'w1', membershipRead: 0, matrixLoading: false, matrixError: '', members: [], allMembers: {},
    allMembersLoading: false, allMembersError: '', savingRoles: false, ws: { workspaces: [{ id: 'w1' }] }, loadErrorText,
    users: [], usersSeq: 0, loading: false, loadError: '', accessMissed: false,
    readMembers: async () => [{ user_id: 'u1', role: 'editor' }],
    api: { get: async () => ({ grants: [{ feature: 'git', capability: 'edit' }] }) },
    ...over,
  });
  return c;
}

test('Users: access changed elsewhere updates the grants and roles in place', async () => {
  const c = users();
  const pending = c.refreshAccess();
  assert.equal(c.grantLoading, false);
  assert.equal(c.matrixLoading, false);
  assert.equal(c.grantMap.git, 'view', 'the old grants stay until the new ones are here');
  await pending;
  assert.equal(c.grantMap.git, 'edit');
  assert.equal(c.members[0].role, 'editor');
});

test('Users: a background read never replaces a list that a save here just changed', async () => {
  const slow = deferred<object>();
  const c = users({ api: { get: () => slow.promise } });
  const pending = c.refreshAccess();
  c.grantMap = { git: 'admin' };
  slow.resolve({ grants: [] });
  await pending;
  assert.equal(c.grantMap.git, 'admin');
  assert.equal(c.accessMissed, true, 'the dropped answer is owed');
});

test('Users: access changed elsewhere during a save here is read once the save is done', async () => {
  for (const over of [{ grantSaving: true }, { savingRoles: true }]) {
    const c = users(over);
    await c.refreshAccess();
    assert.equal(c.accessMissed, true);
  }
  const idle = users();
  await idle.refreshAccess();
  assert.equal(idle.accessMissed, false);
});

test('Users: a failed background read keeps the grants and shows no error', async () => {
  const c = users({ api: { get: async () => { throw new Error('offline'); } }, readMembers: async () => { throw new Error('offline'); }, members: [{ user_id: 'u9' }] });
  assert.equal(await c.refreshAccess(), false, 'and the next read waits longer');
  assert.equal(c.grantMap.git, 'view');
  assert.equal(c.grantError, '');
  assert.equal(c.members.length, 1);
  assert.equal(c.matrixError, '');
});
