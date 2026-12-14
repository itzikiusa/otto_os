import type { Page, Route } from '@playwright/test';
import { fakeLog } from './jenkins-log-fixture';

const NOW = Date.now();
const ctl = (id: string, name: string, environment: string) => ({
  id, name, url: 'https://' + id + '.example.com/', username: 'otto', has_token: true, environment,
  allow_private: false, created_at: '2026-11-28T00:00:00Z', updated_at: '2026-11-28T00:00:00Z',
});
export const CONTROLLERS = [ctl('c1', 'ci-dev', 'dev'), ctl('c2', 'ci-prod', 'prod')];
const sum = (number: number, result: string | null, building = false, ago = 0) => ({ number, result, building, timestamp: NOW - ago, duration_ms: 4000 });
const job = (full: string, kind: string, extra: Record<string, unknown> = {}) => ({ name: full.split('/').pop(), full_name: full, kind, class: kind, ...extra });
const stage = (id: string, name: string, status: string, children: unknown[] = []) => ({ id, name, status, start_ms: 0, duration_ms: 1200, children });

/** What the stand-in controller holds; tests flip its switches. */
interface World {
  failBuild: boolean;
  runFinished: boolean;
  calls: string[];
  posts: { path: string; body: unknown }[];
  logReads: string[];
}

function tree(folder: string | null): unknown[] {
  if (folder === 'team/svc') return [job('team/svc/main', 'pipeline', { last_build: sum(4, 'SUCCESS', false, 90_000) }), job('team/svc/feature%2Fx', 'pipeline', { last_build: sum(2, 'SUCCESS', false, 80_000) })];
  if (folder === 'org/team') return [job('org/team/repo', 'multibranch', { children: [job('org/team/repo/main', 'pipeline', { last_build: sum(1, 'SUCCESS', false, 70_000) })] })];
  if (folder === 'org/team/repo') return [job('org/team/repo/main', 'pipeline', { last_build: sum(1, 'SUCCESS', false, 70_000) })];
  // The default read: two levels (org/team's own jobs are not read).
  const root = [
    job('team', 'folder', { children: [
      job('team/app', 'pipeline', { last_build: sum(7, 'FAILURE', false, 1000) }),
      job('team/legacy', 'pipeline', { last_build: sum(2, 'SUCCESS', false, 50_000) }),
      job('team/run', 'pipeline', { last_build: sum(3, 'SUCCESS', false, 60_000) }),
      job('team/svc', 'multibranch'),
    ] }),
    job('org', 'folder', { children: [job('org/team', 'folder')] }),
  ];
  // Like the daemon, a folder's read lists only that folder's jobs (their full
  // names start with it) — never the root's, whatever folder is asked.
  if (!folder) return root;
  return (root.find((j) => j.full_name === folder) as { children?: unknown[] } | undefined)?.children ?? [];
}

function buildView(w: World, full: string, n: number): unknown {
  const detail = (s: ReturnType<typeof sum>, extra: Record<string, unknown> = {}) => ({
    ...s, display_name: '#' + n, estimated_duration_ms: 60_000, causes: ['Started by user otto'], parameters: [{ name: 'GREETING', value: '[redacted]', secret: false }],
    revision: 'abc1234def', branch: 'refs/remotes/origin/main', changes: [], artifacts: [], ...extra,
  });
  if (full === 'team/app' && n === 7) {
    return {
      detail: detail(sum(7, 'FAILURE'), { changes: [
        { commit: 'abc1234def'.repeat(4), message: 'Fix the divide', author: 'Dana', checkout: 1, repository_group: 1 },
        { commit: 'abc1234def'.repeat(4), message: 'Fix the divide', author: 'Dana', checkout: 2, repository_group: 1 },
        { commit: 'abc1234def'.repeat(4), message: 'Fix the divide', author: 'Dana', checkout: 3, repository_group: 2 },
      ] }),
      stages: { source: 'graph_view', stages: [
        stage('1', 'Checkout', 'success'),
        stage('2', 'Matrix', 'failed', [
          stage('3', 'OS=linux', 'failed', [stage('4', 'Build', 'failed')]),
          stage('5', 'OS=mac', 'success', [stage('6', 'Build', 'success')]),
        ]),
      ] },
      tests: { passed: 10, failed: 2, skipped: 0, failures: [
        { class_name: 'app.Math', name: 'divides', status: 'FAILED', enclosing_blocks: ['4','3','2'], error: 'expected 2 but was 3 (linux)' },
        { class_name: 'app.Math', name: 'divides', status: 'FAILED', enclosing_blocks: ['6','5','2'], error: 'expected 2 but was 3 (mac)' },
      ] },
    };
  }
  if (full === 'team/legacy') return { detail: detail(sum(n, 'SUCCESS')), stages: { source: 'stage_view', stages: [stage('a', 'Build', 'success'), stage('b', 'Test', 'success')] }, tests: null };
  if (full === 'team/run') return { detail: detail(sum(3, null, true)), stages: { source: 'graph_view', stages: [stage('r1', 'Build', 'running')] }, tests: null };
  if (full === 'org/team/repo/main') {
    return { detail: detail(w.runFinished ? sum(1, 'SUCCESS') : sum(1, null, true)), stages: { source: 'graph_view', stages: [stage('m1', 'Build', w.runFinished ? 'success' : 'running')] }, tests: null };
  }
  return { detail: detail(sum(n, 'SUCCESS')), stages: { source: 'graph_view', stages: [] }, tests: null };
}

/** A build's console as the daemon's log engine serves it (docs/contracts/api.md
 *  "Jenkins log engine"): one stage per name, each with one shell block; the
 *  `failed` one exits 2. Lines name the controller, so a switch shows. */
function logRoute(rest: string, qp: (k: string) => string | null, c: { name: string }): unknown {
  const job = qp('job')!;
  const names = job === 'team/app' ? ['Checkout', 'Build'] : job === 'team/legacy' ? ['Build', 'Test'] : ['Build'];
  const log = fakeLog(names, job === 'team/app' && qp('number') === '7' ? 'Build' : null, c.name);
  const n = (k: string) => Number(qp(k) ?? 0);
  if (rest === 'log/outline') return { job, number: n('number'), ...log.outline };
  if (rest === 'log/blocks') {
    const list = log.blocks.filter((b) => b.stage === n('stage'));
    return { stage: n('stage'), blocks: list, total: list.length, offset: 0 };
  }
  if (rest === 'log/block') {
    const b = log.blocks[n('block')];
    return { block: b, formatted: true, parts: [{ kind: 'command', lines: [b.lines[0], b.lines[0] + 1], data: { command: b.title } }, { kind: 'plain', lines: [b.lines[0] + 1, b.lines[1]] }] };
  }
  if (rest === 'log/lines') {
    const from = n('from');
    return { from, lines: log.lines.slice(from, from + (n('count') || 500)).map((text) => ({ text })), total: log.lines.length, complete: true };
  }
  if (rest === 'log/filter' && qp('kind') === 'git') {
    // The checkout's remote: the job's repository.
    const b = { ...log.blocks[0], kind: 'git', fields: { remote: 'https://example.com/acme/app.git' } };
    return { total: 1, hits: [{ line: b.lines[0], stage: b.stage, block: b.id, text: '' }], blocks: [b], offset: 0, complete: true };
  }
  if (rest === 'log/search') {
    const q = (qp('q') ?? '').toLowerCase();
    const hits = log.lines.flatMap((text, line) => {
      if (!text.toLowerCase().includes(q)) return [];
      const b = log.blocks.find((x) => x.lines[0] <= line && line < x.lines[1]);
      return [{ line, stage: b?.stage ?? 0, block: b?.id ?? 0, col: text.toLowerCase().indexOf(q), excerpt: text }];
    });
    return { q, count: hits.length, hits, offset: 0, complete: true };
  }
  return null;
}

export async function standIn(page: Page): Promise<World> {
  const w: World = { failBuild: false, runFinished: false, calls: [], posts: [], logReads: [] };
  await page.route('**/api/v1/jenkins/**', async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    w.calls.push(req.method() + ' ' + p + url.search);
    if (req.method() !== 'GET') w.posts.push({ path: p, body: req.postDataJSON() });
    const m = /^\/jenkins\/controllers\/([^/]+)(?:\/(.*))?$/.exec(p);
    if (p === '/jenkins/controllers') return route.fulfill({ json: CONTROLLERS });
    if (!m) return route.fulfill({ status: 404, json: { message: 'not here' } });
    const [, id, rest = ''] = m;
    const c = CONTROLLERS.find((x) => x.id === id)!;
    if (!rest && (req.method() === 'PATCH' || req.method() === 'GET')) return route.fulfill({ json: c });
    if (rest === 'test') return route.fulfill({ json: { ok: true, latency_ms: 3, message: 'Connected', permissions: { read: 'yes', build: 'yes', replay: 'yes', administer: 'no' }, plugins: { graph_view: 'yes', stage_view: 'yes' } } });
    if (rest === 'jobs') return route.fulfill({ json: tree(qp('folder')) });
    if (rest === 'status') return route.fulfill({ json: { queue: [], agents: { busy_executors: 0, total_executors: 2, agents: [{ name: 'agent-linux', offline: false, temporarily_offline: false, executors: 2, idle: true, labels: ['linux'] }] } } });
    if (rest === 'job') {
      const full = qp('job')!;
      const builds = full === 'team/app' ? [sum(7, 'FAILURE'), sum(6, 'SUCCESS', false, 9000)] : full === 'team/run' ? [sum(3, null, true)] : full === 'org/team/repo/main' ? [w.runFinished ? sum(1, 'SUCCESS') : sum(1, null, true)] : [sum(2, 'SUCCESS'), sum(1, 'SUCCESS', false, 9000)];
      const parameters = full === 'team/legacy' ? [
        { name: 'GREETING', kind: 'string', description: '', default: 'hi' },
        { name: 'BUNDLE', kind: 'FileParameterDefinition', description: 'A file to deploy' },
      ] : [];
      return route.fulfill({ json: { builds, parameters, can_build: true } });
    }
    if (rest === 'build' && req.method() === 'GET') {
      const full = qp('job')!;
      if (w.failBuild && full === 'team/run') return route.fulfill({ status: 502, json: { message: 'Jenkins did not answer in time' } });
      const v = buildView(w, full, Number(qp('number')));
      if (full === 'org/team/repo/main' && !w.runFinished) w.runFinished = true; // the next read: it finished
      return route.fulfill({ json: v });
    }
    if (rest === 'build') return route.fulfill({ json: { queue_id: 9 } });
    if (rest.startsWith('queue/')) return route.fulfill({ json: { id: 9, task: 'x', blocked: false, stuck: false, in_queue_since: NOW, cancelled: false, build_number: 3 } });
    if (rest === 'stage-log') return route.fulfill({ json: {
      text: qp('node') === '6' ? 'macOS test output' : 'Linux test output', dropped_lines: 0,
    } });
    if (rest.startsWith('log/')) {
      w.logReads.push(rest);
      const v = logRoute(rest, qp, c);
      if (v) return route.fulfill({ json: v });
    }
    if (rest === 'diagnose') {
      return route.fulfill({ json: { job: qp('job'), number: Number(qp('number')), result: 'FAILURE', causes: [], remotes: [], parameters: [], stages: [], log: 'x', log_source: 'console', log_lines_dropped: 0, tests: [], redacted: 0 } });
    }
    return route.fulfill({ status: 404, json: { message: 'not in the stand-in: ' + rest } });
  });
  return w;
}
