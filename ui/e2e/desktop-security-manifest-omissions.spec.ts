import { expect, test, type Locator, type Page } from '@playwright/test';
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
import { taskTheme } from './task-evidence';

// SEC7-205. Saved synthetic reports that carry an expected-manifest list with
// resolution metadata. The UI has no field for that list today, so the silent
// case below pins ACTUAL behaviour: a manifest missing from results with no
// skipped note reads exactly like a complete report. Only an explicit skipped
// reason (or a companion coverage row) surfaces the gap. Read-only: every
// security request is a GET served from the fixtures below.

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 6);
const PROJECT_ID = 'sec7-205-' + RUN_TAG;
const PROJECT_NAME = 'SEC7 Manifests ' + RUN_TAG;

type Ecosystem = 'Go' | 'npm' | 'Python';
interface ExpectedManifest {
  ecosystem: Ecosystem;
  repository: 'alpha' | 'beta';
  path: string;
  resolution: { method: string; source: string };
}
// Synthetic manifest list. Not part of the API contract (no such field exists).
const EXPECTED: ExpectedManifest[] = [
  { ecosystem: 'Go', repository: 'alpha', path: 'go.mod', resolution: { method: 'module-graph', source: 'go.sum' } },
  { ecosystem: 'npm', repository: 'beta', path: 'package-lock.json', resolution: { method: 'lockfile', source: 'package-lock.json v3' } },
  { ecosystem: 'Python', repository: 'beta', path: 'requirements.txt', resolution: { method: 'pinned-requirements', source: 'requirements.txt ==pins' } },
];
const PKG: Record<Ecosystem, string> = { Go: 'example.invalid/gomodule', npm: 'example-npm-widget', Python: 'example-py-parser' };
const EXPLICIT_REASON = 'Missing manifest beta-service/requirements.txt (Python): file not found during inventory';

test.describe('SEC7-205 saved expected-manifest list vs per-ecosystem completeness', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';
  let betaRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec7-205-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(alphaRoot, { recursive: true });
    mkdirSync(betaRoot, { recursive: true });
    writeFileSync(join(alphaRoot, 'go.mod'), 'module example.invalid/alpha\n\ngo 1.23\n');
    writeFileSync(join(betaRoot, 'package.json'), '{"name":"beta","version":"1.0.0"}\n');
    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(base + '/api/v1/ide/projects', {
      data: { id: PROJECT_ID, name: PROJECT_NAME, primary_root: alphaRoot, folders: [alphaRoot, betaRoot], pinned: true },
    });
    expect(resp.ok(), 'POST /api/v1/ide/projects failed: ' + resp.status()).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(base + '/api/v1/ide/projects/' + encodeURIComponent(PROJECT_ID));
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  async function openProjectSecurity(page: Page): Promise<void> {
    const { ctx, base } = await apiCtx();
    let workspaceId = '';
    try {
      const created = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Fixture ws ' + RUN_TAG, root_path: alphaRoot } });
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
    const switcher = page.getByTestId('ide-target-switcher');
    // The shared dev server can fail a cold module import ("Importing a module
    // script failed") and leave a blank shell. Reload a bounded number of times.
    await page.goto('/#/ide');
    for (let attempt = 0; attempt < 3; attempt++) {
      if (await expect(switcher).toBeVisible({ timeout: 25_000 }).then(() => true, () => false)) break;
      await page.reload();
    }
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

  test('SEC7-205: silent manifest omission is indistinguishable from complete; explicit missing-file warning and companion rows are the only per-ecosystem gap signals', async ({ page }) => {
    test.setTimeout(180_000);
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    const reads: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security') && req.method() !== 'GET') writes.push(req.method() + ' ' + req.url());
    });

    const root = (r: 'alpha' | 'beta') => (r === 'alpha' ? alphaRoot : betaRoot);
    const ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const finding = (m: ExpectedManifest): SecurityFinding => ({
      fingerprint: 'sec7-205-' + m.ecosystem,
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'medium',
      relevance: 'applicable',
      root: root(m.repository),
      path: m.path,
      line: 1,
      rule: 'EXAMPLE-205-' + m.ecosystem.toUpperCase(),
      title: m.ecosystem + ' saved inventory entry',
      description: 'Synthetic ' + m.ecosystem + ' dependency record.',
      fix: 'Upgrade to 1.0.1.',
      package_name: PKG[m.ecosystem],
      installed_version: '1.0.0',
      fixed_version: '1.0.1',
    });
    // Each saved report carries the synthetic expected list + resolution metadata
    // and which manifests it says it included. The UI types have no such fields.
    const summary = (id: string, day: number, included: Ecosystem[], skipped: SecurityScanSummary['skipped']) => ({
      id,
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-0' + day + 'T08:00:00Z',
      started_at: '2026-12-0' + day + 'T08:00:00Z',
      finished_at: '2026-12-0' + day + 'T08:00:05Z',
      count: included.length,
      truncated: false,
      engine: ver,
      metrics: null,
      error: null,
      skipped,
      scanned_roots: [alphaRoot, betaRoot],
      engines: [{ name: 'trivy', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 5, peak_rss_bytes: 32 * 1024 * 1024 }, version: ver }],
      expected_manifests: EXPECTED.map(m => ({ ...m, repository: root(m.repository) })),
      included_manifests: EXPECTED.filter(m => included.includes(m.ecosystem)).map(m => ({ ...m, repository: root(m.repository) })),
    }) as SecurityScanSummary;
    const all: Ecosystem[] = ['Go', 'npm', 'Python'];
    const partialSet: Ecosystem[] = ['Go', 'npm'];
    const scans = {
      complete: summary('report-complete', 3, all, []),
      explicit: summary('report-explicit-missing', 2, partialSet, [{ engine: 'trivy', failed: false, reason: EXPLICIT_REASON }]),
      silent: summary('report-silent-omission', 1, partialSet, []),
    };
    const ordered = [scans.complete, scans.explicit, scans.silent];
    const detailOf = (s: SecurityScanSummary): SecurityScanDetail => {
      const included = (s as unknown as { included_manifests: { ecosystem: Ecosystem }[] }).included_manifests.map(m => m.ecosystem);
      return {
        scan: s,
        findings: EXPECTED.filter(m => included.includes(m.ecosystem)).map(finding),
        truncated: false,
        annotations: { suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] },
      };
    };
    // Silent and explicit reports carry the same findings; only "skipped" differs.
    expect(detailOf(scans.silent).findings).toEqual(detailOf(scans.explicit).findings);

    await page.route('**/api/v1/ide/projects/' + encodeURIComponent(PROJECT_ID) + '/security**', async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      if (req.method() !== 'GET') { await route.fulfill({ status: 405, json: { message: 'fixture is read-only' } }); return; }
      reads.push(url.pathname.split('/security')[1] || '/');
      if (url.pathname.endsWith('/dast')) { await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } }); return; }
      const hit = ordered.find(s => url.pathname.endsWith('/scans/' + s.id));
      if (hit) { await route.fulfill({ json: detailOf(hit) }); return; }
      const overview: ProjectScans = {
        settings: { checks: ['vulnerability'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {}, parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
        schedule: null, engine: ver, opengrep: null, nuclei: null,
        roots: [alphaRoot, betaRoot], scans: ordered, baseline: null, latest_detail: detailOf(scans.complete),
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const scope = panel.locator('summary.sec-scope-summary');
    const coverage = panel.getByTestId('saved-coverage');
    const groups = panel.getByTestId('security-finding-group');
    const explicitNote = panel.getByText('Trivy skipped: ' + EXPLICIT_REASON, { exact: true });
    const sca = panel.locator('.report-areas div').filter({ hasText: 'Dependencies (SCA)' });
    const repoChip = (name: string) => panel.locator('.sec-repo-chips button').filter({ hasText: name });

    async function select(id: string) {
      if ((await picker.inputValue()) !== id) await picker.selectOption(id);
      await expect(picker).toHaveValue(id);
      if (!(await coverage.isVisible())) await scope.click();
      await expect(coverage).toBeVisible();
      await expect(coverage).toContainText('Per-language coverage is unrecorded.');
    }
    async function ecosystemRows(present: Ecosystem[]) {
      for (const eco of all) {
        // Collapsed rows show title · repository · path:line (not the package name).
        const m = EXPECTED.find(x => x.ecosystem === eco)!;
        const g = groups.filter({ hasText: eco + ' saved inventory entry' }).filter({ hasText: m.path + ':1' });
        await expect(g, eco + ' finding group').toHaveCount(present.includes(eco) ? 1 : 0);
      }
      await expect(groups).toHaveCount(present.length);
    }
    async function loadCoverage(report: string, rows: object[]) {
      await coverage.locator('input[type=file]').setInputFiles({
        name: 'coverage.json', mimeType: 'application/json',
        // Extra manifest metadata rides along; the version 1 reader ignores it.
        buffer: Buffer.from(JSON.stringify({ version: 1, report, expected_manifests: EXPECTED, rows })),
      });
    }
    const row = (repo: string, language: Ecosystem, status: string, findings: number | null) => ({
      repository: repo, language, family: 'sca', producer: 'Trivy', version: status === 'unavailable' ? null : '0.60.0', status, findings,
      resolution: EXPECTED.find(m => m.ecosystem === language)!.resolution,
    });
    async function noManifestMetadataRendered(where: Locator) {
      for (const m of EXPECTED) {
        await expect(where).not.toContainText(m.resolution.method);
        await expect(where).not.toContainText(m.resolution.source);
      }
      // "Resolution" is the findings table's column header, so only match manifest wording.
      await expect(where).not.toContainText(/expected manifest|manifest list|included manifest/i);
    }
    const shot = async (name: string) => {
      await expectNoHorizontalOverflow(page);
      await page.screenshot({ path: test.info().outputPath(name + '.png'), animations: 'disabled' });
    };

    // (c) Complete report: all three ecosystems present, no gap signal.
    await select(scans.complete.id);
    await ecosystemRows(all);
    await expect(scope).not.toContainText('Partial coverage');
    await expect(explicitNote).toHaveCount(0);
    await expect(sca).toContainText('3');
    await expect(repoChip('alpha-service')).toContainText('(1)');
    await expect(repoChip('beta-service')).toContainText('(2)');
    await noManifestMetadataRendered(panel);
    // The inline repo preview is ordered by finding count, so compare the
    // headline and the sorted repository names, not the raw string.
    const scopeShape = async () => {
      const [head, names = ''] = ((await scope.textContent()) ?? '').replace(/\s+/g, ' ').trim().split(' · ');
      return { head, names: names.split(', ').sort() };
    };
    const completeScope = await scopeShape();
    expect(completeScope).toEqual({ head: 'Scanned all 2 repos', names: ['alpha-service', 'beta-service'] });
    await loadCoverage(scans.complete.id, [row(alphaRoot, 'Go', 'complete', 1), row(betaRoot, 'npm', 'complete', 1), row(betaRoot, 'Python', 'complete', 1)]);
    await expect(coverage).toContainText('From your file · 3 of 3 listed checks complete.');
    await expect(coverage).toContainText('beta-service · Python · Dependencies (SCA)');
    await expect(coverage.getByLabel('Incomplete in this file (0)')).toBeVisible();

    // (b) Explicit missing-file warning: Python gap is named and the heading says partial.
    await select(scans.explicit.id);
    await ecosystemRows(partialSet);
    await expect(scope).toContainText('Partial coverage');
    await expect(explicitNote).toBeVisible();
    await expect(sca).toContainText('2');
    await expect(repoChip('beta-service')).toContainText('(1)');
    await noManifestMetadataRendered(panel);
    await loadCoverage(scans.explicit.id, [row(alphaRoot, 'Go', 'complete', 1), row(betaRoot, 'npm', 'complete', 1), row(betaRoot, 'Python', 'skipped', null)]);
    await expect(coverage).toContainText('From your file · 2 of 3 listed checks complete.');
    await coverage.getByLabel('Incomplete in this file (1)').check();
    await expect(coverage.locator('li')).toHaveCount(1);
    await expect(coverage.locator('li')).toContainText('beta-service · Python · Dependencies (SCA)');
    await expect(coverage.locator('li')).toContainText('Skipped');
    await explicitNote.scrollIntoViewIfNeeded();
    await shot('explicit-missing-file-warning');

    // (a) Silent omission: the saved expected list names Python, results lack it,
    // and nothing is skipped. ACTUAL behaviour: no partial label, no Python
    // mention, scope heading identical to the complete report. This is the gap.
    await select(scans.silent.id);
    await ecosystemRows(partialSet);
    await expect(scope).not.toContainText('Partial coverage');
    await expect(explicitNote).toHaveCount(0);
    await expect(panel).not.toContainText('requirements.txt');
    await expect(panel).not.toContainText('Python');
    await expect(sca).toContainText('2');
    await expect(repoChip('beta-service')).toContainText('(1)');
    await noManifestMetadataRendered(panel);
    expect(await scopeShape(), 'silent omission heading equals complete heading').toEqual(completeScope);
    // A companion file that also omits the Python row is accepted (both
    // repositories are listed) and reads as fully complete for what it lists.
    await loadCoverage(scans.silent.id, [row(alphaRoot, 'Go', 'complete', 1), row(betaRoot, 'npm', 'complete', 1)]);
    await expect(coverage).toContainText('From your file · 2 of 2 listed checks complete.');
    await expect(coverage).not.toContainText('Python');
    await coverage.getByLabel('Incomplete in this file (0)').check();
    await expect(coverage.locator('li')).toHaveText('All checks listed in this file are complete. The saved report may still show gaps.');
    await noManifestMetadataRendered(coverage);
    await coverage.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await shot('silent-omission-reads-complete');

    // Re-selecting the explicit report still shows its warning (no stale state).
    await select(scans.explicit.id);
    await expect(explicitNote).toBeVisible();
    await expect(scope).toContainText('Partial coverage');

    // The newest (complete) report arrives inline as latest_detail; the two
    // older ones are fetched on selection.
    for (const s of [scans.explicit, scans.silent]) expect(reads, 'read ' + s.id).toContain('/scans/' + s.id);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
