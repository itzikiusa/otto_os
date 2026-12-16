import test from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const row = (id: string, at = '2026-12-01T10:00:00Z', read = false) => ({ id, created_at: at, read, kind: 'system' });
const newer = '2026-12-01T10:01:00Z';

function bell() {
  const calls: string[][] = [];
  const notices = [row('alert'), row('waiting'), row('snoozed')];
  const notifications = {
    notices,
    get displayed() { return notices.filter(n => n.id !== 'snoozed'); },
    dismiss: (id: string) => calls.push([id]),
    dismissMany: (ids: string[]) => calls.push([...ids]),
    markAllRead: () => calls.push(notices.map(n => n.id)),
    markManyRead: (ids: string[]) => calls.push([...ids]),
  };
  const state = componentFunctions(new URL('../src/shell/NotificationBell.svelte', import.meta.url),
    ['runDismiss', 'runMarkRead', 'clearAll', 'noticeSelection'], {
      notifications, close() {}, open: true, panelEl: null, tick: async () => {},
      actionError: null, plural: String, viewedIds: new Map(),
      confirmer: { ask: async () => true }, toasts: { error() {} },
    });
  return { calls, notices, state };
}

test('bell clear and mark all preserve a snoozed workflow omitted from the list', async () => {
  const { calls, state } = bell();
  await state.clearAll();
  await state.runMarkRead();
  assert.deepEqual(calls, [['alert', 'waiting'], ['alert', 'waiting']]);
});

for (const operation of ['runDismiss', 'runMarkRead']) {
  test(operation + ' retry cannot apply to a new wait with the same ID', async () => {
    const { calls, notices, state } = bell();
    await state[operation](['alert', 'waiting']);
    const retry = state.actionError.retry;
    notices[1] = row('waiting', newer);
    retry();
    assert.deepEqual(calls, [['alert', 'waiting'], ['alert']]);
  });

  test(operation + ' does not claim a reissued notification was restored', async () => {
    const { state, notices } = bell();
    const action = state[operation](['waiting']);
    notices[1] = row('waiting', newer);
    await action;
    assert.equal(state.actionError, null);
  });
}

test('retrying Mark all read leaves arrivals unread', async () => {
  const { calls, notices, state } = bell();
  notices.pop();
  await state.runMarkRead();
  notices.push(row('new', newer));
  state.actionError.retry();
  assert.deepEqual(calls, [['alert', 'waiting'], ['alert', 'waiting']]);
});

function pendingWrite() {
  const request = deferred<{ changed: number }>();
  const api = {
    post: () => request.promise, del: () => request.promise,
    get: async (p: string) => p === '/notifications' ? [row('global')] : {},
  };
  const { notifications: n, NOTICE_CAP } = loadSource(new URL('../src/lib/stores/notifications.svelte.ts', import.meta.url), {
    '../api/client': { api }, '../toast.svelte': { toasts: {} }, '../toastError': {},
    '../external': {}, '../desktop': {}, '../router.svelte': {}, '../noticeRoute': {}, '../confirm.svelte': {},
    './workspace.svelte': { ws: { sessions: [], getSession: () => null } },
  });
  n.notices = [row('mine'), row('global')];
  return { n, request, cap: NOTICE_CAP };
}

test('failed notification rollbacks cannot restore a previous identity', async () => {
  for (const action of ['dismiss', 'dismissMany', 'clear', 'markRead', 'markAllRead']) {
    const { n, request } = pendingWrite();
    const work = n[action](action === 'dismissMany' ? ['mine'] : 'mine');
    n.resetForIdentity();
    n.notices = [row('global', newer, true)];
    request.reject(new Error('offline'));
    await work;
    assert.equal(n.notices.length, 1, action);
    assert.equal(n.notices[0].read, true, action);
  }
});

test('a delayed read failure cannot make a newer acknowledged revision unread', async () => {
  for (const action of ['markRead', 'markAllRead']) {
    const { n, request } = pendingWrite();
    const work = n[action]('mine');
    n.ingest(row('mine', newer, true));
    request.reject(new Error('offline'));
    await work;
    assert.equal(n.notices[0].read, true, action);
  }
});

test('partial dismissal reloads the surviving global notice', async () => {
  const { n, request } = pendingWrite();
  const work = n.dismissMany(['mine', 'global']);
  request.resolve({ changed: 1 });
  await work;
  assert.equal(n.notices.length, 1);
  assert.equal(n.notices[0].id, 'global');
});

test('bulk dismissal rollback retains the notice limit after live arrivals', async () => {
  const { n, request, cap } = pendingWrite();
  n.notices = Array.from({ length: cap }, (_, i) => row(String(i)));
  const work = n.dismissMany(n.notices.map((item: { id: string }) => item.id));
  n.ingest(row('recent', newer));
  request.reject(new Error('offline'));
  await work;
  assert.equal(n.notices.length, cap);
  assert.equal(n.notices[0].id, 'recent');
});

test('failed group read cannot undo a later server snapshot confirming the same revision', async () => {
  const { n, request } = pendingWrite();
  const work = n.markManyRead(['mine', 'global']);
  n.notices = [row('mine', undefined, true), n.notices[1]];
  request.reject(new Error('offline'));
  await work;
  assert.equal(n.notices[0].read, true);
  assert.equal(n.notices[1].read, false);
});
