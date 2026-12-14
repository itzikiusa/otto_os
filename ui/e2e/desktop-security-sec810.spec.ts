import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectEdgeSecurity,
  ProjectPassiveAudit,
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types/ide-security';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const stamp = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `proj-sec810-${stamp}`;
const PROJECT_NAME = `Offline Evidence Trace ${stamp}`;
const SCAN_ID = 'scan-offline-sec810';

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(
  page: Page,
  findings: SecurityFinding[],
  scannedRoots?: string[],
) {
  const roots = [alphaRoot, betaRoot];
  const now = '2026-12-01T10:00:00Z';
  const ver = { version: '1.0.0', updated_at: now, checked_at: now };
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:12Z',
    engine: ver,
    metrics: { wall_ms: 1200, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [
      { name: 'opengrep', version: ver, metrics: { wall_ms: 600, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 }, mode: 'full' },
      { name: 'govulncheck', version: { version: '1.1.4', updated_at: now, checked_at: now }, metrics: { wall_ms: 600, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 }, mode: 'full' },
    ],
    trigger: 'manual',
    skipped: [],
    scanned_roots: scannedRoots ?? roots,
  };

  const overview: ProjectScans = {
    settings: { checks: ['vulnerability', 'sast'], excludes: [], parallelism: 2, memory_mib: 1024, timeout_secs: 300, include_tests: true, excluded_roots: [], root_excludes: {} },
    engine: ver,
    opengrep: ver,
    nuclei: null,
    scans: [scanSummary],
    schedule: null,
    baseline: null,
    roots,
  };

  const detail: SecurityScanDetail = {
    scan: scanSummary,
    findings,
    annotations: { existing: [], baseline: [], suppressions: {}, in_progress: {} },
    finding_count: findings.length,
  };

  const passive: ProjectPassiveAudit = { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } };
  const edge: ProjectEdgeSecurity = { providers: [], supported: [] };

  const secRe = new RegExp(`/api/v1/ide/projects/${escapeRegExp(PROJECT_ID)}/security(?:/([^?]+))?(?:\\?.*)?$`);
  await page.route(secRe, async (route) => {
    const url = new URL(route.request().url());
    const sub = secRe.exec(url.pathname)?.[1] ?? '';
    if (!sub) return route.fulfill({ json: overview });
    if (sub === `scans/${SCAN_ID}`) return route.fulfill({ json: detail });
    if (sub === 'dast') return route.fulfill({ json: passive });
    if (sub === 'edge') return route.fulfill({ json: edge });
    return route.continue();
  });
}

async function openProjectSecurity(page: Page): Promise<void> {
  await page.goto('/#/ide');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 20_000 });
  const text = (await switcher.textContent()) ?? '';
  if (!text.includes(PROJECT_NAME)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first().click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('SEC8 & SEC10 offline source evidence and long cross-repository traces', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec810-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    mkdirSync(join(betaRoot, 'src'), { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(betaRoot, 'README.md'), '# beta-service\n');
    writeFileSync(join(alphaRoot, 'src', 'shared.ts'), 'export const alphaOnly = "ALPHA_SHARED_LINE_1";\nexport const step2 = 2;\n');
    writeFileSync(join(betaRoot, 'src', 'shared.ts'), 'export const betaOnly = "BETA_SHARED_LINE_1";\nexport const step2 = 2;\n');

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

  test('SEC8: separates file match, source location, complete flow, partial trace, reported call, no-call and producer/confidence metadata', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec8-file-match',
        engine: 'sarif',
        sarif_source: { name: 'StaticTool', version: '3.2' },
        check: 'sast',
        severity: 'medium',
        relevance: 'low_confidence',
        reachability: null,
        root: alphaRoot,
        path: 'src/shared.ts',
        line: null,
        rule: 'SEC8-FILE',
        title: 'File match without line or flow',
        description: 'Synthetic file-only match.',
        fix: '',
      },
      {
        fingerprint: 'sec8-source-loc',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        reachability: null,
        root: alphaRoot,
        path: 'src/shared.ts',
        line: 1,
        rule: 'SEC8-LOC',
        title: 'Source location without chain',
        description: 'Synthetic line match only.',
        fix: '',
      },
      {
        fingerprint: 'sec8-partial-flow',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: {
          state: 'flow_reported',
          truncated: true,
          steps: [
            { root_index: 0, path: 'src/shared.ts', line: 1, symbol: 'startSource' },
            { root_index: 0, path: 'src/shared.ts', line: 2, symbol: 'lastSuppliedHop' },
          ],
        },
        root: alphaRoot,
        path: 'src/shared.ts',
        line: 2,
        rule: 'SEC8-PARTIAL',
        title: 'Truncated flow with last supplied step',
        description: 'Synthetic partial flow.',
        fix: '',
      },
      {
        fingerprint: 'sec8-called',
        engine: 'govulncheck',
        check: 'vulnerability',
        severity: 'critical',
        relevance: 'applicable',
        reachability: { state: 'called', steps: [{ root_index: 0, path: 'src/shared.ts', line: 1, symbol: 'callEntry' }], truncated: false },
        root: alphaRoot,
        path: 'src/shared.ts',
        line: 1,
        rule: 'GO-2026-8001',
        title: 'Reported call path finding',
        description: 'Synthetic called finding.',
        fix: '',
      },
      {
        fingerprint: 'sec8-nocall',
        engine: 'govulncheck',
        check: 'vulnerability',
        severity: 'low',
        original_severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
        root: betaRoot,
        path: 'src/shared.ts',
        line: 1,
        rule: 'GO-2026-8002',
        title: 'No call in recorded scope',
        description: 'Synthetic uncalled build finding.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Show all', exact: true }).click();
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(5);

    // 1) Source location alone has NO invented chain
    const locRow = rows.filter({ hasText: 'Source location without chain' });
    await expect(locRow).toContainText('Source location');
    await expect(locRow).toContainText('No flow trace');
    await locRow.locator('.sec-row-toggle').click();
    await locRow.locator('.reach summary').click();
    await expect(locRow.locator('.reach ol')).toHaveCount(0);
    await expect(locRow.locator('.reach')).toContainText('gives no flow trace, so whether execution reaches this location is unknown.');

    // 2) File match with SARIF producer + Low confidence displayed independently
    const fileRow = rows.filter({ hasText: 'File match without line or flow' });
    await expect(fileRow).toContainText('Low confidence');
    await fileRow.locator('.sec-row-toggle').click();
    await expect(fileRow).toContainText('Imported from StaticTool 3.2');
    await expect(fileRow).toContainText('File match · No flow trace');

    // 3) Truncated flow identifies last supplied step and explains why evidence is partial
    const partialRow = rows.filter({ hasText: 'Truncated flow with last supplied step' });
    await expect(partialRow).toContainText('Flow reported');
    await expect(partialRow).toContainText('Partial trace');
    await partialRow.locator('.sec-row-toggle').click();
    await expect(partialRow.getByRole('region', { name: 'Review guidance' })).toContainText('The report provides part of a path. Missing steps leave the full connection uncertain.');
    await partialRow.locator('.reach summary').click();
    await expect(partialRow.locator('.reach ol li').last()).toContainText('lastSuppliedHop');

    // 4) No call in recorded scope displays original impact downgrade separately
    const noCallRow = rows.filter({ hasText: 'No call in recorded scope' });
    await expect(noCallRow).toContainText('from High');
    await noCallRow.locator('.sec-row-toggle').click();
    await expect(noCallRow.locator('.reach summary')).toContainText('High severity → Low priority');

    await taskEvidence(page, 'sec8-source-evidence', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC10: 60-step cross-repository trace preserves exact order and disables jumps for removed roots', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const removedRoot = join(baseDir, 'removed-gamma-service');
    const sixtySteps = Array.from({ length: 60 }, (_, idx) => {
      if (idx === 29) {
        return { root_index: 2, path: 'src/shared.ts', line: 1, symbol: 'removedRepoStep30 [if flagEnabled]' };
      }
      const inBeta = idx >= 30;
      return {
        root_index: inBeta ? 1 : 0,
        path: 'src/shared.ts',
        line: idx % 2 === 0 ? 1 : 2,
        symbol: `traceStep${String(idx + 1).padStart(2, '0')}${idx % 10 === 0 ? ' [conditional]' : ''}`,
      };
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec10-60-step',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: {
          state: 'flow_reported',
          truncated: false,
          steps: sixtySteps,
        },
        root: alphaRoot,
        path: 'src/shared.ts',
        line: 1,
        rule: 'SEC10-LONG-TRACE',
        title: 'Sixty-step cross-repository trace',
        description: 'Synthetic 60-step trace with conditional and removed-root hops.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings, [alphaRoot, betaRoot, removedRoot]);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('1 cross-repository trace');

    const group = panel.getByTestId('security-finding-group');
    await expect(group).toHaveCount(1);
    const reach = group.locator('.reach');
    await expect(reach.locator('summary')).toContainText('60 steps');
    await reach.locator('summary').click();

    const items = reach.locator('ol li');
    await expect(items).toHaveCount(60);
    await expect(items.nth(0)).toContainText('traceStep01 [conditional]');
    await expect(items.nth(29)).toContainText('removedRepoStep30 [if flagEnabled]');
    await expect(items.nth(59)).toContainText('traceStep60');

    // Step 30 belongs to removedRoot (root_index: 2) -> MUST render as non-clickable <code>, never a jump button!
    await expect(items.nth(29).locator('button')).toHaveCount(0);
    await expect(items.nth(29).locator('code')).toBeVisible();

    await taskEvidence(page, 'sec10-60-step-trace', true);

    // Clicking valid beta-service step 31 opens beta-service/src/shared.ts (NOT alpha-service/src/shared.ts)
    await items.nth(30).locator('button').click();
    await expect(panel).toBeHidden({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'BETA_SHARED_LINE_1' }).first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'ALPHA_SHARED_LINE_1' })).toHaveCount(0);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
