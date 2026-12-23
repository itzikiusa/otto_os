// An open evaluation report follows ratings, retries and lost events, also
// after the run has finished.
import assert from 'node:assert/strict';
import test from 'node:test';
import { flush, initComponent, reactive, settle } from './componentInit.ts';

async function open(status = 'done') {
  const server = { id: 'e1', status, score: 1 };
  let reads = 0;
  const resync = new Set<() => void>();
  const bus = reactive({ tick: 0, runId: '', status: '' });
  const { c, destroy } = initComponent('modules/skills-eval/RunDetail.svelte', {
    props: { evalId: 'e1' },
    imports: {
      'lib/events.svelte': { events: { state: 'connected' }, skillEvalBus: bus },
      'lib/live': { appLive: { onResync: (fn: () => void) => { resync.add(fn); return () => resync.delete(fn); } } },
      'lib/api/skillsEval': { skillsEvalApi: { get: async () => { reads++; return { ...server }; } } },
      'lib/poll': { pollWhileVisible: () => ({ stop() {} }) },
      'modules/skills-eval/runDetailHelpers': { runSignature: JSON.stringify },
    },
    real: ['lib/latest'],
    expose: ['run', 'pollKey'],
  });
  await settle();
  return {
    c, destroy, server, resync, reads: () => reads,
    event: async (runId: string, s: string) => { bus.runId = runId; bus.status = s; bus.tick++; flush(); await settle(); },
  };
}

test('a rating made elsewhere shows on an open finished report', async () => {
  const r = await open();
  r.server.score = 5;
  await r.event('e1', 'done');
  assert.equal(r.c.run.score, 5);
  r.destroy();
});

test('a validation retried elsewhere turns the open report back to running and starts its poll', async () => {
  const r = await open();
  assert.equal(r.c.pollKey, null);
  r.server.status = 'running';
  await r.event('e1', 'running');
  assert.equal(r.c.run.status, 'running');
  assert.equal(r.c.pollKey, 'e1');
  r.destroy();
});

test('another run and a deletion read nothing', async () => {
  const r = await open();
  await r.event('e2', 'done');
  await r.event('e1', 'deleted');
  assert.equal(r.reads(), 1);
  r.destroy();
});

test('a finished report is read once after a reconnect, and not after it closed', async () => {
  const r = await open();
  r.server.score = 4;
  for (const fn of r.resync) fn();
  await settle();
  assert.equal(r.c.run.score, 4);
  assert.equal(r.reads(), 2);
  r.destroy();
  assert.equal(r.resync.size, 0);
});
