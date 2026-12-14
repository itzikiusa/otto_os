import { test, expect, type Route } from '@playwright/test';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types/ide-security';
import { expectNoHorizontalOverflow } from './helpers';
import { openReviewProject } from './reviewProject';
import { apiCtx, tempDir } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

// SEC17 follow-up: saved-history display under stale responses, cancellation and
// relaunch. Every job state is served in the page; nothing is scanned and the
// one cancel request is answered in the page, never by the daemon.
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RESTARTED = 'Otto restarted before the scan finished. Start a new scan to retry.';

test('SEC17 history: queued/running jobs never steal the selected report, stale replies are dropped, cancel and relaunch keep unrelated history usable', async ({ page }) => {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const errors: string[] = [];
  const daemonWrites: string[] = [];
  const cancels: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  let loads = 0;
  page.on('load', () => { loads++; });
  try {
    const dir = realpathSync(tempDir('otto-e2e-sec17-'));
    const [alpha, beta] = ['alpha-service', 'beta-service'].map((n) => {
      const root = join(dir, n);
      mkdirSync(root, { recursive: true });
      writeFileSync(join(root, 'README.md'), `# ${n}\n`);
      return root;
    });
    const name = `SEC17 history ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const created = await ctx.post(`${base}/api/v1/ide/projects`, { data: { name, primary_root: alpha, folders: [alpha, beta], pinned: true } });
    await expect(created).toBeOK();
    const id: string = (await created.json()).project.id;

    const ver = { version: '0.60.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
    const run = { name: 'trivy', version: ver, metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 1 << 24 }, mode: 'full' as const };
    const finding = (fp: string, title: string, root: string): SecurityFinding => ({
      fingerprint: fp, engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root,
      path: 'README.md', line: 1, rule: fp.toUpperCase(), title, description: 'Synthetic saved finding.', fix: '',
    });
    const summary = (sid: string, status: SecurityScanSummary['status'], at: string, extra: Partial<SecurityScanSummary> = {}): SecurityScanSummary => ({
      id: sid, status, created_at: at, started_at: at, finished_at: status === 'queued' || status === 'running' ? null : at,
      engine: ver, metrics: status === 'completed' ? run.metrics : null, error: null, count: 0,
      engines: status === 'completed' ? [run] : [], trigger: 'manual', skipped: [], scanned_roots: [alpha, beta], ...extra,
    });
    const progress = (rootsDone: number) => ({
      stage: 'scanning' as const, message: `Scanning ${rootsDone ? 'beta-service' : 'alpha-service'}`, current_engine: 'trivy',
      current_root: rootsDone ? beta : alpha, completed_steps: rootsDone, total_steps: 2, roots_completed: rootsDone, roots_total: 2,
      findings_so_far: 1, by_severity: { critical: 0, high: 1, medium: 0, low: 0, unknown: 0 }, elapsed_ms: 1500,
    });

    // Saved history, newest first. done-1 is the last complete result.
    const done = summary('done-1', 'completed', '2026-12-01T10:00:00Z', { count: 2 });
    const partial = summary('partial-2', 'completed', '2026-12-01T09:00:00Z', { count: 1,
      skipped: [{ engine: 'trivy', reason: 'beta-service: lockfile could not be read (saved sample)', failed: true }] });
    const cancelled = summary('cancelled-3', 'cancelled', '2026-12-01T08:00:00Z');
    const interrupted = summary('failed-4', 'failed', '2026-12-01T07:00:00Z', { error: RESTARTED });
    let job = summary('job-5', 'queued', '2026-12-01T11:00:00Z');
    const findings: Record<string, SecurityFinding[]> = {
      'done-1': [finding('done-a', 'Complete finding alpha', alpha), finding('done-b', 'Complete finding beta', beta)],
      'partial-2': [finding('partial-a', 'Partial-run finding alpha', alpha)],
      'job-5': [finding('live-a', 'In-flight finding alpha', alpha)],
    };
    let afterRelaunch = false;
    const history = () => afterRelaunch
      ? [summary('job-5', 'failed', job.created_at, { error: RESTARTED }), done, partial, cancelled, interrupted]
      : [job, done, partial, cancelled, interrupted];
    const detailOf = (s: SecurityScanSummary): SecurityScanDetail => ({
      scan: s, findings: s.status === 'queued' ? [] : findings[s.id] ?? [],
      annotations: { existing: [], baseline: [], suppressions: {} }, finding_count: (findings[s.id] ?? []).length,
      ...(s.progress ? { progress: s.progress } : {}),
    } as SecurityScanDetail);

    let overviewReads = 0;
    let hold: { id: string; release?: () => void; seen: boolean } | null = null;
    const re = new RegExp(`/api/v1/ide/projects/${id}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(re, async (route: Route) => {
      const req = route.request();
      const sub = re.exec(new URL(req.url()).pathname)?.[1] ?? '';
      if (req.method() === 'DELETE' && sub === 'scans/job-5') {
        cancels.push(sub);
        job = summary('job-5', 'cancelled', job.created_at);
        return route.fulfill({ json: {} });
      }
      if (req.method() !== 'GET') { daemonWrites.push(req.method() + ' ' + sub); return route.abort(); }
      if (!sub) {
        overviewReads++;
        return route.fulfill({ json: {
          settings: { checks: ['vulnerability'], excludes: [], parallelism: 1, memory_mib: 512, timeout_secs: 60, include_tests: true, excluded_roots: [], root_excludes: {} },
          engine: ver, opengrep: null, nuclei: null, scans: history(), schedule: null, baseline: null, roots: [alpha, beta],
        } as unknown as ProjectScans });
      }
      if (sub === 'dast') return route.fulfill({ json: { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } } });
      if (sub === 'edge') return route.fulfill({ json: { providers: [], supported: [] } });
      const scanId = sub.startsWith('scans/') ? sub.slice(6) : '';
      const s = history().find((x) => x.id === scanId);
      if (!s) return route.continue();
      if (hold && hold.id === scanId && !hold.seen) {
        hold.seen = true;
        await new Promise<void>((resolve) => { hold!.release = resolve; });
      }
      return route.fulfill({ json: detailOf(s) });
    });

    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const rows = panel.getByTestId('security-finding-group');
    const open = async () => {
      await openReviewProject(page, ctx, base, { id, root: alpha }, name);
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(panel).toBeVisible({ timeout: 20_000 });
    };
    const optionText = async (sid: string) => (await picker.locator(`option[value="${sid}"]`).textContent())?.trim() ?? '';

    // 1) A queued job opens as the newest entry and says it is waiting; the history labels each state.
    await open();
    await expect(picker).toHaveValue('job-5');
    await expect(panel).toContainText('Waiting for the scan queue and machine load');
    expect(await optionText('job-5')).toMatch(/· queued$/);
    expect(await optionText('done-1')).toMatch(/· 2 findings$/);
    expect(await optionText('cancelled-3')).toMatch(/· cancelled$/);
    expect(await optionText('failed-4')).toMatch(/· failed$/);

    // 2) Pick the last complete report, then the job starts running. Polls keep the user's choice.
    await picker.selectOption('done-1');
    await expect(rows).toHaveCount(2);
    job = summary('job-5', 'running', job.created_at, { progress: progress(1) });
    const reads = overviewReads;
    const loaded = loads;
    await expect.poll(() => overviewReads, { timeout: 20_000 }).toBeGreaterThan(reads + 1);
    expect(loads, 'the page reloaded while polling (dev-server reload), so the selection was reset').toBe(loaded);
    await expect(picker).toHaveValue('done-1');
    await expect(rows).toHaveCount(2);
    await expect(panel).toContainText('Complete finding beta');
    await expect(page.getByRole('button', { name: 'Cancel scan' })).toBeVisible();
    expect(await optionText('job-5')).toMatch(/· running$/);

    // 3) A delayed reply for the running job arrives after the user went back: it is dropped.
    hold = { id: 'job-5', seen: false };
    await picker.selectOption('job-5');
    await expect.poll(() => hold?.seen).toBe(true);
    await picker.selectOption('done-1');
    await expect(rows).toHaveCount(2);
    hold.release?.();
    await expect.poll(() => overviewReads, { timeout: 20_000 }).toBeGreaterThan(overviewReads);
    await expect(picker).toHaveValue('done-1');
    await expect(panel).not.toContainText('In-flight finding alpha');
    await expect(rows).toHaveCount(2);
    hold = null;

    // 4) The running job shows its own partial findings and per-repository progress when selected.
    await picker.selectOption('job-5');
    await expect(panel).toContainText('In-flight finding alpha');
    await expect(panel).toContainText('Scanning beta-service');
    await expect(panel).toContainText('Repos: 1 / 2');
    await taskEvidence(page, 'sec17-history-running', true);

    // 5) Cancel only that job. The cancel is answered in the page; the rest of the history stays usable.
    await page.getByRole('button', { name: 'Cancel scan' }).click();
    await expect.poll(() => cancels).toEqual(['scans/job-5']);
    await expect(picker).toHaveValue('job-5');
    await expect(panel).toContainText('Scan canceled');
    await expect(page.getByRole('button', { name: 'Cancel scan' })).toHaveCount(0);
    expect(await optionText('job-5')).toMatch(/· cancelled$/);
    await taskEvidence(page, 'sec17-history-cancelled', true);
    await picker.selectOption('done-1');
    await expect(rows).toHaveCount(2);
    await picker.selectOption('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');
    await expect(panel).toContainText('Partial coverage');
    await expect(panel.locator('.sec-error')).toContainText('beta-service: lockfile could not be read');
    await picker.selectOption('failed-4');
    await expect(panel).toContainText(RESTARTED);
    await taskEvidence(page, 'sec17-history-failed', true);

    // 6) Relaunch while a job was running: it comes back as interrupted, nothing else moves.
    job = summary('job-5', 'running', job.created_at, { progress: progress(0) });
    afterRelaunch = true;
    // Relaunch: one document reload, taken from the IDE view so no Security poll is in flight.
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(panel).toBeHidden();
    const synced = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/api/v1/ide/projects') && r.request().method() === 'GET', { timeout: 30_000 });
    await page.reload();
    await synced;
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    // A newer interrupted job must not replace the report the user selected.
    await expect(picker).toHaveValue('failed-4');
    await expect(panel).toContainText(RESTARTED);
    await picker.selectOption('job-5');
    await expect(picker).toHaveValue('job-5');
    await expect(panel.getByRole('heading', { name: 'Scan failed', exact: true })).toBeVisible();
    await taskEvidence(page, 'sec17-history-interrupted', true);
    await expect(panel).toContainText(RESTARTED);
    await expect(panel).not.toContainText('In-flight finding alpha');
    await expect(page.getByRole('button', { name: 'Cancel scan' })).toHaveCount(0);
    await picker.selectOption('done-1');
    await expect(rows).toHaveCount(2);
    await picker.selectOption('partial-2');
    await expect(panel.locator('.sec-error')).toContainText('beta-service: lockfile could not be read');
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'sec17-history-partial-after-relaunch', true);

    expect(daemonWrites).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('SEC17 display: selected saved history item survives editor-diagnostics Retry, prepended-history refresh, Back-and-return, and browser reload', async ({ page }) => {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const errors: string[] = [];
  const daemonWrites: string[] = [];
  const detailGets: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  let id = '';
  try {
    const dir = realpathSync(tempDir('otto-e2e-sec17-refresh-'));
    const [alpha, beta] = ['alpha-service', 'beta-service'].map((n) => {
      const root = join(dir, n);
      mkdirSync(root, { recursive: true });
      writeFileSync(join(root, 'README.md'), `# ${n}\n`);
      return root;
    });
    const name = `SEC17 refresh ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const created = await ctx.post(`${base}/api/v1/ide/projects`, { data: { name, primary_root: alpha, folders: [alpha, beta], pinned: true } });
    await expect(created).toBeOK();
    id = (await created.json()).project.id;

    const ver = { version: '0.60.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
    const run = { name: 'trivy', version: ver, metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 1 << 24 }, mode: 'full' as const };
    const finding = (fp: string, title: string, root: string): SecurityFinding => ({
      fingerprint: fp, engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root,
      path: 'README.md', line: 1, rule: fp.toUpperCase(), title, description: 'Synthetic saved finding.', fix: '',
    });
    const summary = (sid: string, status: SecurityScanSummary['status'], at: string, extra: Partial<SecurityScanSummary> = {}): SecurityScanSummary => ({
      id: sid, status, created_at: at, started_at: at, finished_at: status === 'queued' || status === 'running' ? null : at,
      engine: ver, metrics: status === 'completed' ? run.metrics : null, error: null, count: 0,
      engines: status === 'completed' ? [run] : [], trigger: 'manual', skipped: [], scanned_roots: [alpha, beta], ...extra,
    });
    const activeProgress = {
      stage: 'scanning' as const, message: 'Scanning alpha-service', current_engine: 'trivy',
      current_root: alpha, completed_steps: 1, total_steps: 2, roots_completed: 1, roots_total: 2,
      findings_so_far: 1, by_severity: { critical: 0, high: 1, medium: 0, low: 0, unknown: 0 }, elapsed_ms: 1200,
    };

    const done0 = summary('done-0', 'completed', '2026-12-01T11:30:00Z', { count: 1 });
    const runningJob = summary('job-5', 'running', '2026-12-01T11:00:00Z', { progress: activeProgress });
    const done1 = summary('done-1', 'completed', '2026-12-01T10:00:00Z', { count: 2 });
    const partial2 = summary('partial-2', 'completed', '2026-12-01T09:00:00Z', {
      count: 1,
      skipped: [{ engine: 'trivy', reason: 'beta-service: lockfile could not be read (saved sample)', failed: true }],
    });
    const failed4 = summary('failed-4', 'failed', '2026-12-01T07:00:00Z', { error: RESTARTED });

    const findings: Record<string, SecurityFinding[]> = {
      'done-0': [finding('done-0a', 'Newer completed finding alpha', alpha)],
      'done-1': [finding('done-a', 'Complete finding alpha', alpha), finding('done-b', 'Complete finding beta', beta)],
      'partial-2': [finding('partial-a', 'Partial-run finding alpha', alpha)],
      'job-5': [finding('live-a', 'In-flight finding alpha', alpha)],
    };
    const detailOf = (s: SecurityScanSummary): SecurityScanDetail => ({
      scan: s, findings: findings[s.id] ?? [],
      annotations: { existing: [], baseline: [], suppressions: {} }, finding_count: (findings[s.id] ?? []).length,
      ...(s.progress ? { progress: s.progress } : {}),
    } as SecurityScanDetail);

    let overviewReads = 0;
    let failLatest = false;
    let prependNewer = false;
    const allScans = () => prependNewer ? [done0, done1, partial2, failed4] : [runningJob, done1, partial2, failed4];

    const re = new RegExp(`/api/v1/ide/projects/${id}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(re, async (route: Route) => {
      const req = route.request();
      const sub = re.exec(new URL(req.url()).pathname)?.[1] ?? '';
      if (req.method() !== 'GET') { daemonWrites.push(req.method() + ' ' + sub); return route.abort(); }
      if (!sub) {
        overviewReads++;
        return route.fulfill({ json: {
          settings: { checks: ['vulnerability'], excludes: [], parallelism: 1, memory_mib: 512, timeout_secs: 60, include_tests: true, excluded_roots: [], root_excludes: {} },
          engine: ver, opengrep: null, nuclei: null, scans: allScans(), schedule: null, baseline: null, roots: [alpha, beta],
        } as unknown as ProjectScans });
      }
      if (sub === 'dast') return route.fulfill({ json: { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } } });
      if (sub === 'edge') return route.fulfill({ json: { providers: [], supported: [] } });
      if (sub.startsWith('scans/')) {
        const sid = sub.slice(6);
        detailGets.push(sid);
        if (sid === 'done-1' && failLatest) {
          return route.fulfill({ status: 503, json: { error: 'Editor report unavailable' } });
        }
        const s = allScans().find((x) => x.id === sid);
        if (s) return route.fulfill({ json: detailOf(s) });
      }
      return route.continue();
    });

    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const rows = panel.getByTestId('security-finding-group');

    await openReviewProject(page, ctx, base, { id, root: alpha }, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(picker).toHaveValue('job-5');
    await expect(panel).toContainText('In-flight finding alpha');

    // A) Select older non-zero saved history item `partial-2` while latest editor-diagnostics fetch fails,
    //    then click Retry and confirm `partial-2` remains selected without refetching `partial-2`.
    failLatest = true;
    await picker.selectOption('partial-2');
    await expect(picker).toHaveValue('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');
    await expect(panel).toContainText('Couldn’t load editor diagnostics');
    await taskEvidence(page, 'sec17-refresh-editor-retry-nonzero', true);

    const partialReadsBeforeRetry = detailGets.filter((s) => s === 'partial-2').length;
    failLatest = false;
    await panel.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(panel).not.toContainText('Couldn’t load editor diagnostics');
    await expect(picker).toHaveValue('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');
    expect(detailGets.filter((s) => s === 'partial-2').length).toBe(partialReadsBeforeRetry);

    // B) In-page poll refresh when a newer completed saved report (`done-0`) prepends ahead of `done-1` and `partial-2`
    prependNewer = true;
    const readsBeforePoll = overviewReads;
    await expect.poll(() => overviewReads, { timeout: 20_000 }).toBeGreaterThan(readsBeforePoll);
    await expect(picker.locator('option[value="done-0"]')).toHaveCount(1);
    await expect(picker).toHaveValue('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');

    // C) Leave via Back to IDE and return to Security (in-memory preserve without document reload)
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(panel).toBeHidden();
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(picker).toHaveValue('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');

    // D) Full browser refresh (page.reload()) should preserve the selected saved history item `partial-2`
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(panel).toBeHidden();
    const synced = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/api/v1/ide/projects') && r.request().method() === 'GET', { timeout: 30_000 });
    await page.reload();
    await synced;
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(picker).toHaveValue('partial-2');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Partial-run finding alpha');
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'sec17-refresh-after-reload', true);

    expect(daemonWrites).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    if (id) {
      await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(id)}`).catch(() => {});
    }
    await ctx.dispose();
  }
});
