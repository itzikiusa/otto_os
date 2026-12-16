// GitHub Actions on the CI/CD page (modules/ci/github/ghaModel.ts): status
// words, the jobs graph's columns (property-checked on random DAGs), the
// pane's groups and filter, the landing rules and the production words.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ghaGlyph, ghaStatus, graphColumns, isProdName, landing, landingJob, paneRows, partMs, refText, runMs, type PaneRow, type WorkflowsState } from '../src/modules/ci/github/ghaModel.ts';
import type { GhaGraphNode, GhaJob, GhaRunSummary, GhaStatusResp } from '../src/lib/api/types.ts';

const run = (id: number, o: Partial<GhaRunSummary> = {}): GhaRunSummary => ({
  id,
  repo: 'acme/shop',
  workflow_id: 11,
  name: 'CI',
  display_title: `Change ${id}`,
  run_number: id,
  run_attempt: 1,
  event: 'push',
  status: 'completed',
  conclusion: 'success',
  head_branch: 'main',
  head_sha: 'abcdef0123456789',
  created_at: `2026-12-10T10:00:${String(id % 60).padStart(2, '0')}Z`,
  updated_at: '2026-12-10T10:05:00Z',
  html_url: `https://github.com/acme/shop/actions/runs/${id}`,
  ...o,
});
const node = (key: string, needs: string[] = []): GhaGraphNode => ({ key, name: key, needs, jobs: [], status: 'completed', conclusion: 'success', matrix: false });
const job = (id: number, o: Partial<GhaJob> = {}): GhaJob => ({ id, name: `job ${id}`, status: 'completed', conclusion: 'success', labels: [], html_url: '', run_attempt: 1, steps: [], log: 'available', ...o });

test('statuses read as words with a tone; waiting is an approval, running is live', () => {
  assert.deepEqual([ghaStatus({ status: 'waiting' }).label, ghaGlyph({ status: 'waiting' })], ['Waiting for approval', 'approval']);
  assert.equal(ghaStatus({ status: 'in_progress' }).live, true);
  for (const s of ['queued', 'requested', 'pending'] as const) assert.equal(ghaStatus({ status: s }).key, 'queued');
  const done = (c: GhaRunSummary['conclusion']) => ghaStatus({ status: 'completed', conclusion: c });
  assert.equal(done('success').tone, 'success');
  assert.equal(done('failure').tone, 'danger');
  assert.equal(done('timed_out').label, 'Timed out');
  assert.equal(done('startup_failure').key, 'failed');
  assert.equal(done('cancelled').label, 'Canceled');
  assert.equal(done('skipped').label, 'Skipped');
  assert.equal(ghaGlyph({ status: 'completed', conclusion: 'failure' }), 'failed');
  assert.equal(ghaGlyph({ status: 'completed', conclusion: 'cancelled' }), 'idle');
});

test('graph columns: a node sits one column after the last of its needs', () => {
  const cols = graphColumns([node('deploy', ['test', 'lint']), node('build'), node('test', ['build']), node('lint'), node('notify', ['deploy', 'ghost'])]);
  assert.deepEqual(cols.map((c) => c.map((n) => n.key)), [['build', 'lint'], ['test'], ['deploy'], ['notify']]);
  // A cycle (a broken file) does not hang and keeps every node.
  const cyc = graphColumns([node('a', ['b']), node('b', ['a'])]);
  assert.equal(cyc.flat().length, 2);
  assert.deepEqual(graphColumns([]), []);
});

test('graph columns hold on random DAGs: every node once, after all of its needs', () => {
  let seed = 7;
  const rnd = () => ((seed = (seed * 1103515245 + 12345) % 2 ** 31) / 2 ** 31);
  for (let round = 0; round < 200; round++) {
    const n = 1 + Math.floor(rnd() * 12);
    const nodes = Array.from({ length: n }, (_, i) => node(`j${i}`, Array.from({ length: i }, (_, k) => `j${k}`).filter(() => rnd() < 0.3)));
    // Shuffled: the file's order is not the graph's.
    nodes.sort(() => rnd() - 0.5);
    const cols = graphColumns(nodes);
    const at = new Map(cols.flatMap((c, i) => c.map((x) => [x.key, i] as const)));
    assert.equal(at.size, n);
    assert.equal(cols.flat().length, n);
    for (const x of nodes) for (const need of x.needs) assert.ok(at.get(need)! < at.get(x.key)!, `${need} before ${x.key}`);
    assert.ok(cols.every((c) => c.length > 0));
  }
});

test('the log opens on the first failed job, else the running one, else the first', () => {
  assert.equal(landingJob([job(1), job(2, { conclusion: 'failure' }), job(3, { conclusion: 'failure' })])?.id, 2);
  assert.equal(landingJob([job(1), job(2, { status: 'in_progress', conclusion: undefined })])?.id, 2);
  assert.equal(landingJob([job(4), job(5)])?.id, 4);
  assert.equal(landingJob([]), undefined);
});

const status = (repos: Partial<GhaStatusResp['repos'][number]>[]): GhaStatusResp => ({ repos: repos.map((r) => ({ repo: 'acme/shop', waiting: [], running: [], recent: [], ...r })) });

test('landing: the kept place; else a run waiting for approval, then a pin, then the newest run', () => {
  const kept = { repo: 'acme/gateway', workflow: 3, run: 7, attempt: null, job: null };
  const s = status([{ waiting: [run(9, { status: 'waiting', conclusion: undefined, workflow_id: 12 })], recent: [run(4)] }]);
  assert.deepEqual(landing(kept, s, [{ repo: 'acme/shop', workflow_id: 11 }]), kept);
  assert.deepEqual(landing(null, s, [{ repo: 'acme/shop', workflow_id: 11 }]), { repo: 'acme/shop', workflow: 12, run: 9, attempt: null, job: null });
  const calm = status([{ recent: [run(4), run(8)], running: [run(6, { status: 'in_progress' })] }]);
  assert.deepEqual(landing(null, calm, [{ repo: 'acme/gateway', workflow_id: 3 }]), { repo: 'acme/gateway', workflow: 3, run: null, attempt: null, job: null });
  assert.equal(landing(null, calm, [])?.run, 8);
  assert.equal(landing(null, status([]), []), null);
  assert.equal(landing(null, null, []), null);
});

const rowsOf = (rows: PaneRow[]) => rows.map((r) => (r.kind === 'group' ? `[${r.id} ${r.count}${r.open ? '' : ' folded'}]` : r.kind === 'wf' ? `wf:${r.name}${r.pinned ? '*' : ''}` : r.kind === 'run' ? `run:${r.run.id}` : r.kind === 'repo' ? `repo:${r.repo}${r.open ? '' : '+'}` : `note:${r.text}`));

test('pane: Waiting, Pinned, Recent, then All (repositories → workflows); folds and filter', () => {
  const s = status([
    { repo: 'acme/shop', waiting: [run(9, { status: 'waiting', workflow_id: 12, name: 'Deploy' })], recent: [run(4, { name: 'CI' })] },
    { repo: 'acme/gateway', recent: [run(5, { repo: 'acme/gateway', workflow_id: 3, name: 'Release' })], error: 'GitHub said 404' },
  ]);
  const workflows = new Map<string, WorkflowsState>([
    ['acme/shop', [{ id: 11, name: 'CI', path: '.github/workflows/ci.yml', state: 'active', html_url: '' }, { id: 12, name: 'Deploy', path: '.github/workflows/deploy.yml', state: 'active', html_url: '' }]],
    ['acme/gateway', 'loading' as const],
  ]);
  const base = { repos: ['acme/shop', 'acme/gateway'], status: s, workflows, pins: [{ repo: 'acme/shop', workflow_id: 12 }], recent: [{ repo: 'acme/shop', workflow: 12 }, { repo: 'acme/gateway', workflow: 3 }], q: '', folded: new Set<string>(), openRepos: new Set(['acme/shop', 'acme/gateway']) };
  assert.deepEqual(rowsOf(paneRows(base)), ['[waiting 1]', 'run:9', '[pinned 1]', 'wf:Deploy*', '[recent 1]', 'wf:Release', '[all 2]', 'repo:acme/shop', 'wf:CI', 'wf:Deploy*', 'repo:acme/gateway', 'note:Loading workflows…']);
  const all = paneRows(base);
  const gw = all.find((r) => r.kind === 'repo' && r.repo === 'acme/gateway');
  assert.equal(gw?.kind === 'repo' && gw.error, 'GitHub said 404');
  const ci = all.find((r) => r.kind === 'wf' && r.name === 'CI');
  assert.equal(ci?.kind === 'wf' && ci.last?.id, 4, 'a workflow row shows its newest run');
  // Folded groups and closed repositories.
  assert.deepEqual(rowsOf(paneRows({ ...base, folded: new Set(['waiting', 'all']), openRepos: new Set() })), ['[waiting 1 folded]', '[pinned 1]', 'wf:Deploy*', '[recent 1]', 'wf:Release', '[all 2 folded]']);
  assert.deepEqual(rowsOf(paneRows({ ...base, openRepos: new Set() })).slice(-2), ['repo:acme/shop+', 'repo:acme/gateway+']);
  // The filter matches names, opens repositories and drops what does not match.
  assert.deepEqual(rowsOf(paneRows({ ...base, q: 'deploy', openRepos: new Set() })), ['[waiting 1]', 'run:9', '[pinned 1]', 'wf:Deploy*', '[all 2]', 'repo:acme/shop', 'wf:Deploy*']);
  // Match a workflow's file and latest run even when its name is unrelated.
  for (const q of ['CI.YML', 'Change 4', 'topic/docs']) {
    const recent = [run(4, { head_branch: 'topic/docs' }), run(3)];
    const matches = paneRows({ ...base, q, status: status([{ recent }]) });
    assert.deepEqual(rowsOf(matches.filter((r) => r.kind === 'wf')), ['wf:CI'], q);
  }
  assert.deepEqual(rowsOf(paneRows({ ...base, q: 'deploy.yml' }).filter((r) => r.kind === 'wf')), ['wf:Deploy*', 'wf:Deploy*']);
  assert.deepEqual(rowsOf(paneRows({ ...base, q: 'zzz' })), []);
  // A workflow error shows in place.
  const err = paneRows({ ...base, workflows: new Map([['acme/shop', { error: 'no access' }]]), pins: [], recent: [], status: null });
  assert.deepEqual(rowsOf(err), ['[all 2]', 'repo:acme/shop', 'note:no access', 'repo:acme/gateway', 'note:Loading workflows…']);
});

test('production words: comma-separated, any case, contained', () => {
  assert.equal(isProdName('Production-EU', 'prod'), true);
  assert.equal(isProdName('live', 'prod, live'), true);
  assert.equal(isProdName('staging', 'prod,live'), false);
  assert.equal(isProdName('', 'prod'), false);
  assert.equal(isProdName('anything', ' , '), false);
});

test('facts: branch @ short sha; durations count from the start while running', () => {
  assert.equal(refText(run(1)), 'main @ abcdef01');
  assert.equal(refText({ head_sha: 'abcdef0123', head_branch: undefined }), 'abcdef01');
  const now = Date.parse('2026-12-10T10:01:00Z');
  assert.equal(runMs({ duration_ms: 5, created_at: '' }, now), 5);
  assert.equal(runMs({ run_started_at: '2026-12-10T10:00:00Z', created_at: '2026-12-10T09:00:00Z' }, now), 60_000);
  assert.equal(partMs({ status: 'in_progress', started_at: '2026-12-10T10:00:30Z' }, now), 30_000);
  assert.equal(partMs({ status: 'queued' }, now), null);
  assert.equal(partMs({ status: 'completed', duration_ms: 1200 }, now), 1200);
});
