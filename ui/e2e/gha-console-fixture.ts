import type { Page, Route } from '@playwright/test';

const NOW = Date.now();
const iso = (ago: number) => new Date(NOW - ago).toISOString();
const CONN = { id: 'g1', name: 'acme', account_id: 'a1', account_label: 'acme', account_login: 'dev-otto', repos: ['acme/shop', 'acme/gateway'], prod_pattern: 'prod', created_at: iso(9e6), updated_at: iso(9e6) };
const summary = (id: number, workflow_id: number, name: string, status: string, conclusion?: string) => ({
  id, repo: 'acme/shop', workflow_id, name, display_title: 'Ship the cart fix', run_number: id - 800, run_attempt: 1, event: 'push', status, conclusion,
  head_branch: 'main', head_sha: 'abc1234def5678', actor: { login: 'dev-a' }, created_at: iso((1000 - id) * 1000), run_started_at: iso((1000 - id) * 1000), updated_at: iso(1000), html_url: 'https://github.com/acme/shop/actions/runs/' + id,
});
const WAITING = summary(901, 12, 'Deploy', 'waiting');
const CI = summary(900, 11, 'CI', 'completed', 'success');
const step = (number: number, name: string, conclusion = 'success') => ({ number, name, status: 'completed', conclusion, duration_ms: 1000 * number });
const ghJob = (id: number, name: string, node: string, conclusion: string | null, steps: unknown[]) => ({
  id, name, node, status: conclusion ? 'completed' : 'waiting', conclusion: conclusion ?? undefined, duration_ms: conclusion ? 30_000 : undefined, labels: ['ubuntu-latest'],
  html_url: 'https://github.com/acme/shop/actions/runs/901/job/' + id, run_attempt: 1, steps, log: conclusion ? 'available' : 'pending',
});
const JOBS = [
  ghJob(5001, 'build', 'build', 'success', [step(1, 'Set up job'), step(2, 'Run make build')]),
  ghJob(5002, 'test (linux)', 'test', 'failure', [step(1, 'Set up job'), step(2, 'Run make test', 'failure')]),
  ghJob(5003, 'test (mac)', 'test', 'success', [step(1, 'Set up job'), step(2, 'Run make test')]),
  ghJob(5004, 'deploy', 'deploy', null, []),
];
const RUN_VIEW = {
  run: { ...WAITING, path: '.github/workflows/deploy.yml', attempts: 1, head_commit: { id: 'abc1234def5678', message: 'Ship the cart fix\n\nlonger body', author: 'dev-a' }, pull_requests: [] },
  jobs: JOBS,
  pending: [{ environment: { id: 77, name: 'production' }, wait_timer: 0, current_user_can_approve: true, reviewers: [{ type: 'Team', name: 'release' }], production: true }],
  graph: { source: 'workflow_file', nodes: [
    { key: 'deploy', name: 'deploy', needs: ['test'], jobs: [5004], status: 'waiting', matrix: false },
    { key: 'build', name: 'build', needs: [], jobs: [5001], status: 'completed', conclusion: 'success', matrix: false },
    { key: 'test', name: 'test', needs: ['build'], jobs: [5002, 5003], status: 'completed', conclusion: 'failure', matrix: true },
  ] },
};

/** A job's log as the daemon's log engine serves it: stage 0 the job, one stage per step, one shell block each. */
function jobLog(jobId: number) {
  const steps = jobId === 5002 ? ['Set up job', 'Run make test'] : ['Set up job', 'Run make build'];
  const lines: string[] = [];
  const stages: Record<string, unknown>[] = [];
  const blocks: { id: number; stage: number; lines: [number, number]; [k: string]: unknown }[] = [];
  let firstError: { line: number; stage: number; block: number } | undefined;
  steps.forEach((name, i) => {
    const s0 = lines.length;
    lines.push('Run ' + name.toLowerCase());
    const fail = jobId === 5002 && i === 1;
    lines.push(...Array.from({ length: 30 }, (_, k) => name + ' detail ' + k));
    if (fail) lines.push('cart_test.go:12: expected 2, got 3', '##[error]Process completed with exit code 1.');
    const b1 = lines.length;
    if (fail) firstError = { line: b1 - 1, stage: i + 1, block: i };
    blocks.push({ id: i, stage: i + 1, kind: 'shell', title: name, summary: fail ? 'exit 1' : 'exit 0', status: fail ? 'failed' : 'ok', lines: [s0, b1], bytes: [0, 0], errors: fail ? 1 : 0, warnings: 0, fields: {} });
    stages.push({ id: i + 1, parent: 0, depth: 1, name, kind: 'stage', status: fail ? 'failed' : 'success', lines: [s0, b1], bytes: [0, 0], blocks: 1, errors: fail ? 1 : 0, warnings: 0, ...(fail ? { first_error: b1 - 1 } : {}) });
  });
  const failed = jobId === 5002;
  const root = { id: 0, depth: 0, name: 'job', kind: 'root', status: failed ? 'failed' : 'success', lines: [0, lines.length], bytes: [0, 0], blocks: 0, errors: failed ? 1 : 0, warnings: 0 };
  const outline = { fetched: 100, total: 100, lines: lines.length, more: false, complete: true, result: failed ? 'FAILURE' : 'SUCCESS', errors: failed ? 1 : 0, warnings: 0, first_error: firstError, stages: [root, ...stages] };
  return { lines, blocks, outline };
}

interface World {
  posts: { path: string; body: unknown }[];
  logReads: string[];
  /** Jobs whose log GitHub has not released yet (its storage answers 404 BlobNotFound for a moment after the job ends): the outline says log_pending until the stand-in releases it. */
  unreleased: Set<number>;
}

export async function standIn(page: Page): Promise<World> {
  const w: World = { posts: [], logReads: [], unreleased: new Set() };
  await page.route('**/api/v1/jenkins/controllers', (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/argocd/connections', (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/gha/**', async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    if (req.method() !== 'GET') w.posts.push({ path: p, body: req.postDataJSON() });
    if (p === '/gha/connections') return route.fulfill({ json: [CONN] });
    const m = /^\/gha\/connections\/g1\/(.*)$/.exec(p);
    if (!m) return route.fulfill({ status: 404, json: { message: 'not here' } });
    const rest = m[1];
    if (rest === 'status') return route.fulfill({ json: { repos: [{ repo: 'acme/shop', waiting: [WAITING], running: [], recent: [CI] }, { repo: 'acme/gateway', waiting: [], running: [], recent: [] }] } });
    if (rest === 'pins') return route.fulfill({ json: [] });
    if (rest === 'history') return route.fulfill({ json: { runs: [WAITING], total: 1, scanned: 1, branches: ['main'], actors: ['dev-a'], events: ['push'] } });
    if (rest === 'workflows') return route.fulfill({ json: qp('repo') === 'acme/shop' ? [{ id: 11, name: 'CI', path: '.github/workflows/ci.yml', state: 'active', html_url: '' }, { id: 12, name: 'Deploy', path: '.github/workflows/deploy.yml', state: 'active', html_url: '' }] : [] });
    if (rest === 'runs') return route.fulfill({ json: { runs: qp('workflow_id') === '12' ? [WAITING] : [CI], total: 1, page: 1 } });
    if (rest === 'run') return route.fulfill({ json: RUN_VIEW });
    if (rest === 'action') {
      const b = req.postDataJSON() as { action: string; environment_ids?: number[] };
      return route.fulfill({ json: { action: b.action, repo: 'acme/shop', sent: true, production: true, message: 'Approved production', run_id: 901, environments: ['production'], plan: { method: 'POST', path: '/repos/acme/shop/actions/runs/901/pending_deployments' } } });
    }
    if (rest.startsWith('log/')) {
      w.logReads.push(rest + ' ' + qp('number'));
      const log = jobLog(Number(qp('number')));
      const n = (k: string) => Number(qp(k) ?? 0);
      if (rest === 'log/outline') {
        if (w.unreleased.has(n('number'))) {
          const root = { id: 0, depth: 0, name: 'job', kind: 'root', status: 'running', lines: [0, 0], bytes: [0, 0], blocks: 0, errors: 0, warnings: 0 };
          return route.fulfill({ json: { job: qp('job'), number: n('number'), fetched: 0, total: null, lines: 0, more: true, complete: false, errors: 0, warnings: 0, stages: [root], log_pending: true } });
        }
        return route.fulfill({ json: { job: qp('job'), number: n('number'), ...log.outline } });
      }
      if (rest === 'log/blocks') {
        const list = log.blocks.filter((b) => b.stage === n('stage'));
        return route.fulfill({ json: { stage: n('stage'), blocks: list, total: list.length, offset: 0 } });
      }
      if (rest === 'log/block') {
        const b = log.blocks[n('block')];
        return route.fulfill({ json: { block: b, formatted: true, parts: [{ kind: 'command', lines: [b.lines[0], b.lines[0] + 1], data: { command: b.title } }, { kind: 'plain', lines: [b.lines[0] + 1, b.lines[1]] }] } });
      }
      if (rest === 'log/lines') {
        const from = n('from');
        return route.fulfill({ json: { from, lines: log.lines.slice(from, from + (n('count') || 500)).map((text) => ({ text })), total: log.lines.length } });
      }
      if (rest === 'log/filter') return route.fulfill({ json: { total: 0, hits: [], blocks: [], offset: 0, complete: true } });
      if (rest === 'log/search') {
        const q = (qp('q') ?? '').toLowerCase();
        const hits = log.lines.flatMap((text, line) => {
          if (!text.toLowerCase().includes(q)) return [];
          const b = log.blocks.find((x) => x.lines[0] <= line && line < x.lines[1]);
          return [{ line, stage: b?.stage ?? 0, block: b?.id ?? 0, col: text.toLowerCase().indexOf(q), excerpt: text }];
        });
        return route.fulfill({ json: { q, count: hits.length, hits, offset: 0, complete: true } });
      }
    }
    return route.fulfill({ status: 404, json: { message: 'not in the stand-in: ' + rest } });
  });
  return w;
}
