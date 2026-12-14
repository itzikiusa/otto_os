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
  SecurityScanSummary,
  SecuritySeverity,
} from '../src/lib/api/types';
import { apiCtx } from './seed';
import { taskTheme } from './task-evidence';

// SEC2-216: multi-root project switch A -> B -> A -> B -> A. Both projects have
// a root named "api"; project A has two, plus "web", which its settings exclude
// and its latest saved report left out. Offline: every /security call for
// either project is answered from the saved synthetic reports below (no scans,
// no engines, no writes). Only the two projects and a workspace are real so the
// IDE can open them.

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const TAG = Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
const PA = { id: 'sec2-216a-' + TAG, name: 'SEC2-216 Alpha ' + TAG };
const PB = { id: 'sec2-216b-' + TAG, name: 'SEC2-216 Bravo ' + TAG };
const SHOTS = process.env.SEC2_216_SHOTS ?? '';

const sorted = (xs: readonly string[]) => [...xs].sort();
const escapeRe = (s: string) => s.replace(/[.*+?^$\{}()|[\]\\]/g, '\\$&');

interface Saved { summary: SecurityScanSummary; findings: SecurityFinding[] }

function finding(project: string, root: string, i: number, severity: SecuritySeverity): SecurityFinding {
  return {
    fingerprint: project + '-' + i + '-' + root.split('/').slice(-2).join('-'),
    engine: 'trivy', check: 'vulnerability', severity, relevance: 'applicable',
    root, path: 'go.mod', line: 3, rule: 'CVE-2099-216' + i, title: 'Synthetic finding ' + project + ' ' + i,
    description: 'Saved fixture finding.', fix: 'Upgrade.', package_name: 'fixture-' + project + '-' + i,
    installed_version: '1.0.0', fixed_version: '1.0.1',
  };
}

function saved(id: string, at: string, roots: string[], version: string, findings: SecurityFinding[]): Saved {
  return {
    findings,
    summary: {
      id, status: 'completed', trigger: 'manual', created_at: at, started_at: at, finished_at: at,
      count: findings.length, truncated: false, engine: null, metrics: null, error: null, skipped: [],
      scanned_roots: roots, progress: null,
      engines: [{ name: 'trivy', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 5, peak_rss_bytes: 1 << 20 },
        version: { version, updated_at: at, checked_at: at } }],
    },
  };
}

function detailOf(run: Saved): SecurityScanDetail {
  return {
    scan: run.summary, findings: run.findings, truncated: false,
    annotations: { suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] },
  };
}

function sarifRoots(doc: { runs: { originalUriBaseIds?: Record<string, { uri: string }> }[] }): string[] {
  return Object.values(doc.runs[0].originalUriBaseIds ?? {}).map(b => b.uri.replace(/^file:\/\//, '').replace(/\/$/, ''));
}

interface Fixture { id: string; roots: string[]; excluded: string[]; reports: Saved[] }

test.describe('SEC2-216 multi-root saved-report state across project switches', () => {
  let baseDir = '';
  let A1 = ''; let A2 = ''; let AW = ''; let B1 = ''; let B2 = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec2-216-')));
    A1 = join(baseDir, 'alpha', 'svc-one', 'api');   // same display name as A2 and B1
    A2 = join(baseDir, 'alpha', 'svc-two', 'api');
    AW = join(baseDir, 'alpha', 'web');               // excluded in A's settings
    B1 = join(baseDir, 'bravo', 'gateway', 'api');
    B2 = join(baseDir, 'bravo', 'worker');
    for (const dir of [A1, A2, AW, B1, B2]) {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }
    const { ctx, base } = await apiCtx();
    try {
      for (const [p, folders] of [[PA, [A1, A2, AW]], [PB, [B1, B2]]] as const) {
        const res = await ctx.post(base + '/api/v1/ide/projects', {
          data: { id: p.id, name: p.name, primary_root: folders[0], folders, pinned: true },
        });
        expect(res.ok(), 'create project ' + p.id + ' ' + res.status()).toBe(true);
      }
    } finally { await ctx.dispose(); }
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const p of [PA, PB]) await ctx.delete(base + '/api/v1/ide/projects/' + encodeURIComponent(p.id));
      await ctx.dispose();
    } catch { /* best effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('switching A -> B -> A restores the selected saved report, root IDs, exclusion, counts and exports exactly, with nothing from B', async ({ page }, info) => {
    test.setTimeout(300_000);
    await taskTheme(page);
    const shotDir = SHOTS || info.outputPath('shots');
    mkdirSync(shotDir, { recursive: true });
    const errors: string[] = [];
    const writes: string[] = [];
    const external: string[] = [];
    const navigations: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    page.on('framenavigated', f => { if (f === page.mainFrame()) navigations.push(f.url()); });
    let loads = 0;
    page.on('load', () => { loads += 1; });
    page.on('request', (r: Request) => {
      const u = new URL(r.url());
      if (!/^https?:$|^wss?:$/.test(u.protocol)) return;
      if (u.hostname !== '127.0.0.1' && u.hostname !== 'localhost') external.push(r.method() + ' ' + r.url());
      if (!['GET', 'HEAD', 'OPTIONS'].includes(r.method())) writes.push(r.method() + ' ' + u.pathname);
    });

    const A: Fixture = {
      id: PA.id, roots: [A1, A2, AW], excluded: [AW],
      reports: [
        // Latest: "web" was excluded, so only the two "api" roots were scanned.
        saved('a-latest-' + TAG, '2026-12-10T09:00:00Z', [A1, A2], '0.60.0',
          [finding('a', A1, 1, 'high'), finding('a', A1, 2, 'high'), finding('a', A2, 3, 'medium')]),
        // Older: before the exclusion, all three roots.
        saved('a-older-' + TAG, '2026-12-01T09:00:00Z', [A1, A2, AW], '0.59.0',
          [finding('a', A1, 4, 'low'), finding('a', A2, 5, 'critical'), finding('a', AW, 6, 'medium'), finding('a', AW, 7, 'medium')]),
      ],
    };
    const B: Fixture = {
      id: PB.id, roots: [B1, B2], excluded: [],
      reports: [
        saved('b-latest-' + TAG, '2026-12-12T09:00:00Z', [B1, B2], '0.61.0',
          [finding('b', B1, 1, 'critical'), finding('b', B1, 2, 'critical'), finding('b', B1, 3, 'low'), finding('b', B2, 4, 'high')]),
        saved('b-older-' + TAG, '2026-12-02T09:00:00Z', [B1], '0.58.1', [finding('b', B1, 5, 'high')]),
      ],
    };

    // Every scan id each project's security API was asked about, to prove no cross-project lookups.
    const asked: Record<string, string[]> = { [A.id]: [], [B.id]: [] };
    const exportsAsked: string[] = [];
    for (const fx of [A, B]) {
      const sec = new RegExp('/api/v1/ide/projects/' + escapeRe(fx.id) + '/security(?:/([^?]+))?(?:\\?.*)?$');
      await page.route(sec, async route => {
        const req = route.request();
        const sub = sec.exec(new URL(req.url()).pathname)?.[1] ?? '';
        if (req.method() !== 'GET') return route.abort(); // counted by the request listener
        if (!sub) {
          const overview: ProjectScans = {
            settings: { checks: ['vulnerability'], excludes: [], include_tests: true, excluded_roots: fx.excluded, root_excludes: {}, parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
            schedule: null, engine: null, opengrep: null, nuclei: null,
            roots: fx.roots, scans: fx.reports.map(r => r.summary), baseline: null, latest_detail: null,
          };
          return route.fulfill({ json: overview });
        }
        const m = /^scans\/([^/]+)(?:\/(sarif|report|review-status))?$/.exec(sub);
        if (m) {
          const id = decodeURIComponent(m[1]);
          asked[fx.id].push(id);
          const run = fx.reports.find(r => r.summary.id === id);
          if (!run) return route.fulfill({ status: 404, json: { error: 'not found' } });
          if (!m[2]) return route.fulfill({ json: detailOf(run) });
          if (m[2] === 'sarif') {
            exportsAsked.push(fx.id + ' ' + id + ' sarif');
            const ids = run.summary.scanned_roots ?? [];
            return route.fulfill({ json: { version: '2.1.0', runs: [{
              tool: { driver: { name: 'fixture', version: '1.0.0' } },
              originalUriBaseIds: Object.fromEntries(ids.map((r, i) => ['ROOT_' + i, { uri: 'file://' + r + '/' }])),
              results: run.findings.map(f => ({ ruleId: f.rule, level: 'warning', message: { text: f.title },
                locations: [{ physicalLocation: { artifactLocation: { uri: f.path, uriBaseId: 'ROOT_' + ids.indexOf(f.root) }, region: { startLine: f.line } } }] })),
            }] } });
          }
          if (m[2] === 'report') {
            exportsAsked.push(fx.id + ' ' + id + ' report');
            return route.fulfill({ json: { scan_id: id, scanned_roots: run.summary.scanned_roots, total_findings: run.findings.length,
              findings: run.findings.map(f => ({ fingerprint: f.fingerprint, root: f.root })) } });
          }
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
    }

    // The dev server shares a checkout with other work; hold its HMR socket so an
    // unrelated edit can't reload the page and wipe the in-memory per-project state.
    const uiPort = new URL(process.env.OTTO_E2E_UI ?? info.project.use.baseURL ?? 'http://127.0.0.1:5173').port;
    await page.routeWebSocket(url => url.port === uiPort, () => { /* held open, nothing relayed */ });

    const { ctx, base } = await apiCtx();
    let workspaceId = '';
    try {
      const ws = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'SEC2-216 ws ' + TAG, root_path: baseDir } });
      expect(ws.ok(), 'create fixture workspace').toBe(true);
      workspaceId = ((await ws.json()) as { id: string }).id;
    } finally { await ctx.dispose(); }
    await page.addInitScript(([pid, wid]) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto.ide.agentOpen', '0');
      localStorage.setItem('otto.ide.activeProjectId.v1', pid);
    }, [PA.id, workspaceId]);

    const panel = page.getByTestId('ide-security-page');
    const switcher = page.getByTestId('ide-target-switcher');
    const reportSelect = panel.getByLabel('Report', { exact: true });
    const chips = panel.locator('.sec-repo-chips button');
    const groups = panel.getByTestId('security-finding-group');
    const repoLabels = new Map([[A1, 'svc-one/api'], [A2, 'svc-two/api'], [AW, 'web'], [B1, 'api'], [B2, 'worker']]);

    async function goTo(p: { id: string; name: string }, first: boolean) {
      if (first) {
        await page.goto('/#/ide');
      } else {
        await page.getByRole('button', { name: 'Back to IDE' }).click();
      }
      await expect(switcher).toBeVisible({ timeout: 60_000 });
      if (!(await expect(switcher).toContainText(p.name, { timeout: first ? 15_000 : 1_000 }).then(() => true, () => false))) {
        await switcher.click();
        await page.getByTestId('ide-named-project-option').filter({ hasText: p.name }).first().click();
      }
      await expect(switcher).toContainText(p.name, { timeout: 20_000 });
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(panel).toBeVisible({ timeout: 20_000 });
    }

    // Everything the page shows about the selected saved report and the project scope.
    async function snapshot() {
      const scope = panel.getByLabel('Scan scope');
      return {
        report: await reportSelect.inputValue(),
        reports: await reportSelect.locator('option').evaluateAll(els => els.map(el => (el as HTMLOptionElement).value)),
        chipIds: sorted(await chips.evaluateAll(els => els.map(el => el.getAttribute('title') ?? ''))),
        chipNames: sorted((await chips.allTextContents()).map(t => t.trim())),
        pressed: await chips.evaluateAll(els => els.filter(el => el.getAttribute('aria-pressed') === 'true').map(el => el.getAttribute('title'))),
        headline: ((await panel.locator('.sec-scope-summary strong').first().textContent()) ?? '').trim(),
        severities: (await panel.locator('.priorities button').allTextContents()).map(t => t.replace(/\s+/g, ' ').trim()),
        scanners: (await panel.locator('[aria-label="Filter by scanner"] button').allTextContents()).map(t => t.replace(/\s+/g, ' ').trim().split(' · ').slice(0, 3).join(' · ')),
        scopeValues: await scope.locator('option').evaluateAll(els => els.map(el => (el as HTMLOptionElement).value)),
        scopeLabels: (await scope.locator('option').allTextContents()).map(t => t.replace(/\s+/g, ' ').trim()),
      };
    }
    type Snap = Awaited<ReturnType<typeof snapshot>>;

    async function openOptions() {
      const details = panel.locator('details').filter({ has: page.locator('summary', { hasText: 'Scan options' }) }).first();
      if (!(await details.evaluate(el => (el as HTMLDetailsElement).open))) await details.locator('summary').first().click();
      await expect(panel.getByLabel('Scan scope')).toBeVisible();
    }

    async function expectReport(fx: Fixture, id: string, ids: string[], names: string[]) {
      await expect(reportSelect).toHaveValue(id, { timeout: 20_000 });
      await expect.poll(async () => sorted(await chips.evaluateAll(els => els.map(el => el.getAttribute('title') ?? ''))), { message: id + ' root ids' }).toEqual(sorted(ids));
      await expect.poll(async () => sorted((await chips.allTextContents()).map(t => t.trim())), { message: id + ' root names' }).toEqual(sorted(names));
      const rows = fx.reports.find(report => report.summary.id === id)!.findings;
      await expect(groups).toHaveCount(rows.length);
      for (const row of rows) {
        const byline = groups.filter({ hasText: row.rule }).locator('.byline');
        await expect(byline).toHaveText(`${row.rule} · ${repoLabels.get(row.root)} · go.mod:3`);
      }
      await openOptions();
      const snap = await snapshot();
      const own = new Set([...fx.roots, '__all__', '__custom__']);
      expect(snap.scopeValues.filter(v => !own.has(v)), id + ' scope options from another project').toEqual([]);
      return snap;
    }

    async function exportsOf(id: string) {
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      const sarifDl = page.waitForEvent('download');
      await page.getByRole('menuitem', { name: 'Export SARIF' }).click();
      const sarif = await sarifDl;
      const sarifIds = sorted(sarifRoots(JSON.parse(readFileSync((await sarif.path())!, 'utf8'))));
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      const jsonDl = page.waitForEvent('download');
      await page.getByRole('menuitem', { name: 'Export report (JSON)' }).click();
      const json = JSON.parse(readFileSync((await (await jsonDl).path())!, 'utf8')) as { scan_id: string; scanned_roots: string[]; total_findings: number; findings: { fingerprint: string; root: string }[] };
      return {
        sarifName: sarif.suggestedFilename(), sarifIds,
        scanId: json.scan_id, jsonRoots: sorted(json.scanned_roots), total: json.total_findings,
        fingerprints: sorted(json.findings.map(f => f.fingerprint)), findingRoots: sorted([...new Set(json.findings.map(f => f.root))]),
        expectedId: id,
      };
    }

    const bPaths = [B1, B2, join(baseDir, 'bravo')];
    const leaks = (snap: Snap) => JSON.stringify(snap).match(new RegExp(bPaths.map(escapeRe).join('|') + '|b-(?:latest|older)-|gateway|worker', 'g')) ?? [];

    const [aLatest, aOlder] = A.reports.map(r => r.summary.id);
    const [bLatest, bOlder] = B.reports.map(r => r.summary.id);
    const latestNames = ['svc-one/api (2)', 'svc-two/api (1)'];
    const olderNames = ['svc-one/api (1)', 'svc-two/api (1)', 'web (2)'];

    // 1. Project A opens on its latest saved report: the two "api" roots by ID, "web" left out.
    await goTo(PA, true);
    const a1 = await expectReport(A, aLatest, [A1, A2], latestNames);
    expect(a1.reports).toEqual([aLatest, aOlder]);
    expect(a1.headline).toBe('Scanned 2 of 3 repos');
    expect(a1.chipIds).not.toContain(AW);
    expect(a1.pressed).toEqual([]);
    expect(a1.scopeLabels[0]).toBe('Entire project (2 active repos · 1 excluded)');
    expect(a1.scopeLabels).toContain('Only web (excluded)');
    expect(a1.scanners).toEqual(['Trivy · 3 · 0.60.0']);
    expect(leaks(a1)).toEqual([]);
    const a1Export = await exportsOf(aLatest);
    expect(a1Export).toMatchObject({ sarifName: 'otto-security-' + aLatest + '.sarif', sarifIds: sorted([A1, A2]), scanId: aLatest, jsonRoots: sorted([A1, A2]), total: 3, findingRoots: sorted([A1, A2]) });
    await page.screenshot({ path: join(shotDir, info.project.name + '-1-alpha-latest.png') });

    // Filtering down to one row must not change which folder its label identifies.
    const filters = panel.getByTestId('security-filter-bar').getByRole('button', { name: /^Filters/ });
    const repository = panel.getByRole('combobox', { name: 'Repository', exact: true });
    await filters.click();
    await expect(repository.locator('option')).toHaveText(['All repos (2)', ...latestNames]);
    await repository.selectOption(A2);
    await filters.click();
    await expect(chips.filter({ hasText: 'svc-two/api' })).toHaveAttribute('aria-pressed', 'true');
    await expect(groups).toHaveCount(1);
    await expect(groups.locator('.byline')).toContainText('svc-two/api · go.mod:3');
    await expect(groups.locator('.sec-location .sec-repo-name')).toHaveText('svc-two/api');
    await expect(panel.getByRole('button', { name: 'Remove filter Repo: svc-two/api' })).toBeVisible();
    await page.screenshot({ path: join(shotDir, info.project.name + '-alpha-selected.png') });
    await filters.click();
    await expect(repository).toHaveValue(A2);
    await expect(repository.locator('option')).toHaveText(['All repos (2)', ...latestNames]);
    await filters.click();
    await panel.getByRole('button', { name: 'Remove filter Repo: svc-two/api' }).click();
    const grouping = panel.getByLabel('Group findings by');
    const initial = await grouping.inputValue();
    await grouping.selectOption('repo');
    await expect(groups.locator('.subject strong')).toHaveText(['svc-one/api', 'svc-two/api']);
    const firstApi = groups.filter({ hasText: 'svc-one/api' });
    await expect(firstApi.locator('.byline')).toHaveText('Found in svc-one/api (2 occurrences)');
    await firstApi.locator('.sec-row-toggle').click();
    await expect(firstApi).toContainText('2 occurrences · 1 recorded location');
    await expect(firstApi.locator('.sec-location .sec-repo-name')).toHaveText(['svc-one/api', 'svc-one/api']);
    await page.screenshot({ path: join(shotDir, info.project.name + '-alpha-grouped.png') });
    await grouping.selectOption(initial);
    await expect(groups).toHaveCount(3);

    // 2. Project B: its own report and its own lone "api"; pick the older report.
    await goTo(PB, false);
    const b1 = await expectReport(B, bLatest, [B1, B2], ['api (3)', 'worker (1)']);
    expect(b1.reports).toEqual([bLatest, bOlder]);
    expect(b1.scopeLabels[0]).toBe('Entire project (2 active repos)');
    await reportSelect.selectOption(bOlder);
    const b2 = await expectReport(B, bOlder, [B1], ['api (1)']);
    expect(b2.scanners).toEqual(['Trivy · 1 · 0.58.1']);
    expect(JSON.stringify(b2)).not.toMatch(new RegExp([A1, A2, AW].map(escapeRe).join('|') + '|a-(?:latest|older)-'));
    await page.screenshot({ path: join(shotDir, info.project.name + '-2-bravo-older.png') });

    // 3. Back to A: everything matches step 1 exactly, including the exports.
    await goTo(PA, false);
    const a2 = await expectReport(A, aLatest, [A1, A2], latestNames);
    expect(a2).toEqual(a1);
    expect(leaks(a2)).toEqual([]);
    expect(await exportsOf(aLatest)).toEqual(a1Export);
    await page.screenshot({ path: join(shotDir, info.project.name + '-3-alpha-latest-restored.png') });

    // 4. A non-default choice in A survives the same round trip, and B keeps its own.
    await reportSelect.selectOption(aOlder);
    const a3 = await expectReport(A, aOlder, [A1, A2, AW], olderNames);
    expect(a3.headline).toBe('Scanned all 3 repos');
    expect(a3.scanners).toEqual(['Trivy · 4 · 0.59.0']);
    const a3Export = await exportsOf(aOlder);
    expect(a3Export).toMatchObject({ sarifIds: sorted([A1, A2, AW]), scanId: aOlder, jsonRoots: sorted([A1, A2, AW]), total: 4 });
    await goTo(PB, false);
    const b3 = await expectReport(B, bOlder, [B1], ['api (1)']);
    expect(b3).toEqual(b2);
    await goTo(PA, false);
    const a4 = await expectReport(A, aOlder, [A1, A2, AW], olderNames);
    expect(a4).toEqual(a3);
    expect(leaks(a4)).toEqual([]);
    expect(await exportsOf(aOlder)).toEqual(a3Export);
    await page.screenshot({ path: join(shotDir, info.project.name + '-4-alpha-older-restored.png') });

    // Each project was only ever asked about its own saved reports.
    expect(asked[A.id].filter(id => id !== aLatest && id !== aOlder), 'A asked for foreign ids').toEqual([]);
    expect(asked[B.id].filter(id => id !== bLatest && id !== bOlder), 'B asked for foreign ids').toEqual([]);
    expect(sorted(exportsAsked)).toEqual(sorted([
      A.id + ' ' + aLatest + ' sarif', A.id + ' ' + aLatest + ' report', A.id + ' ' + aLatest + ' sarif', A.id + ' ' + aLatest + ' report',
      A.id + ' ' + aOlder + ' sarif', A.id + ' ' + aOlder + ' report', A.id + ' ' + aOlder + ' sarif', A.id + ' ' + aOlder + ' report',
    ]));
    await info.attach('writes', { body: writes.join('\n') || '(none)', contentType: 'text/plain' });
    expect(writes.filter(w => /\/security(?:\/|$)/.test(w)), 'security writes').toEqual([]);
    // The IDE shell's own background lookups go out as POSTs on every project
    // open (none touches security); anything else, or any PUT/PATCH/DELETE, fails.
    const shell = new RegExp('^POST /api/v1/(?:ide/(?:build-tools/model|fs/watch|gutter|lsp/symbols|deps/inspect)|workspaces/' + escapeRe(workspaceId) + '/repos/detect)$');
    expect(writes.filter(w => !shell.test(w)), 'page writes beyond the IDE shell lookups').toEqual([]);
    expect(external, 'external requests').toEqual([]);
    // One document load: the per-project state lived in memory the whole time (hash routes only).
    expect(loads, 'document loads; navigations: ' + navigations.join(' | ')).toBe(1);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
