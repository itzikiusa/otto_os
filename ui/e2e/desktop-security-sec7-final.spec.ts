import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `sec7-final-${RUN_TAG}`;
const PROJECT_NAME = `SEC7 Inventory ${RUN_TAG}`;

function makeSettings(): ProjectScans['settings'] {
  return {
    checks: ['vulnerability', 'sast'],
    excludes: [],
    include_tests: true,
    excluded_roots: [],
    root_excludes: {},
    parallelism: 2,
    memory_mib: 1024,
    timeout_secs: 60,
  };
}

function makeDetail(summary: SecurityScanSummary, findings: SecurityFinding[]): SecurityScanDetail {
  return {
    scan: summary,
    findings,
    truncated: false,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: {},
      outcomes: {},
      existing: [],
      baseline: [],
    },
  };
}

async function openProjectSecurity(page: Page, root: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `Fixture ws ${PROJECT_ID.slice(-6)}`, root_path: root },
    });
    expect(created.ok(), 'create fixture workspace').toBe(true);
    workspaceId = ((await created.json()) as { id: string }).id;
  } finally {
    await ctx.dispose();
  }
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
  const secBtn = page.getByRole('button', { name: 'Security', exact: true });
  await expect(secBtn).toBeVisible({ timeout: 20_000 });
  await secBtn.click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('SEC7 final offline multi-ecosystem inventory completeness and omitted repository protection', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';
  let betaRoot = '';
  let omittedRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec7f-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    omittedRoot = join(baseDir, 'omitted-service');
    for (const dir of [alphaRoot, betaRoot]) {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
      writeFileSync(join(dir, 'package.json'), '{"name":"sample","version":"1.0.0"}\n');
    }

    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_ID,
        name: PROJECT_NAME,
        primary_root: alphaRoot,
        folders: [alphaRoot, betaRoot],
        pinned: true,
      },
    });
    expect(resp.ok(), `POST /api/v1/ide/projects failed: ${resp.status()}`).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}`);
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('SEC7: companion coverage JSON exposes per-ecosystem completeness, filters incomplete gaps, rejects mismatched/omitted repositories, and stays local', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const scanId = 'scan-sec7f-ecosystems';
    const ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const finding: SecurityFinding = {
      fingerprint: 'sec7f-go-1',
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'medium',
      relevance: 'applicable',
      root: alphaRoot,
      path: 'go.mod',
      line: 3,
      rule: 'CVE-2099-7001',
      title: 'Go module dependency finding',
      description: 'Synthetic Go SCA finding.',
      fix: 'Upgrade dep to 1.4.0.',
      package_name: 'sample-go-dep',
      installed_version: '1.3.0',
      fixed_version: '1.4.0',
    };

    const sum: SecurityScanSummary = {
      id: scanId,
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T08:00:00Z',
      started_at: '2026-12-14T08:00:00Z',
      finished_at: '2026-12-14T08:00:05Z',
      count: 1,
      truncated: false,
      engine: ver,
      metrics: null,
      error: null,
      skipped: [{ engine: 'trivy', failed: false, reason: 'Unparsed manifest in beta-service/requirements.txt' }],
      scanned_roots: [alphaRoot, betaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 150, peak_cpu_percent: 10, peak_rss_bytes: 48 * 1024 * 1024 }, version: ver },
      ],
    };
    const detail = makeDetail(sum, [finding]);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes(`/scans/${scanId}`)) {
        await route.fulfill({ json: detail });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: ver,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot, betaRoot],
        scans: [sum],
        baseline: null,
        latest_detail: detail,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('Partial coverage');
    await expect(panel).toContainText('Trivy skipped: Unparsed manifest in beta-service/requirements.txt');

    // Expand repository coverage section
    await panel.locator('.sec-scope-summary').click();
    const coverage = panel.getByTestId('saved-coverage');
    await expect(coverage).toBeVisible();
    await expect(coverage).toContainText('Per-language coverage is unrecorded.');

    // 1. Supply a rejected coverage file referencing an omitted/unknown repository -> rejected cleanly
    const badFile = coverage.locator('input[type="file"]');
    await badFile.setInputFiles({
      name: 'bad-coverage.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({
        version: 1,
        report: scanId,
        rows: [
          { repository: omittedRoot, language: 'Go', family: 'sca', producer: 'Trivy', version: '0.60.0', status: 'complete', findings: 0 },
        ],
      })),
    });
    await expect(coverage.locator('.error')).toBeVisible();

    // 2. Supply a valid multi-ecosystem coverage file with complete, partial, unavailable, and skipped states
    await badFile.setInputFiles({
      name: 'good-coverage.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({
        version: 1,
        report: scanId,
        rows: [
          { repository: alphaRoot, language: 'Go', family: 'sca', producer: 'Trivy', version: '0.60.0', status: 'complete', findings: 1 },
          { repository: betaRoot, language: 'Python', family: 'sca', producer: 'Trivy', version: '0.60.0', status: 'partial', findings: 0 },
          { repository: betaRoot, language: 'Java', family: 'sca', producer: 'Trivy', version: null, status: 'unavailable', findings: null },
          { repository: alphaRoot, language: 'TypeScript', family: 'sast', producer: 'Opengrep', version: '1.0.0', status: 'skipped', findings: null },
        ],
      })),
    });

    await expect(coverage).toContainText('From your file · 1 of 4 listed checks complete.');
    await expect(coverage).toContainText('alpha-service · Go · Dependencies (SCA)');
    await expect(coverage).toContainText('beta-service · Python · Dependencies (SCA)');
    await expect(coverage).toContainText('beta-service · Java · Dependencies (SCA)');
    await expect(coverage).toContainText('version unavailable');
    await expect(coverage).toContainText('Incomplete in this file (3)');

    await taskEvidence(page, 'sec7-final-ecosystem-inventory', true);

    // Keep partial, unavailable and skipped rows from the supplied file.
    await coverage.getByLabel('Incomplete in this file (3)').check();
    await expect(coverage.locator('ul li')).toHaveCount(3);
    await expect(coverage).not.toContainText('alpha-service · Go · Dependencies (SCA)');
    await expect(coverage).toContainText('beta-service · Java · Dependencies (SCA)');

    // Narrow 320px + RTL readability check on the companion inventory view
    await page.setViewportSize({ width: 320, height: 660 });
    await page.evaluate(() => { document.documentElement.dir = 'rtl'; });
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'sec7-final-320-rtl', false);

    // Both repositories are listed, but the file omits Python. The saved report still has a gap.
    await page.evaluate(() => { document.documentElement.dir = 'ltr'; });
    await page.setViewportSize({ width: 1280, height: 800 });
    await badFile.setInputFiles({
      name: 'listed-checks.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({
        version: 1,
        report: scanId,
        rows: [alphaRoot, betaRoot].map(repository => ({
          repository, language: 'Go', family: 'sca', producer: 'Trivy', version: '0.60.0',
          status: 'complete', findings: repository === alphaRoot ? 1 : 0,
        })),
      })),
    });
    await expect(coverage).toContainText('2 of 2 listed checks complete.');
    await coverage.getByRole('checkbox', { name: 'Incomplete in this file (0)', exact: true }).check();
    await expect(coverage.locator('li')).toHaveText('All checks listed in this file are complete. The saved report may still show gaps.');
    await expect(panel.locator('.sec-scope-summary')).toContainText('Partial coverage');
    await expect(panel.getByText('Trivy skipped: Unparsed manifest in beta-service/requirements.txt', { exact: true })).toBeVisible();

    // Clear restores default unrecorded notice with zero writes
    await coverage.getByRole('button', { name: 'Clear' }).click();
    await expect(coverage).toContainText('Per-language coverage is unrecorded.');

    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC7: replacing coverage warns about a missing check at equal totals until Clear or a report switch', async ({ page }) => {
    await taskTheme(page);
    const writes: string[] = [];
    const errors: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    const ver = { version: 'fixture', updated_at: '2026-12-01T10:00:00Z', checked_at: '2026-12-01T10:00:00Z' };
    const scans: SecurityScanSummary[] = ['current', 'older'].map((id, i) => {
      const at = `2026-12-0${2 - i}T12:00:00Z`;
      return {
        id, status: 'completed', trigger: 'manual', created_at: at, started_at: at, finished_at: at,
        count: 0, truncated: false, engine: ver, engines: [], metrics: null, error: null,
        skipped: [], scanned_roots: [alphaRoot],
      };
    });
    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async route => {
      const { pathname } = new URL(route.request().url());
      if (route.request().method() !== 'GET') {
        writes.push(pathname);
        return route.abort();
      }
      if (pathname.endsWith('/dast')) return route.fulfill({ json: { candidates: [], confirmed: null } });
      const scan = scans.find(row => pathname.endsWith('/scans/' + row.id));
      if (scan) return route.fulfill({ json: makeDetail(scan, []) });
      const overview: ProjectScans = {
        settings: makeSettings(), schedule: null, engine: ver, opengrep: null, nuclei: null, roots: [alphaRoot],
        scans, baseline: null, latest_detail: makeDetail(scans[0], []),
      };
      return route.fulfill({ json: overview });
    });
    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');
    const scope = panel.locator('summary.sec-scope-summary');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const coverage = panel.getByTestId('saved-coverage');
    const warning = coverage.getByTestId('coverage-omissions');
    const load = async (report: string, languages: string[]) => {
      const rows = languages.map(language => ({
        repository: alphaRoot, language, family: 'sca', producer: 'Fixture', version: '1', status: 'complete', findings: 0,
      }));
      await coverage.locator('input[type=file]').setInputFiles({
        name: 'coverage.json', mimeType: 'application/json',
        buffer: Buffer.from(JSON.stringify({ version: 1, report, rows })),
      });
      await expect(coverage.locator('li').first()).toContainText(languages[0]);
    };

    await scope.click();
    await load('current', ['Go', 'Rust']);
    await load('current', ['Rust', 'Go']);
    await expect(warning).toHaveCount(0);
    await coverage.locator('input[type=file]').setInputFiles({
      name: 'invalid.json', mimeType: 'application/json', buffer: Buffer.from('{}'),
    });
    await expect(coverage.getByRole('status')).toContainText('The previous file is still shown.');
    await expect(coverage.locator('li').first()).toContainText('Rust');
    await load('current', ['Java', 'Go']);
    await expect(coverage.locator('.error')).toHaveCount(0);
    await expect(coverage).toContainText('2 of 2 listed checks complete.');
    await expect(warning).toContainText('This file omits 1 check from the previous file for this report.');
    await expect(warning).toContainText('alpha-service · Rust · Dependencies (SCA) · Fixture');
    await expect(coverage.locator('ul')).not.toContainText('Rust');
    await expect(scope).not.toContainText('Partial coverage');
    await warning.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await taskEvidence(page, 'sec7-coverage-replacement', true);

    await coverage.getByRole('button', { name: 'Clear' }).click();
    await expect(warning).toHaveCount(0);
    await load('current', ['Go']);
    await expect(warning).toHaveCount(0);
    await load('current', ['Rust']);
    await expect(warning).toContainText('alpha-service · Go');
    for (const report of ['older', 'current']) {
      await picker.selectOption(report);
      if (!await coverage.isVisible()) await scope.click();
      await expect(coverage).toContainText('Per-language coverage is unrecorded.');
      await load(report, ['Java']);
      await expect(warning).toHaveCount(0);
    }
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
  });

  const equalTotalsVariants = [
    {
      key: 'dependency-only',
      title: 'declared module (dependency_only)',
      reachability: { state: 'dependency_only' as const, steps: [], truncated: false },
      badge: 'Dependency only',
      label: 'Package use unknown',
      explanation:
        'This report doesn’t establish whether the application uses the affected package or calls the reported function.',
    },
    {
      key: 'no-call-evidence',
      title: 'absent usage metadata (null reachability)',
      reachability: null,
      badge: 'Package and version',
      label: 'No call evidence',
      explanation: 'It gives no evidence about calls from this application.',
    },
  ] as const;

  for (const variant of equalTotalsVariants) {
    test(`SEC7: equal totals with missing workspace manifest keep saved gap visible and make no runtime-use claim (${variant.title})`, async ({ page }) => {
      await taskTheme(page);
      const errors: string[] = [];
      const writes: string[] = [];
      const reportReads: string[] = [];
      page.on('pageerror', (e) => errors.push(e.message));
      page.on('request', (req) => {
        if (req.url().includes('/security') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
      });

      const reason = 'Missing workspace manifest in Orchard/modules/palette/go.mod';
      const ver = { version: 'fixture', updated_at: '2026-12-01T10:00:00Z', checked_at: '2026-12-01T10:00:00Z' };
      const scans: SecurityScanSummary[] = (['current', 'previous'] as const).map((id, i) => {
        const at = `2026-12-0${2 - i}T12:00:00Z`;
        return {
          id,
          status: 'completed',
          trigger: 'manual',
          created_at: at,
          started_at: at,
          finished_at: at,
          count: 1,
          truncated: false,
          engine: ver,
          engines: [],
          metrics: null,
          error: null,
          skipped: i === 1 ? [{ engine: 'trivy', failed: false, reason }] : [],
          scanned_roots: [alphaRoot],
        };
      });

      const detailFor = (scan: SecurityScanSummary): SecurityScanDetail => {
        const note: SecurityFinding = {
          fingerprint: 'sec7-equal-totals-example',
          engine: 'trivy',
          check: 'vulnerability',
          severity: 'medium',
          relevance: 'applicable',
          root: alphaRoot,
          path: 'go.mod',
          line: 1,
          rule: 'Inventory',
          title: 'Saved module declaration',
          description: 'Supplied example inventory entry.',
          fix: '',
          package_name: 'example.invalid/paint',
          installed_version: 'v1.0.0',
          reachability: variant.reachability
            ? { state: variant.reachability.state, steps: [...variant.reachability.steps], truncated: variant.reachability.truncated }
            : null,
        };
        return { ...makeDetail(scan, [note]), finding_count: 1 };
      };
      expect(detailFor(scans[0]).findings).toEqual(detailFor(scans[1]).findings);

      const scopePath = `/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security`;
      await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
        const req = route.request();
        const u = new URL(req.url());
        if (req.method() !== 'GET') {
          writes.push(`${req.method()} ${u.pathname}`);
          await route.fulfill({ status: 405, json: { message: 'Fixture rejected a write' } });
          return;
        }
        const sub = u.pathname.slice(scopePath.length) || '/';
        reportReads.push(sub);
        if (sub === '/dast') {
          await route.fulfill({
            json: { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } },
          });
          return;
        }
        const scan = scans.find((x) => sub === `/scans/${x.id}`);
        if (scan) {
          await route.fulfill({ json: detailFor(scan) });
          return;
        }
        const overview: ProjectScans = {
          settings: makeSettings(),
          schedule: null,
          engine: ver,
          opengrep: null,
          nuclei: null,
          roots: [alphaRoot],
          scans,
          baseline: null,
          latest_detail: u.searchParams.has('include_latest_detail') ? detailFor(scans[0]) : null,
        };
        await route.fulfill({ json: overview });
      });

      await openProjectSecurity(page, alphaRoot);
      const panel = page.getByTestId('ide-security-page');
      const scope = panel.locator('summary.sec-scope-summary');
      const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
      const coverage = panel.getByTestId('saved-coverage');
      const notice = panel.getByText(`Trivy skipped: ${reason}`, { exact: true });
      const group = panel.getByTestId('security-finding-group');
      const declared = {
        repository: alphaRoot,
        language: 'Go',
        family: 'sca',
        producer: 'Fixture',
        version: '1',
        status: 'complete',
        findings: 1,
      };

      await expect(picker).toHaveValue('current');
      for (const [index, id] of (['current', 'previous', 'current'] as const).entries()) {
        const gap = id === 'previous';
        const back = index === 2;
        if (gap || back) await picker.selectOption(id);
        await expect(picker).toHaveValue(id);
        if (gap) {
          await expect(scope).toContainText('Partial coverage');
          await expect(notice).toBeVisible();
        } else {
          await expect(scope).not.toContainText('Partial coverage');
          await expect(notice).toHaveCount(0);
        }

        await expect(group).toHaveCount(1);
        await expect(group).toContainText('example.invalid/paint v1.0.0');
        await expect(group).toContainText(variant.badge);
        await expect(group).toContainText(variant.label);
        await expect(panel).toContainText('Reachability assessed for 0 of 1');
        await expect(group).not.toContainText(/\b(reachable|executed at runtime|used at runtime)\b/i);

        const toggle = group.locator('.sec-row-toggle');
        if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.click();
        await expect(group).toContainText(variant.explanation);

        if (!(await coverage.isVisible())) await scope.click();
        await expect(coverage).toContainText('Per-language coverage is unrecorded.');
        await coverage.locator('input[type="file"]').setInputFiles({
          name: 'coverage.json',
          mimeType: 'application/json',
          buffer: Buffer.from(JSON.stringify({ version: 1, report: id, rows: [declared] })),
        });
        await expect(coverage).toContainText('1 of 1 listed checks complete.');
        await expect(coverage).toContainText('Counts apply only to the checks in this file.');
        await expect(coverage).toContainText('Complete · 1 finding');
        await expect(coverage.locator('li')).toHaveCount(1);

        if (gap) {
          await coverage.getByLabel('Incomplete in this file (0)').check();
          const empty = coverage.locator('li');
          await expect(empty).toHaveText(
            'All checks listed in this file are complete. The saved report may still show gaps.',
          );
          await empty.evaluate((el) => el.scrollIntoView({ block: 'center' }));
          await expect(notice).toBeInViewport({ ratio: 0.99 });
          await expect(scope).toContainText('Partial coverage');
          await taskEvidence(page, `sec7-final-equal-totals-${variant.key}-gap`, true);
        }
      }

      expect(reportReads).toContain('/scans/previous');
      expect(reportReads).toContain('/scans/current');
      expect(writes).toEqual([]);
      expect(errors, errors.join('\n')).toEqual([]);
    });
  }
});
