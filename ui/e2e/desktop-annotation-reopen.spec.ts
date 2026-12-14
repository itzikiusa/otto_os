// R2-204: saved review labels reopen where they were recorded.
// Every label here is an ALREADY RECORDED annotation served as a fixture —
// the spec carries no matching logic of its own. It pins how the Security
// report re-attaches saved labels (Not relevant / False positive /
// In progress) to findings by fingerprint across: (1) a restart (reload and a
// brand-new page), (2) the project's roots listed in a different order,
// (3) a second synthetic project that must never show the first project's
// labels, and (4) a label whose finding moved (line shift, same content):
// shown once, at the new line. Every /api/v1 request is fulfilled in-page,
// so no write reaches the daemon and nothing leaves the machine.
import { expect, test, type Locator, type Page } from '@playwright/test';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const WORKSPACE = '01ARZ3NDEKTSV4RRFFQ69G5R24';
const LEDGER = 'r2204-ledger';
const HARBOR = 'r2204-harbor';
const ALPHA = '/synthetic/ledger/alpha-api';
const BETA = '/synthetic/ledger/beta-web';
const GAMMA = '/synthetic/harbor/gamma-svc';

const REASON_NR = 'Synthetic: query is parameterised upstream';
const REASON_FP = 'Synthetic: matched a test fixture only';
const REASON_MOVED = 'Synthetic: reviewed once, code unchanged';

const engineVer = { version: '1.90.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
const run = { name: 'opengrep', version: engineVer, metrics: { wall_ms: 300, peak_cpu_percent: 9, peak_rss_bytes: 16 * 1024 * 1024 }, mode: 'full' as const };

function finding(fingerprint: string, rule: string, title: string, root: string, path: string, line: number): SecurityFinding {
  return {
    fingerprint, engine: 'opengrep', check: 'sast', severity: 'high', relevance: 'applicable',
    root, path, line, end_line: line, rule, title,
    description: 'Synthetic saved finding: ' + title + '.',
    fix: 'Synthetic guidance for ' + rule + '.',
    package_name: null, installed_version: null, fixed_version: null,
  };
}

function summary(id: string, at: string, roots: string[], count: number): SecurityScanSummary {
  return {
    id, status: 'completed', trigger: 'manual', created_at: at, started_at: at, finished_at: at, count,
    truncated: false, engine: engineVer, metrics: run.metrics, error: null, skipped: [], scanned_roots: roots, engines: [run],
  };
}

type Annotations = SecurityScanDetail['annotations'];
const noLabels = (): Annotations => ({ suppressions: {}, false_positives: [], in_progress: {}, outcomes: {}, existing: [], baseline: [] });

// Ledger: the labelled findings are identical in every report (same fingerprint).
const alphaQuery = finding('r2204-fp-alpha-query', 'R2204-ALPHA-QUERY', 'Ledger alpha query', ALPHA, 'src/db.go', 21);
const alphaOpen = finding('r2204-fp-alpha-open', 'R2204-ALPHA-OPEN', 'Ledger alpha open item', ALPHA, 'src/open.go', 5);
const betaForm = finding('r2204-fp-beta-form', 'R2204-BETA-FORM', 'Ledger beta form', BETA, 'web/form.ts', 8);
const betaSession = finding('r2204-fp-beta-session', 'R2204-BETA-SESSION', 'Ledger beta session', BETA, 'web/session.ts', 40);
// The moved finding: same rule, path and content; line 10 → line 14.
const movedBefore = finding('r2204-fp-moved-l10', 'R2204-MOVED', 'Ledger moved helper', ALPHA, 'src/helper.go', 10);
const movedAfter = finding('r2204-fp-moved-l14', 'R2204-MOVED', 'Ledger moved helper', ALPHA, 'src/helper.go', 14);

const ledgerLabels = (): Annotations => ({
  ...noLabels(),
  suppressions: { [alphaQuery.fingerprint]: REASON_NR, [betaForm.fingerprint]: REASON_FP },
  false_positives: [betaForm.fingerprint],
  in_progress: { [betaSession.fingerprint]: { repo_id: 'local-fixture', number: 12 } },
  existing: [alphaQuery.fingerprint, alphaOpen.fingerprint, betaForm.fingerprint, betaSession.fingerprint],
});

// r1: the label was first recorded at line 10.
const r1 = summary('r2204-ledger-r1', '2026-12-01T09:00:00Z', [ALPHA, BETA], 5);
// rU: the finding moved, but the saved label is still keyed to the old line only.
const rU = summary('r2204-ledger-uncarried', '2026-12-01T10:00:00Z', [ALPHA, BETA], 5);
// r2 (latest): the saved label is recorded for the moved finding at line 14.
const r2 = summary('r2204-ledger-r2', '2026-12-01T11:00:00Z', [ALPHA, BETA], 5);

const ledgerDetails: Record<string, SecurityScanDetail> = {
  [r1.id]: { scan: r1, truncated: false, findings: [alphaQuery, alphaOpen, betaForm, betaSession, movedBefore],
    annotations: { ...ledgerLabels(), suppressions: { ...ledgerLabels().suppressions, [movedBefore.fingerprint]: REASON_MOVED } } },
  [rU.id]: { scan: rU, truncated: false, findings: [alphaQuery, alphaOpen, betaForm, betaSession, movedAfter],
    annotations: { ...ledgerLabels(), suppressions: { ...ledgerLabels().suppressions, [movedBefore.fingerprint]: REASON_MOVED } } },
  [r2.id]: { scan: r2, truncated: false, findings: [alphaQuery, alphaOpen, betaForm, betaSession, movedAfter],
    annotations: { ...ledgerLabels(), suppressions: { ...ledgerLabels().suppressions, [movedAfter.fingerprint]: REASON_MOVED } } },
};

// Harbor: look-alike findings (same rules, same relative paths, and one
// deliberately reuses a Ledger fingerprint string) with NO saved labels.
const harborScan = summary('r2204-harbor-r1', '2026-12-01T11:30:00Z', [GAMMA], 3);
const harborDetail: SecurityScanDetail = {
  scan: harborScan, truncated: false, annotations: noLabels(),
  findings: [
    finding(alphaQuery.fingerprint, 'R2204-ALPHA-QUERY', 'Harbor gamma query', GAMMA, 'src/db.go', 21),
    finding('r2204-fp-harbor-form', 'R2204-BETA-FORM', 'Harbor gamma form', GAMMA, 'web/form.ts', 8),
    finding('r2204-fp-harbor-helper', 'R2204-MOVED', 'Harbor gamma helper', GAMMA, 'src/helper.go', 14),
  ],
};

const settings: ProjectScans['settings'] = {
  checks: ['sast'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {},
  parallelism: 2, memory_mib: 512, timeout_secs: 60,
};

interface Wiring {
  reversed: boolean;
  writes: string[];
  external: string[];
  errors: string[];
  detailReads: string[];
}

// Installs the fixture daemon on a page. 'reversed' lists Ledger's roots, scans'
// roots and each report's findings in the opposite order; labels are unchanged.
async function wire(page: Page, state: Wiring) {
  page.on('pageerror', (e) => state.errors.push(e.message));
  page.on('request', (req) => {
    const url = new URL(req.url());
    if (!['http:', 'https:', 'ws:', 'wss:'].includes(url.protocol)) return;
    if (!['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname)) state.external.push(req.method() + ' ' + req.url());
    else if (req.method() !== 'GET' && req.method() !== 'HEAD' && req.method() !== 'OPTIONS') state.writes.push(req.method() + ' ' + url.pathname);
  });
  await page.addInitScript(({ ws, pid }) => {
    Object.assign(localStorage, {
      otto_workspace: ws,
      otto_bar_pref: 'hidden',
      otto_firstrun_dismissed: '1',
      otto_rail_expanded: '0',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }),
      'otto.ide.agentOpen': '0',
    });
    if (!localStorage.getItem('otto.ide.activeProjectId.v1')) localStorage.setItem('otto.ide.activeProjectId.v1', pid);
  }, { ws: WORKSPACE, pid: LEDGER });
  await page.routeWebSocket('**/ws/**', () => {});
  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });
    if (req.method() !== 'GET') return route.abort();
    const order = <T,>(list: T[]) => (state.reversed ? [...list].reverse() : list);

    for (const [pid, roots] of [[LEDGER, [ALPHA, BETA]], [HARBOR, [GAMMA]]] as const) {
      const prefix = '/ide/projects/' + pid + '/security';
      if (!apiPath.startsWith(prefix)) continue;
      const suffix = apiPath.slice(prefix.length);
      const ledger = pid === LEDGER;
      const scans = ledger ? [r2, rU, r1].map((s) => ({ ...s, scanned_roots: order(s.scanned_roots ?? []) })) : [harborScan];
      const detailOf = (id: string): SecurityScanDetail | undefined => {
        const d = ledger ? ledgerDetails[id] : id === harborScan.id ? harborDetail : undefined;
        if (!d) return undefined;
        return ledger ? { ...d, scan: { ...d.scan, scanned_roots: order(d.scan.scanned_roots ?? []) }, findings: order(d.findings) } : d;
      };
      if (!suffix) {
        const overview: ProjectScans = {
          settings, schedule: null, engine: engineVer, opengrep: engineVer, nuclei: null,
          roots: ledger ? order([...roots]) : [...roots], scans, baseline: null,
          latest_detail: url.searchParams.has('include_latest_detail') ? detailOf(scans[0].id) : undefined,
        };
        return send(overview);
      }
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      if (suffix === '/edge') return send({ providers: [], supported: [] });
      const scan = /^\/scans\/([^/]+)$/.exec(suffix);
      if (scan) {
        const id = decodeURIComponent(scan[1]);
        state.detailReads.push(pid + ':' + id);
        const d = detailOf(id);
        return d ? send(d) : send({ code: 'not_found', message: 'Unknown report' }, 404);
      }
      return send([]);
    }

    if (apiPath === '/workspaces') {
      return send([{ id: WORKSPACE, name: 'Annotation Workspace', root_path: ALPHA, settings: {}, archived: false, my_role: 'admin' }]);
    }
    if (apiPath === '/ide/projects') {
      const ledgerFolders = state.reversed ? [BETA, ALPHA] : [ALPHA, BETA];
      return send({ projects: [
        { id: LEDGER, name: 'Ledger', primary_root: ledgerFolders[0], folders: ledgerFolders, pinned: true },
        { id: HARBOR, name: 'Harbor', primary_root: GAMMA, folders: [GAMMA], pinned: true },
      ] });
    }
    if (apiPath === '/ide/fs/tree') {
      const root = url.searchParams.get('root') || ALPHA;
      return send({ root, path: root, entries: [] });
    }
    if (apiPath === '/ide/fs/watch') return send({ watched: [] });
    if (apiPath.endsWith('/thread-flows')) return send({ runs: [] });
    if (apiPath.endsWith('/repos/detect') || apiPath.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(apiPath)) return send([]);
    return route.fallback();
  });
}

function ui(page: Page) {
  const panel = page.getByTestId('ide-security-page');
  return {
    panel,
    picker: panel.getByRole('combobox', { name: 'Report', exact: true }),
    groups: panel.getByTestId('security-finding-group'),
    switcher: page.getByTestId('ide-target-switcher'),
  };
}

async function selectProject(page: Page, name: string) {
  const { switcher } = ui(page);
  await expect(switcher).toBeVisible({ timeout: 30_000 });
  // On a cold start the switcher may still be resolving the remembered
  // project; open the menu only when the option list is not already showing.
  const option = page.getByTestId('ide-named-project-option').filter({ hasText: name }).first();
  await expect(async () => {
    if ((await switcher.textContent())?.includes(name)) return;
    if (await option.isVisible()) await option.click({ timeout: 2_000 });
    else await switcher.click({ timeout: 2_000 });
    await expect(switcher).toContainText(name, { timeout: 2_000 });
  }).toPass({ timeout: 60_000 });
}

async function openSecurity(page: Page) {
  const { panel } = ui(page);
  if (!(await panel.isVisible())) await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
  await expect(panel).toBeVisible({ timeout: 20_000 });
}

// The reviewed-findings toggle may be remembered per project; land on "included".
async function includeReviewed(panel: Locator) {
  const back = panel.getByRole('button', { name: 'Back to open findings' });
  if (await back.count()) return;
  await panel.getByRole('button', { name: 'Include reviewed findings' }).click({ timeout: 10_000 });
  await expect(back).toBeVisible();
}

async function expand(group: Locator) {
  await expect(group).toHaveCount(1, { timeout: 15_000 });
  const show = group.getByRole('button', { name: 'Show details' });
  if (await show.count()) await show.first().click({ timeout: 2_000 });
  await expect(group.getByTestId('occurrence-status')).toHaveCount(1, { timeout: 2_000 });
}

// One saved label on one row: the row (by title) shows its own location and
// exactly this status, and the recorded reason (if any) once.
async function ensureIncluded(panel: Locator) {
  // A late re-render can reset the reviewed-findings toggle; re-apply it.
  const include = panel.getByRole('button', { name: 'Include reviewed findings' });
  if (await include.count()) await include.click({ timeout: 2_000 });
}

async function checkRow(panel: Locator, title: string, location: string, status: string, reason?: string) {
  const group = panel.getByTestId('security-finding-group').filter({ hasText: title });
  await expand(group);
  await expect(group.locator('.sec-location')).toContainText(location, { timeout: 2_000 });
  await expect(group.getByTestId('occurrence-status')).toHaveText(status, { timeout: 2_000 });
  if (reason) await expect(group.getByText(reason, { exact: false })).toHaveCount(1, { timeout: 2_000 });
  return group;
}

// Retried as one unit: a report (re)load can re-render and collapse the row
// between expanding it and reading it.
async function expectRow(panel: Locator, title: string, location: string, status: string, reason?: string) {
  await expect(async () => {
    await ensureIncluded(panel);
    await checkRow(panel, title, location, status, reason);
  }).toPass({ timeout: 20_000 });
  return panel.getByTestId('security-finding-group').filter({ hasText: title });
}

type Row = [title: string, location: string, status: string, reason?: string];

// Filter the report to one root (or none) via the scope chips and check the
// rows left. Converges as one unit: re-applying the reviewed toggle resets
// filters, so the chip state is re-asserted on every attempt.
async function filterRoot(panel: Locator, root: string | null, rows: Row[]) {
  const summary = panel.getByTestId('security-scan-summary');
  const chips = summary.locator('.sec-repo-chips');
  await expect(async () => {
    await ensureIncluded(panel);
    if (!(await chips.isVisible())) await summary.locator('.sec-scope-summary').click({ timeout: 2_000 });
    for (const name of ['alpha-api', 'beta-web']) {
      const chip = chips.getByRole('button', { name: new RegExp('^' + name) });
      const want = String(name === root);
      if ((await chip.getAttribute('aria-pressed', { timeout: 2_000 })) !== want) await chip.click({ timeout: 2_000 });
      await expect(chip).toHaveAttribute('aria-pressed', want, { timeout: 2_000 });
    }
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(rows.length, { timeout: 2_000 });
    for (const row of rows) await checkRow(panel, ...row);
  }).toPass({ timeout: 30_000 });
}

// Ledger's full saved state on the latest report.
async function expectLedgerLabels(page: Page) {
  const { panel, picker, groups } = ui(page);
  await expect(picker).toHaveValue(r2.id, { timeout: 20_000 });
  await includeReviewed(panel);
  await expect(groups).toHaveCount(5, { timeout: 20_000 });
  await expect(panel).toContainText('Loaded report · 1 in progress · 3 not relevant (1 false positive)');
  await expectRow(panel, 'Ledger alpha query', 'src/db.go:21', 'Not relevant', REASON_NR);
  await expectRow(panel, 'Ledger beta form', 'web/form.ts:8', 'False positive', REASON_FP);
  const session = await expectRow(panel, 'Ledger beta session', 'web/session.ts:40', 'In progress');
  await expect(session.getByRole('button', { name: 'In progress · PR #12' })).toHaveCount(1);
  await expectRow(panel, 'Ledger alpha open item', 'src/open.go:5', 'Existing');
  // (4) the moved label: once, at line 14; nothing at the old line 10.
  await expectRow(panel, 'Ledger moved helper', 'src/helper.go:14', 'Not relevant', REASON_MOVED);
  await expect(groups.filter({ hasText: 'Ledger moved helper' })).toHaveCount(1);
  await expect(panel.getByText(REASON_MOVED)).toHaveCount(1);
  await expect(panel.getByText('src/helper.go:10')).toHaveCount(0);
}

function freshState(): Wiring {
  return { reversed: false, writes: [], external: [], errors: [], detailReads: [] };
}

// The IDE shell's own lookups use POST: build-tool model, repo detection and
// file-watch registration. They are the only non-GET requests expected, the
// route aborts them (nothing reaches the daemon), and none touches Security.
const AMBIENT_POSTS = [
  'POST /api/v1/ide/build-tools/model',
  'POST /api/v1/workspaces/' + WORKSPACE + '/repos/detect',
  'POST /api/v1/ide/fs/watch',
];

function finish(state: Wiring) {
  const unexpected = state.writes.filter((w) => !AMBIENT_POSTS.includes(w));
  expect(unexpected, state.writes.join('\n')).toEqual([]);
  expect(state.writes.filter((w) => /security|manage|review/.test(w))).toEqual([]);
  expect(state.external, state.external.join('\n')).toEqual([]);
  expect(state.errors, state.errors.join('\n')).toEqual([]);
}

test('saved labels reattach to the same rows after reload, a fresh page, and reordered project roots', async ({ page, context }, info) => {
  test.setTimeout(150_000);
  const state = freshState();
  await wire(page, state);
  await page.goto('/#/ide');
  await selectProject(page, 'Ledger');
  await openSecurity(page);
  await expectLedgerLabels(page);
  // The default view hides reviewed rows: only the unlabelled one is open.
  await ui(page).panel.getByRole('button', { name: 'Back to open findings' }).click();
  await expect(ui(page).groups).toHaveCount(1);
  await expect(ui(page).groups.first()).toContainText('Ledger alpha open item');

  // (1a) restart = reload on #/ide/security.
  await page.reload();
  await expect(ui(page).panel).toBeVisible({ timeout: 30_000 });
  await expect(ui(page).switcher).toContainText('Ledger');
  await expectLedgerLabels(page);

  // (1b) restart = a brand-new page in the same profile (app relaunch).
  const fresh = await context.newPage();
  const freshWiring = freshState();
  await wire(fresh, freshWiring);
  await fresh.goto('/#/ide');
  await selectProject(fresh, 'Ledger');
  await openSecurity(fresh);
  await expectLedgerLabels(fresh);
  await fresh.close();
  finish(freshWiring);

  // (2) roots listed in the opposite order (projects list, overview roots,
  // scanned roots and finding order): every label stays on its finding.
  state.reversed = true;
  await page.reload();
  await expect(ui(page).panel).toBeVisible({ timeout: 30_000 });
  await expectLedgerLabels(page);
  const { panel } = ui(page);
  // Filtering by either root keeps each label on its own finding.
  await filterRoot(panel, 'beta-web', [
    ['Ledger beta form', 'web/form.ts:8', 'False positive', REASON_FP],
    ['Ledger beta session', 'web/session.ts:40', 'In progress'],
  ]);
  await filterRoot(panel, 'alpha-api', [
    ['Ledger alpha query', 'src/db.go:21', 'Not relevant', REASON_NR],
    ['Ledger alpha open item', 'src/open.go:5', 'Existing'],
    ['Ledger moved helper', 'src/helper.go:14', 'Not relevant', REASON_MOVED],
  ]);
  await filterRoot(panel, null, [
    ['Ledger beta form', 'web/form.ts:8', 'False positive', REASON_FP],
    ['Ledger alpha query', 'src/db.go:21', 'Not relevant', REASON_NR],
    ['Ledger beta session', 'web/session.ts:40', 'In progress'],
    ['Ledger alpha open item', 'src/open.go:5', 'Existing'],
    ['Ledger moved helper', 'src/helper.go:14', 'Not relevant', REASON_MOVED],
  ]);
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('annotation-reopen-reordered-roots.png'), animations: 'disabled' });
  finish(state);
});

test('a second project never shows the first project\'s saved labels, even for a look-alike fingerprint', async ({ page }) => {
  test.setTimeout(150_000);
  const state = freshState();
  await wire(page, state);
  await page.goto('/#/ide');
  await selectProject(page, 'Ledger');
  await openSecurity(page);
  await expectLedgerLabels(page);

  const toHarbor = async () => {
    await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
    await expect(ui(page).panel).toBeHidden();
    await selectProject(page, 'Harbor');
    await openSecurity(page);
    const { panel, picker, groups } = ui(page);
    await expect(picker).toHaveValue(harborScan.id, { timeout: 20_000 });
    // Nothing reviewed here: every row is open in the default view, and the
    // reviewed-findings row (counts + toggle) is not rendered at all.
    await expect(groups).toHaveCount(3, { timeout: 20_000 });
    await expect(panel.getByRole('button', { name: 'Include reviewed findings' })).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'Back to open findings' })).toHaveCount(0);
    await expect(panel.getByText('Loaded report ·')).toHaveCount(0);
    // The look-alike sharing a Ledger fingerprint string is still unlabelled.
    await expectRow(panel, 'Harbor gamma query', 'src/db.go:21', 'New');
    await expectRow(panel, 'Harbor gamma form', 'web/form.ts:8', 'New');
    await expectRow(panel, 'Harbor gamma helper', 'src/helper.go:14', 'New');
    for (const leak of [REASON_NR, REASON_FP, REASON_MOVED, 'In progress · PR #12', 'Ledger ']) {
      await expect(panel.getByText(leak, { exact: false })).toHaveCount(0);
    }
    await expect(panel.getByTestId('occurrence-status').filter({ hasText: /Not relevant|False positive|In progress/ })).toHaveCount(0);
  };

  await toHarbor();
  // Back to Ledger, then Harbor again after a reload: no bleed either way.
  await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
  await selectProject(page, 'Ledger');
  await openSecurity(page);
  await expectLedgerLabels(page);
  await page.reload();
  await expect(ui(page).panel).toBeVisible({ timeout: 30_000 });
  await expectLedgerLabels(page);
  await toHarbor();
  expect(state.detailReads.filter((r) => r.startsWith(HARBOR + ':')).every((r) => r === HARBOR + ':' + harborScan.id)).toBe(true);
  finish(state);
});

test('a moved finding with an unchanged label shows the label once at the new line; a label keyed only to the old line is not reattached', async ({ page }, info) => {
  test.setTimeout(150_000);
  const state = freshState();
  await wire(page, state);
  await page.goto('/#/ide');
  await selectProject(page, 'Ledger');
  await openSecurity(page);
  const { panel, picker, groups } = ui(page);
  await expectLedgerLabels(page);
  await page.screenshot({ path: info.outputPath('annotation-reopen-moved-label.png'), animations: 'disabled' });

  // History: the report where the label was first recorded, at line 10.
  await picker.selectOption(r1.id);
  await expect(picker).toHaveValue(r1.id);
  await includeReviewed(panel);
  await expect(groups).toHaveCount(5, { timeout: 20_000 });
  await expectRow(panel, 'Ledger moved helper', 'src/helper.go:10', 'Not relevant', REASON_MOVED);
  await expect(panel.getByText('src/helper.go:14')).toHaveCount(0);

  // GAP (recorded, not fixed): when the saved label is keyed only to the old
  // line's fingerprint, the UI does not move it. The finding at line 14 reads
  // as an open "New" row, no phantom line-10 row appears, and the old label
  // is not shown anywhere — re-attachment is entirely the daemon's job.
  await picker.selectOption(rU.id);
  await expect(picker).toHaveValue(rU.id);
  await includeReviewed(panel);
  await expect(groups).toHaveCount(5, { timeout: 20_000 });
  await expectRow(panel, 'Ledger moved helper', 'src/helper.go:14', 'New');
  await expect(groups.filter({ hasText: 'Ledger moved helper' })).toHaveCount(1);
  await expect(panel.getByText('src/helper.go:10')).toHaveCount(0);
  await expect(panel.getByText(REASON_MOVED)).toHaveCount(0);
  // The other labels on this report are untouched.
  await expectRow(panel, 'Ledger alpha query', 'src/db.go:21', 'Not relevant', REASON_NR);

  // Back on the latest report, and after a reload: once, at line 14.
  await picker.selectOption(r2.id);
  await expectLedgerLabels(page);
  await page.reload();
  await expect(panel).toBeVisible({ timeout: 30_000 });
  // The selected report may be restored or reset to the latest; both are r2 here.
  await expectLedgerLabels(page);
  finish(state);
});
