import { expect, test, type Page, type Request } from '@playwright/test';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectEdgeSecurity,
  ProjectPassiveAudit,
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanProgress,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { apiCtx } from './seed';
import { taskTheme } from './task-evidence';

// SEC2-205: one set of root IDs (absolute folder paths) followed from the scan
// request through the queued view, live progress, saved history and the SARIF /
// JSON exports. Offline: every /security call for the fixture project is served
// from saved synthetic state below. No engine runs; only the project itself is
// real so the IDE can open it.

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const TAG = Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
const PROJECT_ID = 'sec2-205-' + TAG;
const PROJECT_NAME = 'SEC2-205 Roots ' + TAG;
const SHOTS = process.env.SEC2_205_SHOTS ?? '';

type Phase = 'queued' | 'running' | 'completed';
interface Run { summary: SecurityScanSummary; findings: SecurityFinding[]; phase: Phase }

const sorted = (xs: readonly string[]) => [...xs].sort();
const escapeRe = (s: string) => s.replace(/[.*+?^$\{}()|[\]\\]/g, '\\$&');

function finding(root: string, i: number): SecurityFinding {
  return {
    fingerprint: 'sec2-205-' + i + '-' + root.split('/').slice(-2).join('-'),
    engine: 'trivy', check: 'vulnerability', severity: 'medium', relevance: 'applicable',
    root, path: 'go.mod', line: 3, rule: 'CVE-2099-205' + i, title: 'Synthetic finding ' + i,
    description: 'Saved fixture finding.', fix: 'Upgrade.', package_name: 'fixture-' + i,
    installed_version: '1.0.0', fixed_version: '1.0.1',
  };
}

function progress(phase: Phase, roots: string[]): SecurityScanProgress | null {
  if (phase === 'completed') return null;
  const running = phase === 'running';
  return {
    stage: running ? 'scanning' : 'queued', message: '', total_steps: roots.length * 2,
    completed_steps: running ? 1 : 0, current_engine: running ? 'trivy' : null,
    current_root: running ? roots[0] : null, roots_total: roots.length, roots_completed: 0,
    findings_so_far: running ? 1 : 0,
    by_severity: { critical: 0, high: 0, medium: running ? 1 : 0, low: 0, unknown: 0 }, elapsed_ms: 1500,
  };
}

function summary(id: string, at: string, roots: string[], phase: Phase, count: number): SecurityScanSummary {
  const done = phase === 'completed';
  return {
    id, status: phase, trigger: 'manual', created_at: at, started_at: phase === 'queued' ? null : at,
    finished_at: done ? at : null, count: done ? count : 0, truncated: false, engine: null, metrics: null,
    error: null, skipped: [], scanned_roots: roots, progress: progress(phase, roots),
    engines: done ? [{ name: 'trivy', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 5, peak_rss_bytes: 1 << 20 },
      version: { version: '0.60.0', updated_at: at, checked_at: at } }] : [],
  };
}

function detailOf(run: Run): SecurityScanDetail {
  return {
    scan: run.summary,
    findings: run.phase === 'completed' ? run.findings : [],
    truncated: false,
    annotations: { suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] },
  };
}

// Root IDs exactly as a downloaded SARIF file names them.
function sarifRoots(doc: { runs: { originalUriBaseIds?: Record<string, { uri: string }> }[] }): string[] {
  return Object.values(doc.runs[0].originalUriBaseIds ?? {}).map(b => b.uri.replace(/^file:\/\//, '').replace(/\/$/, ''));
}

async function openSecurity(page: Page, root: string) {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const ws = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'SEC2-205 ws ' + TAG, root_path: root } });
    expect(ws.ok(), 'create fixture workspace').toBe(true);
    workspaceId = ((await ws.json()) as { id: string }).id;
  } finally { await ctx.dispose(); }
  await page.addInitScript(([pid, wid]) => {
    localStorage.setItem('otto_workspace', wid);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.activeProjectId.v1', pid);
  }, [PROJECT_ID, workspaceId]);
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 60_000 });
  if (!(await expect(switcher).toContainText(PROJECT_NAME, { timeout: 15_000 }).then(() => true, () => false))) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first().click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('SEC2-205 multi-root ID reconciliation across queue, progress, history and export', () => {
  let baseDir = '';
  let A = ''; let B = ''; let C = ''; let X = ''; let M = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec2-205-')));
    A = join(baseDir, 'svc-one', 'api');   // same display name as B
    B = join(baseDir, 'svc-two', 'api');
    C = join(baseDir, 'web');
    X = join(baseDir, 'sandbox');          // excluded in settings
    M = join(baseDir, 'archive', 'gone');  // only in a saved report; never created
    for (const dir of [A, B, C, X]) {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }
    const { ctx, base } = await apiCtx();
    const res = await ctx.post(base + '/api/v1/ide/projects', {
      data: { id: PROJECT_ID, name: PROJECT_NAME, primary_root: A, folders: [A, B, C, X], pinned: true },
    });
    expect(res.ok(), 'create project ' + res.status()).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(base + '/api/v1/ide/projects/' + encodeURIComponent(PROJECT_ID));
      await ctx.dispose();
    } catch { /* best effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('the same root IDs appear in the scan request, queued view, live progress, saved history and SARIF/JSON exports for one repo, a subset and all repos', async ({ page }, info) => {
    test.setTimeout(240_000);
    await taskTheme(page);
    const errors: string[] = [];
    const unexpectedWrites: string[] = [];
    const exportUrls: string[] = [];
    const navigations: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    // A dev-server reload mid-test would reset the unsaved scope choice; record it.
    page.on('framenavigated', f => { if (f === page.mainFrame()) navigations.push(new Date().toISOString() + ' ' + f.url()); });

    // Saved history before this session: one report whose roots include a
    // folder that is no longer in the project.
    const runs: Run[] = [{
      summary: summary('hist-prior', '2026-12-01T09:00:00Z', [A, B, M], 'completed', 3),
      findings: [finding(A, 1), finding(B, 2), finding(M, 3)], phase: 'completed',
    }];
    let seq = 0;
    const find = (id: string) => runs.find(r => r.summary.id === id);
    const setPhase = (run: Run, phase: Phase) => {
      run.phase = phase;
      run.summary = summary(run.summary.id, run.summary.created_at, run.summary.scanned_roots ?? [], phase, run.findings.length);
    };

    const sec = new RegExp('/api/v1/ide/projects/' + escapeRe(PROJECT_ID) + '/security(?:/([^?]+))?(?:\\?.*)?$');
    await page.route(sec, async route => {
      const req = route.request();
      const sub = sec.exec(new URL(req.url()).pathname)?.[1] ?? '';
      if (req.method() === 'POST' && sub === 'scans') {
        // A scope-less start means "all active roots", as the daemon defines it.
        const body = req.postData() ? (JSON.parse(req.postData()!) as { roots?: string[] }) : {};
        const roots = body.roots ?? [A, B, C];
        const id = 'run-' + (++seq) + '-' + TAG;
        const at = new Date(Date.UTC(2026, 11, 14, 10, seq)).toISOString();
        runs.unshift({ summary: summary(id, at, roots, 'queued', roots.length), findings: roots.map((r, i) => finding(r, 10 * seq + i)), phase: 'queued' });
        return route.fulfill({ json: { id } });
      }
      if (req.method() !== 'GET') { unexpectedWrites.push(req.method() + ' ' + sub); return route.abort(); }
      if (!sub) {
        const overview: ProjectScans = {
          settings: { checks: ['vulnerability'], excludes: [], include_tests: true, excluded_roots: [X], root_excludes: {}, parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
          schedule: null, engine: null, opengrep: null, nuclei: null,
          roots: [A, B, C, X], scans: runs.map(r => r.summary), baseline: null, latest_detail: null,
        };
        return route.fulfill({ json: overview });
      }
      const m = /^scans\/([^/]+)(?:\/(sarif|report|review-status))?$/.exec(sub);
      const run = m ? find(decodeURIComponent(m[1])) : undefined;
      if (m && run && !m[2]) return route.fulfill({ json: detailOf(run) });
      if (m && run && m[2] === 'sarif') {
        exportUrls.push(req.url());
        const ids = run.summary.scanned_roots ?? [];
        return route.fulfill({ json: { version: '2.1.0', runs: [{
          tool: { driver: { name: 'fixture', version: '1.0.0' } },
          originalUriBaseIds: Object.fromEntries(ids.map((r, i) => ['ROOT_' + i, { uri: 'file://' + r + '/' }])),
          results: run.findings.map(f => ({ ruleId: f.rule, level: 'warning', message: { text: f.title },
            locations: [{ physicalLocation: { artifactLocation: { uri: f.path, uriBaseId: 'ROOT_' + ids.indexOf(f.root) }, region: { startLine: f.line } } }] })),
        }] } });
      }
      if (m && run && m[2] === 'report') {
        exportUrls.push(req.url());
        return route.fulfill({ json: { scan_id: run.summary.id, scanned_roots: run.summary.scanned_roots, total_findings: run.findings.length,
          findings: run.findings.map(f => ({ fingerprint: f.fingerprint, root: f.root })) } });
      }
      if (sub === 'dast') {
        const passive: ProjectPassiveAudit = { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } };
        return route.fulfill({ json: passive });
      }
      if (sub === 'edge') {
        const edge: ProjectEdgeSecurity = { providers: [], supported: [] };
        return route.fulfill({ json: edge });
      }
      return route.continue();
    });

    // The dev server shares a checkout with other work in progress. Its HMR
    // socket is held open but never relayed, so a source edit elsewhere can't
    // hot-reload the page mid-scan and reset the unsaved scope choice. App
    // sockets (the daemon's port) are untouched.
    const uiPort = new URL(process.env.OTTO_E2E_UI ?? info.project.use.baseURL ?? 'http://127.0.0.1:5173').port;
    await page.routeWebSocket(url => url.port === uiPort, () => { /* held open, nothing relayed */ });

    await openSecurity(page, A);
    const panel = page.getByTestId('ide-security-page');
    const chips = panel.locator('.sec-repo-chips button');
    const chipIds = async () => sorted(await chips.evaluateAll(els => els.map(el => el.getAttribute('title') ?? '')));
    const chipNames = async () => sorted((await chips.allTextContents()).map(t => t.trim()));
    const reportSelect = panel.getByLabel('Report', { exact: true });

    // Saved history: the prior report keeps its own IDs, flags the missing root
    // and never borrows the excluded one.
    await expect(reportSelect).toHaveValue('hist-prior');
    await expect(panel).toContainText('Report covers 3 repos · 1 unavailable');
    await expect.poll(chipIds).toEqual(sorted([A, B, M]));
    await expect.poll(chipNames).toEqual(sorted(['svc-one/api (1)', 'svc-two/api (1)', 'gone (unavailable)']));

    async function openOptions() {
      const details = panel.locator('details').filter({ has: page.locator('summary', { hasText: 'Scan options' }) }).first();
      if (!(await details.evaluate(el => (el as HTMLDetailsElement).open))) await details.locator('summary').first().click();
      await expect(panel.getByLabel('Scan scope')).toBeVisible();
    }

    async function startAndFollow(label: string, choose: () => Promise<void>, expected: string[], posted: string[] | null) {
      await openOptions();
      await choose();
      const post = page.waitForRequest((r: Request) => r.method() === 'POST' && /\/security\/scans$/.test(new URL(r.url()).pathname));
      await page.getByRole('button', { name: 'Scan now' }).click();
      const body = (await post).postData();
      // The request carries exactly the chosen IDs (or none for "all").
      expect(body ? sorted((JSON.parse(body) as { roots: string[] }).roots) : null, label + ' request; navigations: ' + navigations.join(' | ')).toEqual(posted ? sorted(posted) : null);
      const run = runs[0];
      const id = run.summary.id;

      // Queued: the started report is selected and shows the same IDs.
      await expect(reportSelect).toHaveValue(id);
      const live = page.getByTestId('security-live-progress');
      await expect(live).toContainText('Waiting for the scan queue');
      await expect.poll(chipIds, { message: label + ' queued ids' }).toEqual(sorted(expected));

      // Running: progress counts the same roots and names the first one.
      setPhase(run, 'running');
      await expect(live).toContainText('Repos: 0 / ' + expected.length, { timeout: 15_000 });
      await expect(live).toContainText('Trivy · ' + run.summary.scanned_roots![0].split('/').pop());
      await expect.poll(chipIds, { message: label + ' running ids' }).toEqual(sorted(expected));
      if (SHOTS && label === 'subset') await page.screenshot({ path: join(SHOTS, info.project.name + '-subset-running.png') });

      // Completed: chips are the same IDs, one finding per root, excluded never appears.
      setPhase(run, 'completed');
      await expect(live).toBeHidden({ timeout: 15_000 });
      await expect.poll(chipIds, { message: label + ' completed ids' }).toEqual(sorted(expected));
      expect(await chipIds()).not.toContain(X);
      return id;
    }

    const subset = await startAndFollow('subset', async () => {
      await panel.getByLabel('Scan scope').selectOption('__custom__');
      await panel.locator('.sec-custom-scope').getByLabel('web', { exact: true }).uncheck();
      await expect(panel).toContainText('Choose repositories in this project (2 of 4 · 1 excluded)');
    }, [A, B], [A, B]);
    await expect.poll(chipNames).toEqual(['svc-one/api (1)', 'svc-two/api (1)']);

    const one = await startAndFollow('one repo', async () => {
      await panel.getByLabel('Scan scope').selectOption(B);
    }, [B], [B]);

    const all = await startAndFollow('all repos', async () => {
      await panel.getByLabel('Scan scope').selectOption('__all__');
    }, [A, B, C], null);
    await expect.poll(chipNames).toEqual(['svc-one/api (1)', 'svc-two/api (1)', 'web (1)']);

    // Saved history and exports: every report, picked from the Report menu,
    // still shows its own IDs, and both downloads carry the same set.
    const expectations: [string, string[]][] = [[subset, [A, B]], [one, [B]], [all, [A, B, C]], ['hist-prior', [A, B, M]]];
    const options = await reportSelect.locator('option').evaluateAll(els => els.map(el => (el as HTMLOptionElement).value));
    expect(options).toEqual([all, one, subset, 'hist-prior']);
    for (const [id, ids] of expectations) {
      await reportSelect.selectOption(id);
      await expect.poll(chipIds, { message: id + ' history ids' }).toEqual(sorted(ids));

      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      const sarifDl = page.waitForEvent('download');
      await page.getByRole('menuitem', { name: 'Export SARIF' }).click();
      const sarif = await sarifDl;
      expect(sarif.suggestedFilename()).toBe('otto-security-' + id + '.sarif');
      expect(sorted(sarifRoots(JSON.parse(readFileSync((await sarif.path())!, 'utf8'))))).toEqual(sorted(ids));

      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      const jsonDl = page.waitForEvent('download');
      await page.getByRole('menuitem', { name: 'Export report (JSON)' }).click();
      const json = JSON.parse(readFileSync((await (await jsonDl).path())!, 'utf8')) as { scan_id: string; scanned_roots: string[]; findings: { root: string }[] };
      expect(json.scan_id).toBe(id);
      expect(sorted(json.scanned_roots)).toEqual(sorted(ids));
      expect(sorted([...new Set(json.findings.map(f => f.root))])).toEqual(sorted(ids));
    }
    if (SHOTS) {
      await reportSelect.selectOption('hist-prior');
      await panel.locator('.sec-scope-summary').click();
      await page.screenshot({ path: join(SHOTS, info.project.name + '-history-prior.png') });
    }

    // Each export asked for the selected report only.
    for (const [id] of expectations) expect(exportUrls.filter(u => u.includes('/scans/' + id + '/')).length).toBe(2);
    expect(unexpectedWrites).toEqual([]);
    expect(errors, errors.join('\n') + ' navigations: ' + navigations.join(' | ')).toEqual([]);
  });
});
