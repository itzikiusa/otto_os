import { expect, test, type Locator, type Page, type Route } from '@playwright/test';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type {
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { apiCtx, tempDir } from './seed';
import { taskTheme } from './task-evidence';

// SEC18-204: saved-report histories that DISAGREE about where a report came
// from (scheduled scan / imported SARIF / manual scan) and when it was last
// refreshed. A delayed reply for one report, released after the person has
// switched to another, must never paint onto the newly selected report, and
// each report keeps its own source, date and history line. Local route
// fixtures only: no scans, no writes to the security API, no external hosts.

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `sec204-fresh-${RUN_TAG}`;
const PROJECT_NAME = `SEC204 Freshness ${RUN_TAG}`;

const A = 'sec204-sched-a';     // newest, scheduled, Trivy+Opengrep
const B = 'sec204-import-b';    // imported SARIF: no scanner runs recorded
const S = 'sec204-sched-prev';  // earlier scheduled run, same series as A
const C = 'sec204-manual-c';    // manual Trivy-only run with older scanner
const DD = 'sec204-manual-d';   // earlier manual run, same series as C

const AT = {
  [A]: '2026-12-14T09:00:00Z',
  [B]: '2026-12-10T15:30:00Z',
  [S]: '2026-12-01T09:00:00Z',
  [C]: '2026-11-20T11:00:00Z',
  [DD]: '2026-11-05T11:00:00Z',
  installed: '2026-12-14T08:00:00Z',
} as const;

const settings: ProjectScans['settings'] = {
  checks: ['vulnerability', 'sast', 'secret'],
  excludes: [],
  include_tests: true,
  excluded_roots: [],
  root_excludes: {},
  parallelism: 2,
  memory_mib: 1024,
  timeout_secs: 60,
};

const ver = (version: string, at: string) => ({ version, updated_at: at, checked_at: at });
const run = (name: string, version: string, at: string, wall: number) => ({
  name, mode: 'full' as const, version: ver(version, at),
  metrics: { wall_ms: wall, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
});

function summary(id: keyof typeof AT, trigger: 'manual' | 'scheduled', count: number, root: string,
  engines: SecurityScanSummary['engines']): SecurityScanSummary {
  return {
    id, status: 'completed', trigger, created_at: AT[id], started_at: AT[id], finished_at: AT[id],
    count, truncated: false, engine: engines[0]?.version ?? null, metrics: null, error: null,
    skipped: [], scanned_roots: [root], engines,
  };
}

function finding(id: string, n: number, root: string, engine: string): SecurityFinding {
  return {
    fingerprint: `${id}-${n}`, engine, check: 'vulnerability', severity: 'medium', relevance: 'applicable',
    root, path: 'go.mod', line: 3 + n, rule: `CVE-2099-20${n}`, title: `Stored ${id} advisory ${n}`,
    description: 'Synthetic stored advisory.', fix: '', package_name: `pkg-${n}`, installed_version: '1.0.0',
    ...(engine === 'sarif' ? { sarif_source: { run_index: 0, name: 'External SARIF tool', version: '4.2.0' } } : {}),
  };
}

function detail(scan: SecurityScanSummary, engine: string): SecurityScanDetail {
  return {
    scan,
    findings: Array.from({ length: scan.count }, (_, i) => finding(scan.id, i + 1, scan.scanned_roots![0], engine)),
    truncated: false,
    annotations: { suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] },
  };
}

type Hold = { seen: boolean; fulfilled: boolean; release?: () => void };

async function frames(page: Page) {
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
}

async function openDetails(details: Locator) {
  await expect(details).toBeVisible();
  if (!(await details.evaluate((el) => (el as HTMLDetailsElement).open))) await details.locator('summary').first().click();
  await expect.poll(() => details.evaluate((el) => (el as HTMLDetailsElement).open)).toBe(true);
}

test.describe('SEC18-204 saved-report freshness: delayed replies never paint onto a newly selected report', () => {
  test.describe.configure({ mode: 'serial' });

  let root = '';
  let workspaceId = '';
  let scans: SecurityScanSummary[] = [];
  let details: Record<string, SecurityScanDetail> = {};
  let overview: ProjectScans;

  test.beforeAll(async () => {
    root = join(realpathSync(tempDir('otto-e2e-sec204-')), 'alpha-service');
    mkdirSync(root, { recursive: true });
    writeFileSync(join(root, 'go.mod'), 'module example.invalid/alpha\n\ngo 1.23\n');

    const scanA = summary(A, 'scheduled', 3, root, [run('trivy', '0.60.0', AT.installed, 210), run('opengrep', '1.0.0', AT.installed, 95)]);
    const scanB = summary(B, 'manual', 2, root, []);
    const scanS = summary(S, 'scheduled', 5, root, [run('trivy', '0.58.0', '2026-11-30T08:00:00Z', 205), run('opengrep', '0.9.5', '2026-11-30T08:00:00Z', 90)]);
    const scanC = summary(C, 'manual', 1, root, [run('trivy', '0.54.0', '2026-11-01T08:00:00Z', 200)]);
    const scanD = summary(DD, 'manual', 4, root, [run('trivy', '  ', 'unavailable', 190)]);
    scans = [scanA, scanB, scanS, scanC, scanD];
    details = {
      [A]: detail(scanA, 'trivy'), [B]: detail(scanB, 'sarif'), [S]: detail(scanS, 'trivy'),
      [C]: detail(scanC, 'trivy'), [DD]: detail(scanD, 'trivy'),
    };
    overview = {
      settings, schedule: null, engine: ver('0.60.0', AT.installed), opengrep: ver('1.0.0', AT.installed), nuclei: null,
      roots: [root], scans, baseline: null, latest_detail: details[A],
    };

    const { ctx, base } = await apiCtx();
    try {
      const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
        data: { id: PROJECT_ID, name: PROJECT_NAME, primary_root: root, folders: [root], pinned: true },
      });
      expect(resp.ok(), `POST /api/v1/ide/projects failed: ${resp.status()}`).toBe(true);
      const ws = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: `Fixture ws ${RUN_TAG}`, root_path: root } });
      expect(ws.ok(), 'create fixture workspace').toBe(true);
      workspaceId = ((await ws.json()) as { id: string }).id;
    } finally {
      await ctx.dispose();
    }
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}`);
      if (workspaceId) await ctx.delete(`${base}/api/v1/workspaces/${encodeURIComponent(workspaceId)}`);
      await ctx.dispose();
    } catch { /* best-effort; the isolated daemon is torn down by global-teardown */ }
  });

  /** Routes the project's security API to the fixtures. A hold parks the next
   *  reply for one report's detail, or for the overview (the report history),
   *  until the test releases it. Everything else is guarded. */
  async function setup(page: Page) {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    const external: string[] = [];
    const detailGets: string[] = [];
    const holds: { detail?: { id: string } & Hold; overview?: Hold } = {};
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      const url = req.url();
      if (url.includes('/security') && req.method() !== 'GET') writes.push(`${req.method()} ${url}`);
      if (/^(https?|wss?):/.test(url) && !/^(https?|wss?):\/\/(127\.0\.0\.1|localhost)(:|\/)/.test(url)) external.push(url);
    });
    const park = async (hold: Hold, route: Route, json: unknown) => {
      hold.seen = true;
      await new Promise<void>((resolve) => { hold.release = resolve; });
      await route.fulfill({ json }).catch(() => {});
      hold.fulfilled = true;
    };
    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = new URL(route.request().url());
      if (url.pathname.includes('/dast')) return route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
      const scan = /\/scans\/([^/?]+)$/.exec(url.pathname)?.[1];
      if (scan && details[decodeURIComponent(scan)]) {
        const id = decodeURIComponent(scan);
        detailGets.push(id);
        const hold = holds.detail;
        if (hold && hold.id === id && !hold.seen) return park(hold, route, details[id]);
        return route.fulfill({ json: details[id] });
      }
      const hold = holds.overview;
      if (url.pathname.endsWith('/security') && hold && !hold.seen) return park(hold, route, overview);
      return route.fulfill({ json: overview });
    });

    await page.addInitScript(([pid, wid]) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto.ide.agentOpen', '0');
      localStorage.setItem('otto.ide.activeProjectId.v1', pid);
    }, [PROJECT_ID, workspaceId]);
    await page.goto('/#/ide');
    const switcher = page.getByTestId('ide-target-switcher');
    await expect(switcher).toBeVisible({ timeout: 25_000 });
    const adopted = await expect(switcher).toContainText(PROJECT_NAME, { timeout: 10_000 }).then(() => true, () => false);
    if (!adopted) {
      await switcher.click();
      const opt = page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first();
      await expect(opt).toBeVisible({ timeout: 15_000 });
      await opt.click();
    }
    await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });

    // The page formats dates with the browser's own locale; ask the browser.
    const keys = Object.keys(AT) as (keyof typeof AT)[];
    const shown = await page.evaluate((ds) => ds.map((d) => new Date(d).toLocaleString()), keys.map((k) => AT[k]));
    const when = Object.fromEntries(keys.map((k, i) => [k, shown[i]])) as Record<keyof typeof AT, string>;
    const label = {
      [A]: `${when[A]} · scheduled · 3 findings`,
      [B]: `${when[B]} · 2 findings`,
      [C]: `${when[C]} · 1 finding`,
    };
    return {
      panel, errors, writes, external, detailGets, holds, when, label,
      select: panel.getByLabel('Report', { exact: true }),
      summary: panel.getByTestId('security-scan-summary'),
      trend: panel.locator('details.sec-trend'),
      scope: panel.getByTestId('security-scan-summary').locator('details.sec-scope-details'),
    };
  }

  type View = Awaited<ReturnType<typeof setup>>;

  /** Report A: scheduled source, its own date and its own series history. */
  async function expectA(v: View) {
    await expect(v.select).toHaveValue(A);
    await expect(v.select).toHaveAttribute('title', v.label[A]);
    await expect(v.summary).not.toContainText('Imported report');
    await expect(v.panel.getByTestId('imported-report-identity-note')).toHaveCount(0);
    await openDetails(v.trend);
    await expect(v.trend).toContainText(`2 fewer reported findings compared with ${v.when[S]}.`);
    await expect(v.trend).toContainText(`${v.when[A]} · Selected`);
    await expect(v.trend).toContainText('Omitted 3 reports with different or incomplete scope.');
    await expect(v.trend).not.toContainText(v.when[DD]);
    await openDetails(v.scope);
    const versions = v.scope.getByRole('region', { name: 'Saved versions' });
    await expect(versions).toContainText('Saved versions · Scheduled');
    await expect(versions).toContainText('Rule package and advisory revisions unavailable.');
    await expect(versions).toContainText('Updated ');
    await expect(versions).toContainText('Checked ');
    await versions.screenshot({ path: test.info().outputPath('saved-versions-A.png') });
    await expect(v.scope).toContainText('0.60.0');
    await expect(v.scope).not.toContainText('0.54.0');
  }

  /** Report B: imported SARIF, no scanner runs, so no comparable history. */
  async function expectB(v: View) {
    await expect(v.select).toHaveValue(B);
    await expect(v.select).toHaveAttribute('title', v.label[B]);
    await expect(v.summary).toContainText('Imported report');
    await expect(v.panel.getByTestId('imported-report-identity-note')).toBeVisible();
    await openDetails(v.trend);
    await expect(v.trend).toContainText('No comparable history. The selected report lacks a repository list or scanner names.');
    await expect(v.trend).not.toContainText('Selected');
    await expect(v.trend).not.toContainText(v.when[DD]);
    await expect(v.trend).not.toContainText(v.when[S]);
    await openDetails(v.scope);
    const versions = v.scope.getByRole('region', { name: 'Saved versions' });
    await expect(versions).toContainText('Saved versions · Imported');
    await expect(versions).toContainText('Rule package and advisory revisions unavailable.');
    await expect(versions).toContainText('No scanner version recorded.');
    await versions.screenshot({ path: test.info().outputPath('saved-versions-B.png') });
    await expect(v.scope).toContainText('Scanner runs weren’t recorded.');
    await expect(v.scope).not.toContainText('0.54.0');
    await expect(v.scope).not.toContainText('0.60.0');
  }

  /** Report C: manual source, older recorded scanner, a different history. */
  async function expectC(v: View) {
    await expect(v.select).toHaveValue(C);
    await expect(v.select).toHaveAttribute('title', v.label[C]);
    await expect(v.summary).not.toContainText('Imported report');
    await openDetails(v.trend);
    await expect(v.trend).toContainText(`3 fewer reported findings compared with ${v.when[DD]}.`);
    await expect(v.trend).toContainText(`${v.when[C]} · Selected`);
    await expect(v.trend).not.toContainText(v.when[S]);
    await expect(v.trend).not.toContainText('Omitted');
    await openDetails(v.scope);
    const versions = v.scope.getByRole('region', { name: 'Saved versions' });
    await expect(versions).toContainText('Saved versions · Manual');
    await expect(versions).toContainText('Rule package and advisory revisions unavailable.');
    await expect(versions).toContainText('Updated ');
    await expect(versions).toContainText('Checked ');
    await versions.screenshot({ path: test.info().outputPath('saved-versions-C.png') });
    await expect(v.scope).toContainText('0.54.0');
    await expect(v.scope).not.toContainText('0.60.0');
  }

  test('missing historical version and times never borrow the installed version', async ({ page }) => {
    const v = await setup(page);
    await expectA(v);
    await v.select.selectOption(DD);
    await openDetails(v.scope);
    const versions = v.scope.getByRole('region', { name: 'Saved versions' });
    await expect(versions).toContainText('Version unavailable');
    await expect(versions).toContainText('Update time unavailable · Check time unavailable');
    await expect(versions).not.toContainText(/0\.60\.0|Invalid Date/);
    await versions.screenshot({ path: test.info().outputPath('missing-versions.png') });
    await v.select.selectOption(A);
    await expectA(v);
    await expect(versions).not.toContainText('time unavailable');
    expect(v.writes).toEqual([]);
    expect(v.external).toEqual([]);
    expect(v.errors).toEqual([]);
  });

  test('SEC18-204 delayed report detail: a held reply for the manual report never paints over the imported report selected after it', async ({ page }) => {
    const v = await setup(page);
    try {
      // Each saved report shows its own source, date and history; switching
      // shows the disagreement rather than merging the histories.
      await expectA(v);
      await v.select.selectOption(C);
      await expectC(v);
      await v.select.selectOption(B);
      await expectB(v);
      await v.select.selectOption(A);
      await expectA(v);

      // Hold C's reply, switch on to B, then let the stale C reply land.
      v.holds.detail = { id: C, seen: false, fulfilled: false };
      await v.select.selectOption(C);
      await expect.poll(() => v.holds.detail?.seen).toBe(true);
      await expect(v.select).toHaveValue(C);
      await expect(v.summary).toHaveCount(0);
      await v.select.selectOption(B);
      await expectB(v);
      const stale = page.waitForResponse((r) => r.url().includes(`/scans/${C}`));
      v.holds.detail.release?.();
      await stale;
      await expect.poll(() => v.holds.detail?.fulfilled).toBe(true);
      await frames(page);
      await expectB(v);
      await expect(v.trend).not.toContainText(v.when[C]);
      await page.screenshot({ path: test.info().outputPath('sec204-stale-manual-dropped-imported-shown.png') });
      await v.trend.screenshot({ path: test.info().outputPath('sec204-trend-imported-no-comparable-history.png') });

      expect(v.writes).toEqual([]);
      expect(v.external).toEqual([]);
      expect(v.errors, v.errors.join('\n')).toEqual([]);
    } finally {
      v.holds.detail?.release?.();
    }
  });

  test('SEC18-204 delayed report history: a held history reply for the scheduled report is dropped once the manual report is selected, and current scanner freshness stays separate from the report record', async ({ page }) => {
    const v = await setup(page);
    try {
      await expectA(v);
      await v.select.selectOption(B);
      await expectB(v);

      // Hold the history (overview) reply that selecting A starts, then
      // switch to C before it arrives.
      v.holds.overview = { seen: false, fulfilled: false };
      const before = v.detailGets.length;
      await v.select.selectOption(A);
      await expect.poll(() => v.holds.overview?.seen).toBe(true);
      await expect(v.summary).toHaveCount(0);
      await v.select.selectOption(C);
      await expect(v.select).toHaveValue(C);
      await expect(v.summary).toHaveCount(0);
      v.holds.overview.release?.();
      await expect.poll(() => v.holds.overview?.fulfilled).toBe(true);
      await expectC(v);
      await frames(page);
      await expectC(v);
      // The superseded selection never went on to read A's report.
      expect(v.detailGets.slice(before)).not.toContain(A);

      // Current scanner freshness (project level, refreshed today) and C's
      // recorded scanner disagree; both stay visible, neither replaces the other.
      await v.panel.getByText('Scan options').click();
      await expect(v.panel).toContainText(`Trivy 0.60.0 · updated ${v.when.installed}`);
      await expect(v.panel).toContainText(`Opengrep 1.0.0 · updated ${v.when.installed}`);
      await expect(v.scope).toContainText('0.54.0');
      await expect(v.scope).not.toContainText('0.60.0');
      await expect(v.select).toHaveAttribute('title', v.label[C]);
      await page.screenshot({ path: test.info().outputPath('sec204-held-history-dropped-manual-vs-installed.png') });
      await v.trend.screenshot({ path: test.info().outputPath('sec204-trend-manual-own-history.png') });

      expect(v.writes).toEqual([]);
      expect(v.external).toEqual([]);
      expect(v.errors, v.errors.join('\n')).toEqual([]);
    } finally {
      v.holds.overview?.release?.();
    }
  });
});
