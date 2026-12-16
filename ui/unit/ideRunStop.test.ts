// Stop and Restart with a quick kill: Stop asks (SIGTERM, a grace period), Stop again
// kills (`?force=true`); Restart waits for the old program to end before it starts, and a
// second Restart kills it now without starting twice.
import assert from 'node:assert/strict';
import { test } from 'node:test';

/** The module runs in its own realm: compare plain copies. */
const eq = (actual: unknown, expected: unknown, msg?: string): void => {
  const plain: unknown = JSON.parse(JSON.stringify(actual));
  if (msg === undefined) assert.deepEqual(plain, expected);
  else assert.deepEqual(plain, expected, msg);
};
import { deferred, loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number) { super(`HTTP ${status}`); this.status = status; }
}

function load(opts: { get?: (path: string) => Promise<unknown>; post?: (path: string) => Promise<unknown>; stream?: (path: string, onData: (raw: string) => void) => Promise<void> } = {}) {
  const posts: string[] = [];
  const toasts: string[] = [];
  const mod = loadSource(new URL('../src/modules/ide/store/ideRunStop.ts', import.meta.url), {
    '../../../lib/api/client': {
      ApiError,
      api: { get: opts.get, post: (path: string) => { posts.push(path); return opts.post ? opts.post(path) : Promise.resolve({ run: { id: 'r1', status: 'running', stopping: true, output: [], tests: [] } }); } },
    },
    '../../../lib/toastError': { toastError: (t: string) => void toasts.push(t) },
    './ideTypes': {
      ideTargetKey: (t: { kind: string; root: string }) => `${t.kind}::${t.root}`,
      streamIdeSse: (path: string, _h: unknown, signal: AbortSignal, onData: (raw: string) => void) =>
        opts.stream ? opts.stream(path, (raw) => { if (!signal.aborted) onData(raw); }) : Promise.resolve(),
    },
  });
  return { mod, posts, toasts };
}

const live = (id: string, stopping = false) => ({ id, title: id, runner: 'go_run', status: 'running', stopping, output: ['a'], tests: [] });

test('the toolbar Stop picks from the live runs and debug sessions when more than one is live', () => {
  const { mod } = load();
  const ended = { ...live('old'), status: 'stopped' };
  assert.equal(mod.stopChoices([live('api'), ended], [{ id: 'd0', name: 'web', state: 'exited' }]), null, 'one live: Stop acts on it');
  eq(mod.stopChoices([live('api'), live('worker', true)], [{ id: 'd1', name: 'gateway', state: 'paused' }]), [
    { kind: 'run', id: 'api', label: 'Stop api', force: false },
    { kind: 'run', id: 'worker', label: 'Kill worker', force: true },
    { kind: 'debug', id: 'd1', label: 'Stop debugging gateway', force: false },
  ]);
});

test('Stop asks; Stop again (force) kills now; a run the daemon no longer has is null', async () => {
  const { mod, posts } = load({ post: (p) => (p.includes('gone') ? Promise.reject(new ApiError(404)) : Promise.resolve({ run: live('r1', true) })) });
  assert.equal((await mod.requestRunStop('r1', false)).stopping, true);
  await mod.requestRunStop('r1', true);
  assert.equal(await mod.requestRunStop('gone', true), null);
  eq(posts, ['/ide/runs/r1/stop', '/ide/runs/r1/stop?force=true', '/ide/runs/gone/stop?force=true']);
});

test('a failed Stop says so and throws', async () => {
  const { mod, toasts } = load({ post: () => Promise.reject(new ApiError(500)) });
  await assert.rejects(mod.requestRunStop('r1', true));
  eq(toasts, ['Couldn’t kill run']);
});

test('the Run panel run: a live Stop answer keeps following it, an ended one archives it', async () => {
  let answer: unknown = live('r1', true);
  const { mod } = load({ post: () => Promise.resolve({ run: answer }) });
  const host = { target: { kind: 'local', root: '/w' }, activeRun: live('r1'), runsHistory: [] as unknown[] };
  let dropped = 0;
  await mod.stopIdeRun(host, 'r1', false, () => void dropped++);
  assert.equal(host.activeRun.stopping, true);
  assert.equal(dropped, 0, 'still running: its own stream reports the end');
  answer = { ...live('r1'), status: 'stopped', stopping: false };
  await mod.stopIdeRun(host, 'r1', true, () => void dropped++);
  assert.equal(host.activeRun.status, 'stopped');
  assert.equal(dropped, 1);
  assert.equal(host.runsHistory.length, 1);
  // Another run (a Services row) never replaces the Run panel's.
  answer = live('r2', true);
  const other = await mod.stopIdeRun(host, 'r2', false, () => void dropped++);
  assert.equal(other.id, 'r2');
  assert.equal(host.activeRun.id, 'r1');
});

test('a kill answer that lands after the run’s end frame does not bring it back', async () => {
  const { mod } = load({ post: () => Promise.resolve({ run: live('r1', true) }) });
  const ended = { ...live('r1'), status: 'stopped', stopping: false };
  const host = { target: { kind: 'local', root: '/w' }, activeRun: ended, runsHistory: [] as unknown[] };
  let dropped = 0;
  await mod.stopIdeRun(host, 'r1', true, () => void dropped++);
  assert.equal(host.activeRun.status, 'stopped');
  assert.equal(host.activeRun.stopping, false);
  assert.equal(dropped, 0);
});

test('Restart stops, waits for the end, then starts once; a second Restart kills now', async () => {
  const end = deferred<void>();
  const streamed: string[] = [];
  const { mod } = load({
    stream: async (path, onData) => {
      streamed.push(path);
      onData(JSON.stringify(live('r1', true)));
      await end.promise;
      onData(JSON.stringify({ ...live('r1'), status: 'stopped' }));
    },
  });
  const stops: boolean[] = [];
  let starts = 0;
  const stop = async (force: boolean) => { stops.push(force); return live('r1', true); };
  const start = async () => void starts++;
  const first = mod.restartRun('r1', stop, start);
  await new Promise((r) => setTimeout(r, 10));
  eq(stops, [false]);
  assert.equal(starts, 0, 'the old program is still stopping: nothing starts yet');
  await mod.restartRun('r1', stop, start);
  eq(stops, [false, true], 'the second press kills');
  assert.equal(starts, 0, 'the second press never starts a second copy');
  end.resolve();
  await first;
  assert.equal(starts, 1);
  eq(streamed, ['/ide/runs/r1/events']);
  // Done: the next Restart is a first press again.
  await mod.restartRun('r1', async (force: boolean) => { stops.push(force); return { ...live('r1'), status: 'stopped' }; }, start);
  eq(stops, [false, true, false]);
  assert.equal(starts, 2);
});

test('Restart of a run that already ended starts at once; a failed stop starts nothing', async () => {
  const { mod } = load({ stream: () => assert.fail('nothing to wait for') });
  let starts = 0;
  await mod.restartRun('r1', async () => null, async () => void starts++);
  assert.equal(starts, 1);
  await mod.restartRun('r1', async () => { throw new Error('500'); }, async () => void starts++);
  assert.equal(starts, 1);
  await mod.restartRun('r1', async () => null, async () => void starts++);
  assert.equal(starts, 2, 'a failed Restart leaves no stale "restarting" mark');
});

test('Restart through the store stop adapter cannot treat a failed Stop as an absent run', async () => {
  const { mod } = load({ post: () => Promise.reject(new ApiError(500)) });
  const host = { activeRun: live('r'), runsHistory: [] };
  let starts = 0;
  await mod.restartRun('r', (force: boolean) => mod.stopIdeRun(host, 'r', force, () => {}, true), async () => void starts++);
  assert.equal(starts, 0);
});

test('Restart waits for a real terminal frame or a confirmed stop when the stream breaks', async () => {
  let status = 'running';
  const { mod, toasts } = load({
    get: async () => ({ run: { ...live('r'), status } }),
    stream: async (_path, receive) => { receive('{}'); throw new Error('offline'); },
  });
  let starts = 0;
  await mod.restartRun('r', async () => live('r', true), async () => void starts++);
  assert.equal(starts, 0);
  assert.equal(toasts.length, 1);
  status = 'stopped';
  await mod.restartRun('r', async () => live('r', true), async () => void starts++);
  assert.equal(starts, 1);
});
