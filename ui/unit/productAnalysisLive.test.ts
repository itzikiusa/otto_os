// An analysis started in another window, seen from an open Analysis tab.
import assert from 'node:assert/strict';
import test from 'node:test';
import { initComponent, reactive, settle } from './componentInit.ts';

const run = (id: string, status = 'done') => ({ id, status, created_at: `2026-12-22T10:00:0${id.slice(1)}Z`, summary: id });

async function open(first = [run('r1')]) {
  let server = first;
  let sync!: () => Promise<void>;
  const product = Object.assign(reactive({ selectedId: 's1', detail: { story: { id: 's1' } }, analyses: [] as ReturnType<typeof run>[] }), {
    captureSelection: () => () => true,
    loadLenses: async () => [],
    loadAnalyses: async () => { product.analyses = server; },
    getAnalysis: async (id: string) => ({ analysis: server.find((a) => a.id === id), agents: [] }),
    analyze: async () => { server = [run('r3', 'running'), ...server]; return server[0]; },
    onSync: (fn: () => Promise<void>) => { sync = fn; return () => {}; },
    onSectionChange: () => () => {},
    keepText: () => () => {},
  });
  const { c, destroy } = initComponent('modules/product/AnalysisTab.svelte', {
    imports: {
      'lib/stores/product.svelte': { product },
      'lib/pagePoll.svelte': { pageLiveQuery: () => ({ stop() {}, now() {} }) },
      'lib/providers': { agentProviders: () => ['claude'], defaultAgentProvider: () => 'claude' },
    },
    real: ['modules/product/analysisFindings', 'modules/product/analysisRuns'],
    expose: ['activeId', 'activeDetail', 'newerId', 'pickRun', 'showNewer', 'runAnalysis'],
  });
  await settle();
  return { c, destroy, elsewhere: async (runs: ReturnType<typeof run>[]) => { server = runs; await sync(); await settle(); } };
}

test('the tab moves to a run started elsewhere when nobody chose the one shown', async () => {
  const { c, elsewhere, destroy } = await open();
  assert.equal(c.activeId, 'r1');
  await elsewhere([run('r2', 'running'), run('r1')]);
  assert.equal(c.activeId, 'r2');
  assert.equal(c.activeDetail.analysis.status, 'running');
  await elsewhere([run('r2'), run('r1')]);
  assert.equal(c.activeDetail.analysis.status, 'done');
  assert.equal(c.newerId, null);
  destroy();
});

test('a run the person chose stays, and a newer one is offered', async () => {
  const { c, elsewhere, destroy } = await open([run('r2'), run('r1')]);
  await c.pickRun('r1');
  await settle();
  assert.equal(c.newerId, null, 'an older pick alone says nothing');
  await elsewhere([run('r2'), run('r1')]);
  assert.equal(c.newerId, null);
  await elsewhere([run('r3', 'running'), run('r2'), run('r1')]);
  assert.equal(c.activeId, 'r1');
  assert.equal(c.newerId, 'r3');
  c.showNewer();
  await settle();
  assert.equal(c.activeId, 'r3');
  assert.equal(c.newerId, null);
  await elsewhere([run('r4', 'running'), run('r3'), run('r2'), run('r1')]);
  assert.equal(c.activeId, 'r4', 'back on the newest, the tab follows again');
  destroy();
});

test('choosing the newer run from the list clears the offer', async () => {
  const { c, elsewhere, destroy } = await open([run('r2'), run('r1')]);
  await c.pickRun('r1');
  await elsewhere([run('r3'), run('r2'), run('r1')]);
  assert.equal(c.newerId, 'r3');
  await c.pickRun('r3');
  await settle();
  assert.equal(c.newerId, null);
  destroy();
});

test('a run started here is not replaced by one started elsewhere', async () => {
  const { c, elsewhere, destroy } = await open();
  await c.runAnalysis();
  await settle();
  assert.equal(c.activeId, 'r3');
  await elsewhere([run('r4', 'running'), run('r3', 'running'), run('r1')]);
  assert.equal(c.activeId, 'r3');
  assert.equal(c.newerId, 'r4');
  destroy();
});
