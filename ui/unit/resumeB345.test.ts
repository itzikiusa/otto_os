import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cleanTaskLink, readTasks, taskRoute, writeTasks, type TaskLink } from '../src/lib/workspaceTasks.ts';
import { rankCommands, type FrecencyMap, type Rankable } from '../src/lib/commandSearch.ts';

function withStorage(run: (data: Map<string, string>) => void) {
  const data = new Map<string, string>();
  const prev = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
    },
  });
  try { run(data); } finally {
    if (prev) Object.defineProperty(globalThis, 'localStorage', prev);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('B3: supporting tool references omit secrets, raw bodies, SQL text, and tokens and map to read-only routes', () => withStorage((data) => {
  const scope = { user: 'u1', workspace: 'ws-1' };
  const rawLinks = [
    { kind: 'database', id: 'q-orders', connection: 'conn-1', environment: 'prod', label: 'Orders · Primary · prod', statement: 'SELECT * FROM secret_orders', password: 'pw', rows: [{ a: 1 }] },
    { kind: 'api', id: 'req-pay', label: 'Charge invoice', url: 'https://internal.invalid/charge', body: '{"card":"4111"}', headers: { Authorization: 'Bearer tok-secret' } },
    { kind: 'ci', controller: 'ci-dev', job: 'billing/main', number: 12, label: 'billing/main #12', token: 'jenkins-tok', parameters: { DEPLOY: 'true' }, log: 'raw build log' },
    { kind: 'product', id: 'story-99', label: 'BILL-999 · Charge retry', description_md: 'private description' },
    { kind: 'git', repo: 'repo-1', path: '/repos/billing', tab: 'pr', ref: '42', label: 'billing · PR #42', diff: 'raw diff body' },
  ];
  const links = rawLinks.map(cleanTaskLink).filter((l): l is TaskLink => l !== null);
  assert.equal(links.length, 5);
  assert.deepEqual(links.map(taskRoute), ['database', 'api/req-pay', 'ci', 'product/story-99', 'git/repo-1/pr/42']);

  const saved = writeTasks(scope, readTasks(scope)!, [{ id: 'task-b3', name: 'Incident recovery', links }])!;
  assert.ok(saved);
  const json = data.get(saved.key) ?? '';
  for (const forbidden of ['SELECT', 'secret_orders', '4111', 'Bearer', 'tok-secret', 'jenkins-tok', 'raw build log', 'private description', 'raw diff body']) {
    assert.equal(json.includes(forbidden), false, `persisted task must omit ${forbidden}`);
  }
}));

test('B5: rankCommands returns identical top accessible hit and honors frecency consistently across queries', () => {
  const cmds: Rankable[] = [
    { id: 'repo.open.billing', title: 'Open repository billing-repo', group: 'Git', keywords: 'billing repo' },
    { id: 'go.git', title: 'Go to Git', group: 'Navigate', keywords: 'git repositories' },
    { id: 'go.home', title: 'Go to Home', group: 'Navigate', keywords: 'home dashboard' },
    { id: 'go.insights', title: 'Go to Insights', group: 'Navigate', keywords: 'reports' },
  ];
  const emptyFrecency: FrecencyMap = {};
  const firstRun = rankCommands(cmds, 'billing-repo', emptyFrecency);
  const secondRun = rankCommands([...cmds].reverse(), 'billing-repo', emptyFrecency);
  assert.equal(firstRun[0]?.cmd.id, 'repo.open.billing');
  assert.equal(secondRun[0]?.cmd.id, firstRun[0]?.cmd.id);

  // Frecency boosts a frequently used command when tie-breaking similar nav queries
  const boosted: FrecencyMap = { 'go.insights': { count: 5, lastUsed: Date.now() } };
  const navHits = rankCommands(cmds, 'go', boosted);
  assert.equal(navHits[0]?.cmd.id, 'go.insights');

  // Empty query with no matching term returns [] cleanly
  assert.deepEqual(rankCommands(cmds, 'zzqqxx-no-match', emptyFrecency), []);
});
