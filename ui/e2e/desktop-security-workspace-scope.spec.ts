import { expect, test, type Page, type Request } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types';
import { reconcileWorkspaceRollup } from '../src/modules/ide/security/scopeReconcile';
import { apiCtx } from './seed';

// SEC3-205: workspace-wide project deduplication and a retry that targets only the
// failed child. Synthetic, offline: three temp folders, two workspace entries on the
// SAME folder plus a third, three named IDE projects. Every /security read is
// route-mocked; the only write the test lets through is the retry, which is also
// mocked (fulfilled in the browser, never reaches the daemon or a scanner).
//
// Scope note (honest): the product has no workspace-wide Security rollup page yet.
// The "all" list a person sees is the IDE project switcher (the entry point to each
// project's Security page); the workspace rollup helper (scopeReconcile.ts
// reconcileWorkspaceRollup) is not rendered by any component, so test 3 drives it
// in the browser through Vite only to pin its dedup + retry-target contract.

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const TAG = Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
const P_SHARED = { id: 'sec3205-shared-' + TAG, name: 'SEC3205 Shared ' + TAG };
const P_ALPHA = { id: 'sec3205-alpha-' + TAG, name: 'SEC3205 Alpha ' + TAG };
const P_GAMMA = { id: 'sec3205-gamma-' + TAG, name: 'SEC3205 Gamma ' + TAG };
const WS_NAMES = ['SEC3205 WS shared one ' + TAG, 'SEC3205 WS shared two ' + TAG, 'SEC3205 WS gamma ' + TAG];

function summary(id: string, at: string, roots: string[], count: number, status: SecurityScanSummary['status'] = 'completed', error: string | null = null): SecurityScanSummary {
  return {
    id, status, trigger: 'manual', created_at: at, started_at: at, finished_at: at, count, truncated: false,
    engine: null, metrics: null, error, skipped: [], scanned_roots: roots,
    engines: [{ name: 'trivy', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
      version: { version: '0.60.0', updated_at: at, checked_at: at } }],
  };
}

function detailOf(scan: SecurityScanSummary, findings: SecurityFinding[]): SecurityScanDetail {
  return { scan, findings, truncated: false,
    annotations: { suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] } };
}

function finding(fp: string, root: string, title: string): SecurityFinding {
  return { fingerprint: fp, engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root,
    path: 'go.mod', line: 3, rule: 'CVE-2099-' + fp.length, title, description: 'Synthetic finding.', fix: 'Upgrade.',
    package_name: 'pkg-' + fp, installed_version: '1.0.0', fixed_version: '2.0.0' };
}

function overview(roots: string[], scans: SecurityScanSummary[], latest: SecurityScanDetail): ProjectScans {
  return {
    settings: { checks: ['vulnerability', 'sast'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {},
      parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
    schedule: null, engine: null, opengrep: null, nuclei: null, roots, scans, baseline: null, latest_detail: latest,
  };
}

const projectOf = (url: string): string | null => {
  const m = /\/ide\/projects\/([^/]+)\/security/.exec(url);
  return m ? decodeURIComponent(m[1]) : null;
};
const isScanStart = (req: Request) => req.method() === 'POST' && /\/security\/scans\/?(\?|$)/.test(new URL(req.url()).pathname + (new URL(req.url()).search ? '?' : ''));

async function bootIde(page: Page, workspaceId: string, activeProjectId: string): Promise<void> {
  await page.addInitScript(([pid, wid]) => {
    localStorage.setItem('otto_workspace', wid);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.activeProjectId.v1', pid);
  }, [activeProjectId, workspaceId]);
  await page.goto('/#/ide');
  await expect(page.getByTestId('ide-target-switcher')).toBeVisible({ timeout: 25_000 });
}

async function switchToProject(page: Page, name: string): Promise<void> {
  const switcher = page.getByTestId('ide-target-switcher');
  const already = await switcher.textContent();
  if (!already?.includes(name)) {
    await switcher.click();
    const opt = page.getByTestId('ide-named-project-option').filter({ hasText: name });
    await expect(opt).toHaveCount(1, { timeout: 15_000 });
    await opt.click();
  }
  await expect(switcher).toContainText(name, { timeout: 20_000 });
}

async function openSecurity(page: Page, name: string): Promise<void> {
  if (await page.getByTestId('ide-security-page').isVisible()) {
    await page.getByRole('button', { name: 'Back to IDE' }).click();
  }
  await switchToProject(page, name);
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('SEC3-205 workspace-wide project dedup and failed-child-only retry (synthetic, offline)', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let sharedSvc = '';
  let alphaWeb = '';
  let gammaTool = '';
  const workspaceIds: string[] = [];
  let workspaceCreateNote = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec3205-')));
    sharedSvc = join(baseDir, 'shared', 'svc');
    alphaWeb = join(baseDir, 'alpha', 'web');
    gammaTool = join(baseDir, 'gamma', 'tool');
    for (const dir of [sharedSvc, alphaWeb, gammaTool]) {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }
    const { ctx, base } = await apiCtx();
    try {
      // Two workspace entries on the SAME folder, plus a third on another folder.
      const roots = [sharedSvc, sharedSvc, gammaTool];
      for (let i = 0; i < roots.length; i++) {
        let resp = await ctx.post(base + '/api/v1/workspaces', { data: { name: WS_NAMES[i], root_path: roots[i] } });
        if (!resp.ok() && i === 1) {
          // Daemon refused an exact duplicate: the same folder spelled with a trailing slash.
          workspaceCreateNote = 'second shared workspace used trailing-slash spelling (exact duplicate refused: ' + resp.status() + ')';
          resp = await ctx.post(base + '/api/v1/workspaces', { data: { name: WS_NAMES[i], root_path: roots[i] + '/' } });
        }
        expect(resp.ok(), 'create workspace ' + WS_NAMES[i] + ': ' + resp.status()).toBe(true);
        workspaceIds.push(((await resp.json()) as { id: string }).id);
      }
      for (const [p, root] of [[P_SHARED, sharedSvc], [P_ALPHA, alphaWeb], [P_GAMMA, gammaTool]] as const) {
        const resp = await ctx.post(base + '/api/v1/ide/projects', {
          data: { id: p.id, name: p.name, primary_root: root, folders: [root], pinned: true },
        });
        expect(resp.ok(), 'create project ' + p.name + ': ' + resp.status()).toBe(true);
      }
    } finally {
      await ctx.dispose();
    }
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const id of [P_SHARED.id, P_ALPHA.id, P_GAMMA.id]) await ctx.delete(base + '/api/v1/ide/projects/' + encodeURIComponent(id));
      for (const id of workspaceIds) await ctx.delete(base + '/api/v1/workspaces/' + encodeURIComponent(id));
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('all-projects switcher lists the shared folder once although two workspace entries point at it, and each project once', async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    if (workspaceCreateNote) testInfo.annotations.push({ type: 'fixture', description: workspaceCreateNote });

    await bootIde(page, workspaceIds[2], P_ALPHA.id);
    // The daemon really holds both entries for the shared folder.
    const { ctx, base } = await apiCtx();
    const all = (await (await ctx.get(base + '/api/v1/workspaces')).json()) as { id: string; root_path: string }[];
    await ctx.dispose();
    const mine = all.filter((w) => workspaceIds.includes(w.id));
    expect(mine).toHaveLength(3);
    expect(mine.filter((w) => w.root_path.replace(/\/+$/, '') === sharedSvc)).toHaveLength(2);

    await page.getByTestId('ide-target-switcher').click();
    const wsRows = page.getByTestId('ide-workspace-option').filter({ hasText: baseDir });
    await expect(wsRows).toHaveCount(2, { timeout: 15_000 });
    await expect(wsRows.filter({ hasText: sharedSvc })).toHaveCount(1);
    await expect(wsRows.filter({ hasText: gammaTool })).toHaveCount(1);
    // Exactly one of the two shared entries survives; the duplicate is not listed.
    const sharedNames = await wsRows.filter({ hasText: sharedSvc }).textContent();
    const shownShared = WS_NAMES.slice(0, 2).filter((n) => sharedNames?.includes(n));
    expect(shownShared).toHaveLength(1);

    const projRows = page.getByTestId('ide-named-project-option').filter({ hasText: TAG });
    await expect(projRows).toHaveCount(3);
    for (const p of [P_SHARED, P_ALPHA, P_GAMMA]) {
      await expect(projRows.filter({ hasText: p.name })).toHaveCount(1);
    }
    await page.screenshot({ path: testInfo.outputPath('sec3205-all-scope-dedup.png') });
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('Retry after one child scan fails starts only that child; the other projects keep their saved results', async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const starts: Record<string, number> = { [P_SHARED.id]: 0, [P_ALPHA.id]: 0, [P_GAMMA.id]: 0 };
    const otherWrites: string[] = [];
    const startBodies: string[] = [];
    page.on('request', (req) => {
      const pid = projectOf(req.url());
      if (!pid || req.method() === 'GET') return;
      if (isScanStart(req)) {
        starts[pid] = (starts[pid] ?? 0) + 1;
        startBodies.push(pid + ' ' + (req.postData() ?? ''));
      } else {
        otherWrites.push(req.method() + ' ' + req.url());
      }
    });

    const alphaScan = summary('scan-3205-alpha', '2026-12-14T08:00:00Z', [alphaWeb], 1);
    const alphaDetail = detailOf(alphaScan, [finding('alpha1', alphaWeb, 'Alpha web synthetic finding')]);
    const gammaScan = summary('scan-3205-gamma', '2026-12-14T08:01:00Z', [gammaTool], 1);
    const gammaDetail = detailOf(gammaScan, [finding('gamma1', gammaTool, 'Gamma tool synthetic finding')]);
    const failedScan = summary('scan-3205-shared-failed', '2026-12-14T08:02:00Z', [sharedSvc], 0, 'failed',
      'Synthetic child failure: scanner exited before writing a report');
    const failedDetail = detailOf(failedScan, []);
    const retryScan = summary('scan-3205-shared-retry', '2026-12-14T08:10:00Z', [sharedSvc], 1);
    const retryDetail = detailOf(retryScan, [finding('shared1', sharedSvc, 'Shared svc synthetic finding')]);
    let sharedRetried = false;

    const mock = (pid: string, roots: string[], read: () => { scans: SecurityScanSummary[]; latest: SecurityScanDetail }, byId: Record<string, SecurityScanDetail>) =>
      page.route('**/api/v1/ide/projects/' + encodeURIComponent(pid) + '/security**', async (route) => {
        const req = route.request();
        const url = req.url();
        if (req.method() !== 'GET') {
          if (pid === P_SHARED.id && isScanStart(req)) {
            sharedRetried = true;
            await route.fulfill({ json: { id: retryScan.id } });
          } else {
            await route.abort();
          }
          return;
        }
        if (url.includes('/dast')) {
          await route.fulfill({ json: { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } } });
          return;
        }
        for (const [id, d] of Object.entries(byId)) {
          if (url.includes('/scans/' + id)) { await route.fulfill({ json: d }); return; }
        }
        const state = read();
        await route.fulfill({ json: overview(roots, state.scans, state.latest) });
      });

    await mock(P_ALPHA.id, [alphaWeb], () => ({ scans: [alphaScan], latest: alphaDetail }), { [alphaScan.id]: alphaDetail });
    await mock(P_GAMMA.id, [gammaTool], () => ({ scans: [gammaScan], latest: gammaDetail }), { [gammaScan.id]: gammaDetail });
    await mock(P_SHARED.id, [sharedSvc],
      () => (sharedRetried ? { scans: [retryScan, failedScan], latest: retryDetail } : { scans: [failedScan], latest: failedDetail }),
      { [failedScan.id]: failedDetail, [retryScan.id]: retryDetail });

    await bootIde(page, workspaceIds[2], P_SHARED.id);

    // Siblings first: both carry a completed saved report.
    await openSecurity(page, P_ALPHA.name);
    let panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('Alpha web synthetic finding', { timeout: 15_000 });
    await expect(panel).not.toContainText('Scan failed');
    await openSecurity(page, P_GAMMA.name);
    panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('Gamma tool synthetic finding', { timeout: 15_000 });

    // The failed child.
    await openSecurity(page, P_SHARED.name);
    panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('Scan failed', { timeout: 15_000 });
    await expect(panel).toContainText('Synthetic child failure: scanner exited before writing a report');
    await page.screenshot({ path: testInfo.outputPath('sec3205-failed-child-before-retry.png') });
    expect(starts).toEqual({ [P_SHARED.id]: 0, [P_ALPHA.id]: 0, [P_GAMMA.id]: 0 });

    await page.getByRole('button', { name: 'Scan now' }).click();
    await expect.poll(() => starts[P_SHARED.id]).toBe(1);
    await expect(panel).toContainText('Shared svc synthetic finding', { timeout: 15_000 });
    await expect(panel).not.toContainText('Synthetic child failure');
    await page.screenshot({ path: testInfo.outputPath('sec3205-after-targeted-retry.png') });

    // The siblings still show their original results and were never started.
    await openSecurity(page, P_ALPHA.name);
    await expect(page.getByTestId('ide-security-page')).toContainText('Alpha web synthetic finding', { timeout: 15_000 });
    await openSecurity(page, P_GAMMA.name);
    await expect(page.getByTestId('ide-security-page')).toContainText('Gamma tool synthetic finding', { timeout: 15_000 });

    expect(starts, startBodies.join('\n')).toEqual({ [P_SHARED.id]: 1, [P_ALPHA.id]: 0, [P_GAMMA.id]: 0 });
    // Entire-project retry: no root subset in the body.
    expect(startBodies).toHaveLength(1);
    expect(startBodies[0]).not.toContain('roots');
    expect(otherWrites).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('workspace rollup helper counts a project shared by two workspace entries once and targets only the failed child', async () => {
    // Test the pure aggregation directly. A production preview has no /src/ route.
    const r = { sharedSvc, alphaWeb, gammaTool };
    const id = { shared: P_SHARED.id, alpha: P_ALPHA.id, gamma: P_GAMMA.id };
    const ws = WS_NAMES;
    const rollup = reconcileWorkspaceRollup([
      { projectId: id.shared, projectName: 'shared', views: [ws[0]], roots: [r.sharedSvc], scanId: 'f', status: 'failed', openCount: 0, error: 'boom' },
      { projectId: id.shared, projectName: 'shared', views: [ws[1]], roots: [r.sharedSvc + '/'], scanId: 'f', status: 'failed', openCount: 0, error: 'boom' },
      { projectId: id.alpha, projectName: 'alpha', views: [ws[2]], roots: [r.alphaWeb], scanId: 'a', status: 'completed', openCount: 1 },
      { projectId: id.gamma, projectName: 'gamma', views: [ws[2]], roots: [r.gammaTool], scanId: 'g', status: 'completed', openCount: 1 },
    ]);
    expect(rollup.totalProjects).toBe(3);
    expect(new Set(rollup.projects.map(p => p.projectId)).size).toBe(3);
    const shared = rollup.projects.find(p => p.projectId === id.shared);
    expect(shared?.views).toEqual([...WS_NAMES.slice(0, 2)].sort());
    expect(shared?.canonicalRoots).toEqual([sharedSvc]);
    expect(rollup.retryTargetProjectIds).toEqual([P_SHARED.id]);
    expect(rollup).toMatchObject({ failed: 1, completed: 2, overallStatus: 'partial' });
  });
});
