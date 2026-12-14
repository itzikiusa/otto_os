import { expect, test, type BrowserContext, type Page } from '@playwright/test';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// SEC17-205: per-root scan jobs under interruption, cancellation and relaunch.
// Every job state is synthetic and served in the browser context (all /api/v1
// requests are fulfilled by the route below), so nothing is scanned and the one
// intended cancel (DELETE) never reaches a daemon. Any other security write is
// aborted and recorded.
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });
// One storyline with two relaunches and several real poll cycles (1.2 s while a job runs).
test.setTimeout(180_000);

const INTERRUPTED = 'alpha-service: the scanner process exited before the scan finished (synthetic interruption).';

test('SEC17 per-root jobs: one root interrupted while another completes, one root cancelled, reload and new page restore each root without restarts', async ({ page }) => {
  await taskTheme(page);
  const context: BrowserContext = page.context();

  const workspaceId = '01ARZ3NDEKTSV4RRFFQ69G5F05';
  const projectId = 'sec17-root-interrupt';
  const alpha = '/synthetic/roots/alpha-service';
  const beta = '/synthetic/roots/beta-service';

  const ver = { version: '0.60.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
  const run = { name: 'trivy', version: ver, metrics: { wall_ms: 600, peak_cpu_percent: 9, peak_rss_bytes: 1 << 24 }, mode: 'full' as const };
  const finding = (fp: string, title: string, root: string): SecurityFinding => ({
    fingerprint: fp, engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root,
    path: 'go.mod', line: 3, rule: fp.toUpperCase(), title, description: 'Synthetic saved finding.', fix: '',
  });
  const summary = (id: string, status: SecurityScanSummary['status'], at: string, roots: string[], extra: Partial<SecurityScanSummary> = {}): SecurityScanSummary => ({
    id, status, created_at: at, started_at: at, finished_at: status === 'queued' || status === 'running' ? null : at,
    engine: ver, metrics: status === 'completed' ? run.metrics : null, error: null, count: 0,
    engines: status === 'completed' ? [run] : [], trigger: 'manual', skipped: [], scanned_roots: roots, truncated: false, ...extra,
  });
  const progress = (root: string, found: number) => ({
    stage: 'scanning' as const, message: 'Scanning ' + root.split('/').pop(), current_engine: 'trivy', current_root: root,
    completed_steps: 0, total_steps: 1, roots_completed: 0, roots_total: 1, findings_so_far: found,
    by_severity: { critical: 0, high: found, medium: 0, low: 0, unknown: 0 }, elapsed_ms: 900,
  });

  // Newest first. One job per root, each scoped to its own repository.
  const jobs: Record<string, SecurityScanSummary> = {
    'root-b-2': summary('root-b-2', 'running', '2026-12-01T13:00:00Z', [beta], { progress: progress(beta, 0) }),
    'root-a-2': summary('root-a-2', 'running', '2026-12-01T12:59:00Z', [alpha], { progress: progress(alpha, 0) }),
    'root-b-1': summary('root-b-1', 'running', '2026-12-01T12:00:00Z', [beta], { progress: progress(beta, 0) }),
    'root-a-1': summary('root-a-1', 'running', '2026-12-01T11:59:00Z', [alpha], { progress: progress(alpha, 1) }),
    'done-0': summary('done-0', 'completed', '2026-12-01T09:00:00Z', [alpha, beta], { count: 1 }),
  };
  const findings: Record<string, SecurityFinding[]> = {
    'root-a-1': [finding('live-a1', 'In-flight alpha finding', alpha)],
    'root-b-1': [finding('beta-1', 'Beta root finding', beta)],
    'root-a-2': [finding('alpha-2', 'Alpha rerun finding', alpha)],
    'done-0': [finding('earlier-0', 'Earlier saved finding', alpha)],
  };
  let visible = ['root-b-1', 'root-a-1', 'done-0'];
  const scans = () => visible.map((id) => jobs[id]);
  const detailOf = (s: SecurityScanSummary): SecurityScanDetail => ({
    scan: s,
    findings: s.status === 'failed' || s.status === 'cancelled' || s.status === 'queued' ? [] : findings[s.id]?.slice(0, s.status === 'running' ? s.progress?.findings_so_far ?? 0 : undefined) ?? [],
    annotations: { existing: [], baseline: [], suppressions: {}, false_positives: [], in_progress: {}, outcomes: {} },
    truncated: false,
    ...(s.progress ? { progress: s.progress } : {}),
  });

  const errors: string[] = [];
  const cancels: string[] = [];
  const otherWrites: string[] = [];
  let overviewReads = 0;
  let loads = 0;
  const watch = (p: Page) => {
    p.on('pageerror', (e) => errors.push(e.message));
    p.on('load', () => { loads++; });
  };
  watch(page);

  await context.addInitScript(({ workspaceId, projectId }) => {
    Object.assign(localStorage, {
      otto_workspace: workspaceId,
      otto_bar_pref: 'hidden',
      otto_firstrun_dismissed: '1',
      otto_rail_expanded: '0',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }),
      'otto.ide.agentOpen': '0',
      'otto.ide.activeProjectId.v1': projectId,
    });
  }, { workspaceId, projectId });
  await context.routeWebSocket('**/ws/events*', () => {});
  // Isolate the page from Vite HMR: the dev server serves a shared checkout that
  // other work edits concurrently, and an HMR update or full reload would be an
  // unplanned relaunch. The socket stays connected to Vite, but update/reload
  // pushes are dropped; the test's own reload and new page are the only relaunches.
  await context.routeWebSocket(/\/\?token=/, (ws) => {
    const server = ws.connectToServer();
    server.onMessage((message) => {
      const text = typeof message === 'string' ? message : message.toString();
      if (/"type":"(?:full-reload|update|prune)"/.test(text)) return;
      ws.send(message);
    });
  });
  await context.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });
    const prefix = '/ide/projects/' + projectId + '/security';
    if (apiPath.startsWith(prefix)) {
      const suffix = apiPath.slice(prefix.length);
      if (req.method() === 'DELETE' && suffix.startsWith('/scans/')) {
        const id = suffix.slice('/scans/'.length);
        cancels.push(id);
        const job = jobs[id];
        if (job && (job.status === 'running' || job.status === 'queued')) {
          jobs[id] = summary(id, 'cancelled', job.created_at, job.scanned_roots ?? []);
        }
        return send({});
      }
      if (req.method() !== 'GET') { otherWrites.push(req.method() + ' ' + apiPath); return route.abort(); }
      if (!suffix) {
        overviewReads++;
        const overview: ProjectScans = {
          settings: { checks: ['vulnerability'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {}, parallelism: 1, memory_mib: 512, timeout_secs: 60 },
          schedule: null, engine: ver, opengrep: null, nuclei: null, roots: [alpha, beta], scans: scans(), baseline: null,
        };
        return send(overview);
      }
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      if (suffix === '/edge') return send({ providers: [], supported: [] });
      if (suffix.startsWith('/scans/')) {
        const s = jobs[suffix.slice('/scans/'.length)];
        if (s && visible.includes(s.id)) return send(detailOf(s));
        return send({ code: 'not_found', message: 'No such report' }, 404);
      }
      return send([]);
    }
    if (apiPath.includes('/security') && req.method() !== 'GET') otherWrites.push(req.method() + ' ' + apiPath);
    if (apiPath === '/workspaces') {
      return send([{ id: workspaceId, name: 'Synthetic Workspace', root_path: alpha, settings: {}, archived: false, my_role: 'admin' }]);
    }
    if (apiPath === '/ide/projects') {
      return send({ projects: [{ id: projectId, name: 'Root Jobs', primary_root: alpha, folders: [alpha, beta], pinned: true }] });
    }
    if (apiPath === '/ide/fs/tree') {
      const root = url.searchParams.get('root') || alpha;
      return send({ root, path: root, entries: [] });
    }
    if (apiPath === '/ide/fs/watch') return send({ watched: [] });
    if (apiPath.endsWith('/thread-flows')) return send({ runs: [] });
    if (apiPath.endsWith('/repos/detect') || apiPath.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(apiPath) || req.method() !== 'GET') return send([]);
    return route.fallback();
  });

  const parts = (p: Page) => {
    const panel = p.getByTestId('ide-security-page');
    return {
      panel,
      picker: panel.getByRole('combobox', { name: 'Report', exact: true }),
      rows: panel.getByTestId('security-finding-group'),
      cancel: p.getByRole('button', { name: 'Cancel scan' }),
    };
  };
  // The IDE may restore the workspace target before the named project; pick the
  // project explicitly (as a person would) and open Security, unless a relaunch
  // already landed on the Security page.
  const openSecurity = async (p: Page) => {
    const panel = p.getByTestId('ide-security-page');
    const switcher = p.getByTestId('ide-target-switcher');
    await expect(panel.or(switcher).first()).toBeVisible({ timeout: 20_000 });
    if (await panel.isVisible()) return;
    if (!(await switcher.textContent())?.includes('Root Jobs')) {
      await switcher.click();
      await p.getByTestId('ide-named-project-option').filter({ hasText: 'Root Jobs' }).first().click();
    }
    await expect(switcher).toContainText('Root Jobs');
    await p.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
  };
  const label = (p: Page, id: string) => parts(p).picker.locator('option[value="' + id + '"]');
  const expectLabels = async (p: Page, expected: Record<string, RegExp>) => {
    await expect(parts(p).picker.locator('option')).toHaveCount(Object.keys(expected).length);
    for (const [id, re] of Object.entries(expected)) await expect(label(p, id)).toHaveText(re);
  };
  const waitPolls = async (n: number) => {
    const from = overviewReads;
    await expect.poll(() => overviewReads, { timeout: 20_000 }).toBeGreaterThanOrEqual(from + n);
  };

  // 1) Two per-root jobs run side by side beside an older completed report.
  // Cold dev server: Vite may answer the first load with "504 Outdated Optimize Dep"
  // while it re-optimizes shared deps, leaving a blank page. Boot (before any job
  // state is asserted) retries the initial navigation; the test's relaunches do not.
  for (let attempt = 1; ; attempt++) {
    await page.goto('/#/ide');
    const ok = await page.getByTestId('ide-target-switcher').waitFor({ timeout: 20_000 }).then(() => true, () => false);
    if (ok) break;
    if (attempt === 3) throw new Error('the app shell never rendered (dev-server boot)');
    errors.length = 0;
  }
  await openSecurity(page);
  let ui = parts(page);
  await expect(ui.panel).toBeVisible({ timeout: 20_000 });
  await expectLabels(page, { 'root-b-1': /· running$/, 'root-a-1': /· running$/, 'done-0': /· 1 finding$/ });
  await expect(ui.cancel).toBeVisible();
  await ui.picker.selectOption('root-a-1');
  await expect(ui.panel).toContainText('Scanning alpha-service');
  await expect(ui.panel).toContainText('Repos: 0 / 1');
  await expect(ui.panel).toContainText('In-flight alpha finding');

  const loadsBefore = loads;
  // 2) Alpha is interrupted while beta completes. The selection stays on the
  //    interrupted root, its partial finding is dropped, nothing restarts it.
  jobs['root-a-1'] = summary('root-a-1', 'failed', jobs['root-a-1'].created_at, [alpha], { error: INTERRUPTED });
  jobs['root-b-1'] = summary('root-b-1', 'completed', jobs['root-b-1'].created_at, [beta], { count: 1 });
  await expect(label(page, 'root-a-1')).toHaveText(/· failed$/, { timeout: 20_000 });
  expect(loads, 'the document reloaded during polling, so the selection reset is not product behaviour').toBe(loadsBefore);
  await expect(ui.picker).toHaveValue('root-a-1');
  await expect(ui.panel.getByRole('heading', { name: 'Scan failed', exact: true })).toBeVisible();
  await expect(ui.panel).toContainText(INTERRUPTED);
  await expect(ui.panel).not.toContainText('In-flight alpha finding');
  await expect(ui.cancel).toHaveCount(0);
  await expectLabels(page, { 'root-b-1': /· 1 finding$/, 'root-a-1': /· failed$/, 'done-0': /· 1 finding$/ });
  await ui.picker.selectOption('root-b-1');
  await expect(ui.rows).toHaveCount(1);
  await expect(ui.panel).toContainText('Beta root finding');
  await ui.picker.selectOption('done-0');
  await expect(ui.panel).toContainText('Earlier saved finding');
  await ui.picker.selectOption('root-b-1');
  await expect(ui.panel).toContainText('Beta root finding');
  expect(otherWrites, 'the interrupted root was restarted or written to').toEqual([]);

  // 3) New per-root jobs appear (beta newest). Returning to Security keeps the
  //    completed beta report selected; the user cancels the beta job only.
  visible = ['root-b-2', 'root-a-2', 'root-b-1', 'root-a-1', 'done-0'];
  await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
  await expect(ui.panel).toBeHidden();
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(ui.panel).toBeVisible({ timeout: 20_000 });
  await expect(label(page, 'root-b-2')).toHaveText(/· running$/);
  await expect(ui.picker).toHaveValue('root-b-1');
  await expect(ui.panel).toContainText('Beta root finding');
  await ui.picker.selectOption('root-b-2');
  await expect(ui.panel).toContainText('Scanning beta-service');
  await ui.cancel.click();
  await expect.poll(() => cancels).toEqual(['root-b-2']);
  await expect(ui.panel).toContainText('Scan canceled');
  await expect(ui.picker).toHaveValue('root-b-2');
  // The alpha job is untouched and still running, so cancel stays offered for it.
  await expect(ui.cancel).toBeVisible();
  await waitPolls(2);
  await expectLabels(page, {
    'root-b-2': /· cancelled$/, 'root-a-2': /· running$/, 'root-b-1': /· 1 finding$/, 'root-a-1': /· failed$/, 'done-0': /· 1 finding$/,
  });
  expect(cancels, 'a cancel reached a job other than the one the user cancelled').toEqual(['root-b-2']);
  await ui.picker.selectOption('root-a-2');
  await expect(ui.panel).toContainText('Scanning alpha-service');
  await taskEvidence(page, 'sec17-root-cancel-beta-alpha-running');

  // 4) Relaunch (document reload) while alpha is still running: every root's
  //    state comes back from the served history, nothing is restarted or re-cancelled.
  await page.reload();
  ui = parts(page);
  await openSecurity(page);
  await expectLabels(page, {
    'root-b-2': /· cancelled$/, 'root-a-2': /· running$/, 'root-b-1': /· 1 finding$/, 'root-a-1': /· failed$/, 'done-0': /· 1 finding$/,
  });
  await expect(ui.cancel).toBeVisible();
  await ui.picker.selectOption('root-a-2');
  await expect(ui.panel).toContainText('Scanning alpha-service');
  await ui.picker.selectOption('root-b-2');
  await expect(ui.panel).toContainText('Scan canceled');
  await ui.picker.selectOption('root-a-1');
  await expect(ui.panel).toContainText(INTERRUPTED);
  await ui.picker.selectOption('root-b-1');
  await expect(ui.rows).toHaveCount(1);
  await expect(ui.panel).toContainText('Beta root finding');
  // Alpha now completes; a poll after the relaunch picks it up without leaving the selected beta report.
  jobs['root-a-2'] = summary('root-a-2', 'completed', jobs['root-a-2'].created_at, [alpha], { count: 1 });
  await expect(label(page, 'root-a-2')).toHaveText(/· 1 finding$/, { timeout: 20_000 });
  await expect(ui.picker).toHaveValue('root-b-1');
  await expect(ui.cancel).toHaveCount(0);
  await ui.picker.selectOption('root-a-2');
  await expect(ui.rows).toHaveCount(1);
  await expect(ui.panel).toContainText('Alpha rerun finding');
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'sec17-root-after-reload-alpha-complete');
  const url = page.url();
  await page.close();

  // 5) Relaunch in a new page: the same per-root history, no live job, no cancel offered.
  const next = await context.newPage();
  watch(next);
  await next.goto(url);
  ui = parts(next);
  await openSecurity(next);
  await expectLabels(next, {
    'root-b-2': /· cancelled$/, 'root-a-2': /· 1 finding$/, 'root-b-1': /· 1 finding$/, 'root-a-1': /· failed$/, 'done-0': /· 1 finding$/,
  });
  await expect(ui.cancel).toHaveCount(0);
  await ui.picker.selectOption('root-a-2');
  await expect(ui.panel).toContainText('Alpha rerun finding');
  await ui.picker.selectOption('root-a-1');
  await expect(ui.panel).toContainText(INTERRUPTED);
  await ui.picker.selectOption('root-b-1');
  await expect(ui.panel).toContainText('Beta root finding');

  // Exactly the one intended cancel; no scan start, retry or other security write.
  expect(cancels).toEqual(['root-b-2']);
  expect(otherWrites).toEqual([]);
  expect(errors, errors.join('\n')).toEqual([]);
  await next.close();
});
