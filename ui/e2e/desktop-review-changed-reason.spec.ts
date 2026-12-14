// R3-204 (security reporting): CHANGED EVIDENCE vs a DUPLICATE LABEL, from
// supplied static history only. Every security read is a fixture served by
// page.route (no analysis engine, no import, no scan); the daemon only hosts
// the IDE project the page opens. Two reviewed items share the same
// "Duplicate" label so the label text alone cannot tell them apart:
//   (a) its evidence changed since it was labelled (reachability went from
//       "No call in build" to "Symbol called") — must read as REOPENED with an
//       evidence reason, never as a carried label;
//   (b) the same Duplicate label recorded twice, identically, on an unchanged
//       occurrence — must read as CARRIED, never as changed evidence, and be
//       counted once.
// The spec also pins what the per-finding Review history shows, including
// what it does NOT say (see the GAP notes below).
import { expect, test, type Page, type Request } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectScans,
  ReviewHistory,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { openReviewProject } from './reviewProject';
import { apiCtx } from './seed';
import { taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 6);
const PROJECT_ID = 'r3204-changed-' + RUN_TAG;
const PROJECT_NAME = 'R3-204 Changed Reason ' + RUN_TAG;
const PRIOR = 'scan-r3204-prior';
const CURRENT = 'scan-r3204-current';

const EV_TITLE = 'Login handler sink';
const DUP_TITLE = 'Copied handler sink';
const ORIG_TITLE = 'Original sink';
const EV_REASON = 'Duplicate of the original sink; unreachable when labelled';
const DUP_REASON = 'Same as Original sink at src/original.go:8';

function summary(id: string, createdAt: string, root: string, count: number): SecurityScanSummary {
  return {
    id, status: 'completed', trigger: 'manual', created_at: createdAt, started_at: createdAt, finished_at: createdAt,
    count, truncated: false, engine: null, metrics: null, error: null, skipped: [], scanned_roots: [root],
    engines: [{
      name: 'opengrep', mode: 'full',
      metrics: { wall_ms: 120, peak_cpu_percent: 10, peak_rss_bytes: 64 * 1024 * 1024 },
      version: { version: '1.0.0', updated_at: createdAt, checked_at: createdAt },
    }],
  };
}

function detail(scan: SecurityScanSummary, findings: SecurityFinding[], annotations: Partial<SecurityScanDetail['annotations']>): SecurityScanDetail {
  return {
    scan, findings, truncated: false,
    annotations: {
      suppressions: annotations.suppressions ?? {},
      false_positives: annotations.false_positives ?? [],
      in_progress: annotations.in_progress ?? {},
      outcomes: annotations.outcomes ?? {},
      existing: annotations.existing ?? [],
      baseline: annotations.baseline ?? [],
    },
  };
}

function finding(root: string, fingerprint: string, rule: string, title: string, path: string, line: number,
  reach: 'no_call_found' | 'called'): SecurityFinding {
  return {
    fingerprint, engine: 'opengrep', check: 'sast', severity: 'medium', relevance: 'applicable',
    root, path, line, end_line: line, rule, title,
    description: 'Synthetic static fixture for R3-204.', fix: '',
    reachability: reach === 'called'
      ? { state: 'called', steps: [{ symbol: 'handleLogin', path, line }], truncated: false }
      : { state: 'no_call_found', steps: [], truncated: false },
  };
}

const notRelevant = (reason: string) => ({ state: 'not_relevant' as const, reason, false_positive: false });

// The repeated identical label: Open → Duplicate, restored, then Open →
// Duplicate again with the very same reason. Newest first, as the daemon pages it.
const DUP_HISTORY: ReviewHistory = {
  outcome: 'duplicate',
  latest_event: 33,
  current: notRelevant(DUP_REASON),
  next_before: null,
  events: [
    { id: 33, created_at: '2026-12-14T10:30:00Z', actor_id: 'reviewer-r3204', scan_id: CURRENT, scope: 'occurrence',
      previous: null, previous_outcome: null, decision: notRelevant(DUP_REASON), outcome: 'duplicate', expires_at: null, expired: false },
    { id: 32, created_at: '2026-12-14T10:20:00Z', actor_id: 'reviewer-r3204', scan_id: CURRENT, scope: 'occurrence',
      previous: notRelevant(DUP_REASON), previous_outcome: 'duplicate', decision: { state: 'reopen' }, outcome: null, expires_at: null, expired: false },
    { id: 31, created_at: '2026-12-13T09:10:00Z', actor_id: 'reviewer-r3204', scan_id: PRIOR, scope: 'occurrence',
      previous: null, previous_outcome: null, decision: notRelevant(DUP_REASON), outcome: 'duplicate', expires_at: null, expired: false },
  ],
};
const EMPTY_HISTORY: ReviewHistory = { outcome: null, latest_event: 0, current: null, events: [], next_before: null };

// The shared openReviewProject helper seeds the IDE project cache and pins a
// fixture workspace, so the switcher never races other specs' workspaces.
async function openProjectSecurity(page: Page, root: string) {
  const { ctx, base } = await apiCtx();
  try {
    await openReviewProject(page, ctx, base, { id: PROJECT_ID, root }, PROJECT_NAME);
  } finally {
    await ctx.dispose();
  }
  await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('R3-204 changed evidence vs duplicate label (static history)', () => {
  test.describe.configure({ mode: 'serial' });
  let baseDir = '';
  let root = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-r3204-')));
    root = join(baseDir, 'alpha-service');
    mkdirSync(join(root, 'src'), { recursive: true });
    for (const name of ['evidence.go', 'dup.go', 'original.go']) writeFileSync(join(root, 'src', name), 'package fixture\n'.repeat(40));
    const { ctx, base } = await apiCtx();
    try {
      const created = await ctx.post(base + '/api/v1/ide/projects', {
        data: { id: PROJECT_ID, name: PROJECT_NAME, primary_root: root, folders: [root], pinned: true },
      });
      expect(created.ok(), 'create fixture IDE project: ' + created.status()).toBe(true);
    } finally {
      await ctx.dispose();
    }
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(base + '/api/v1/ide/projects/' + encodeURIComponent(PROJECT_ID));
      await ctx.dispose();
    } catch { /* best-effort cleanup of the throwaway daemon */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('a changed-evidence item reads as Reopened and a repeated identical Duplicate label reads as Carried, counted once, with no writes or external requests', async ({ page }, info) => {
    test.setTimeout(120_000);
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    const external: string[] = [];
    const unrouted: string[] = [];
    const historyReads: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req: Request) => {
      const url = new URL(req.url());
      if (!['http:', 'https:', 'ws:', 'wss:'].includes(url.protocol)) return;
      if (url.hostname !== '127.0.0.1' && url.hostname !== 'localhost' && url.hostname !== '[::1]') external.push(req.url());
    });

    const prior = [
      finding(root, 'r3204-ev-prior', 'R3204-EVIDENCE', EV_TITLE, 'src/evidence.go', 12, 'no_call_found'),
      finding(root, 'r3204-dup', 'R3204-DUPLICATE', DUP_TITLE, 'src/dup.go', 30, 'no_call_found'),
      finding(root, 'r3204-orig', 'R3204-ORIGINAL', ORIG_TITLE, 'src/original.go', 8, 'no_call_found'),
    ];
    // (a) same root/path/rule/producer/line, new evidence → new occurrence, no current decision.
    // (b) identical occurrence; its Duplicate label is in force in the current report.
    const current = [
      finding(root, 'r3204-ev-cur', 'R3204-EVIDENCE', EV_TITLE, 'src/evidence.go', 12, 'called'),
      prior[1],
      prior[2],
    ];
    const sumPrior = summary(PRIOR, '2026-12-13T09:00:00Z', root, prior.length);
    const sumCurrent = summary(CURRENT, '2026-12-14T09:00:00Z', root, current.length);
    const detailPrior = detail(sumPrior, prior, {
      suppressions: { 'r3204-ev-prior': EV_REASON, 'r3204-dup': DUP_REASON },
      outcomes: { 'r3204-ev-prior': 'duplicate', 'r3204-dup': 'duplicate' },
    });
    const detailCurrent = detail(sumCurrent, current, {
      suppressions: { 'r3204-dup': DUP_REASON },
      outcomes: { 'r3204-dup': 'duplicate' },
      existing: ['r3204-dup', 'r3204-orig'],
    });
    const overview: ProjectScans = {
      settings: { checks: ['sast'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {}, parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
      schedule: null, engine: null, opengrep: null, nuclei: null, roots: [root],
      scans: [sumCurrent, sumPrior], baseline: null, latest_detail: detailCurrent,
    };

    const securityBase = '/api/v1/ide/projects/' + encodeURIComponent(PROJECT_ID) + '/security';
    await page.route('**' + securityBase + '**', async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      const rest = url.pathname.slice(url.pathname.indexOf(securityBase) + securityBase.length);
      if (req.method() !== 'GET') {
        // Static history only: nothing may be written. Never forward to the daemon.
        writes.push(req.method() + ' ' + rest);
        await route.fulfill({ status: 409, json: { error: 'R3-204 fixture is read-only' } });
        return;
      }
      if (rest === '' || rest === '/') return route.fulfill({ json: overview });
      if (rest === '/dast') return route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
      if (rest === '/scans/' + PRIOR) return route.fulfill({ json: detailPrior });
      if (rest === '/scans/' + CURRENT) return route.fulfill({ json: detailCurrent });
      if (rest.endsWith('/review-history')) {
        const fp = url.searchParams.get('fingerprint') ?? '';
        historyReads.push(rest + '?' + fp);
        return route.fulfill({ json: fp === 'r3204-dup' ? DUP_HISTORY : EMPTY_HISTORY });
      }
      unrouted.push(rest);
      return route.fulfill({ status: 404, json: { error: 'not part of the R3-204 fixture' } });
    });

    await openProjectSecurity(page, root);
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');

    // Counts: the repeated Duplicate label is ONE reviewed item; the
    // changed-evidence item is open (its old label does not count).
    await expect(panel.getByText(/Loaded report · 0 in progress · 1 not relevant/)).toBeVisible({ timeout: 20_000 });
    await expect(groups).toHaveCount(2, { timeout: 20_000 });
    await expect(groups.filter({ hasText: EV_TITLE })).toHaveCount(1);
    await expect(groups.filter({ hasText: ORIG_TITLE })).toHaveCount(1);
    await expect(groups.filter({ hasText: DUP_TITLE })).toHaveCount(0);

    // Review continuity: the one surface that states WHY each item is where it is.
    // The dialog is a lazily loaded chunk; on a cold dev server allow it time,
    // and reopen the menu only if the dialog never appeared.
    const dialog = page.getByRole('dialog', { name: 'Review continuity' });
    let attempts = 0;
    await expect(async () => {
      if (!(await dialog.isVisible())) {
        if (attempts++ > 0 && await page.getByRole('menu').count()) await page.keyboard.press('Escape');
        await page.getByRole('banner').getByRole('button', { name: 'More actions', exact: true }).click({ timeout: 5_000 });
        await page.getByText('Review continuity…', { exact: true }).click({ timeout: 5_000 });
      }
      await expect(dialog).toBeVisible({ timeout: 15_000 });
    }).toPass({ timeout: 60_000 });
    await expect(dialog.getByRole('combobox')).toHaveValue(PRIOR);
    await expect(dialog.getByText('1 carried', { exact: true })).toBeVisible({ timeout: 15_000 });
    await expect(dialog.getByText('1 reopened', { exact: true })).toBeVisible();
    await expect(dialog.getByText('0 ambiguous', { exact: true })).toBeVisible();
    await expect(dialog.getByText(/uncertain carryover/)).toHaveCount(0);

    const reopened = dialog.getByTestId('continuity-reopened');
    const carried = dialog.getByTestId('continuity-carried');
    await expect(reopened).toHaveCount(1);
    await expect(carried).toHaveCount(1);
    await expect(dialog.getByTestId('continuity-ambiguous')).toHaveCount(0);
    await expect(dialog.getByTestId('continuity-uncertain_carryover')).toHaveCount(0);
    await expect(dialog.getByRole('heading', { name: 'Reopened (1)' })).toBeVisible();
    await expect(dialog.getByRole('heading', { name: 'Carried decisions (1)' })).toBeVisible();

    // (a) Changed evidence: same "Duplicate" label, but the reason is the evidence change.
    await expect(reopened).toContainText(EV_TITLE);
    await expect(reopened).toContainText('Prior decision in ' + PRIOR + ': Duplicate');
    await expect(reopened).toContainText(EV_REASON);
    const evReasons = await reopened.locator('.cont-reason').allTextContents();
    expect(evReasons).toEqual(['Evidence changed (No call in build → Symbol called)']);
    await expect(reopened).not.toContainText('Carried');
    await expect(reopened).not.toContainText(DUP_TITLE);

    // (b) Repeated identical label: carried by occurrence key, never "changed".
    await expect(carried).toContainText(DUP_TITLE);
    await expect(carried).toContainText('Prior decision in ' + PRIOR + ': Duplicate');
    await expect(carried).toContainText(DUP_REASON);
    const dupReasons = await carried.locator('.cont-reason').allTextContents();
    expect(dupReasons).toEqual(['Carried from prior report with matching occurrence key.']);
    await expect(carried).not.toContainText(/changed/i);
    await expect(carried).not.toContainText(EV_TITLE);
    // The repeated label is one carried row, not two.
    await expect(carried.filter({ hasText: DUP_TITLE })).toHaveCount(1);
    // Nothing offers to apply anything.
    await expect(dialog.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(0);
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ animations: 'disabled', path: info.outputPath('r3204-continuity.png') });
    await dialog.getByRole('button', { name: 'Close' }).click();
    await expect(dialog).toBeHidden();

    // Review history of the repeated label: both identical transitions listed.
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(groups).toHaveCount(3, { timeout: 15_000 });
    const dupGroup = groups.filter({ hasText: DUP_TITLE });
    const showDup = dupGroup.getByRole('button', { name: 'Show details' });
    if (await showDup.count()) await showDup.first().click();
    await expect(dupGroup.getByTestId('occurrence-status')).toHaveText('Duplicate');
    await expect(dupGroup).toContainText('Duplicate · ' + DUP_REASON);
    await dupGroup.getByRole('button', { name: 'Review history' }).click();
    const history = page.getByRole('dialog', { name: 'Review history' });
    await expect(history).toBeVisible();
    const rows = history.getByRole('list', { name: 'Decision changes' }).getByRole('listitem');
    await expect(rows).toHaveCount(3, { timeout: 15_000 });
    const labelRows = rows.filter({ has: page.locator('strong', { hasText: /^Open → Duplicate$/ }) });
    await expect(labelRows).toHaveCount(2);
    await expect(labelRows.nth(0)).toContainText(DUP_REASON);
    await expect(labelRows.nth(1)).toContainText(DUP_REASON);
    await expect(rows.filter({ has: page.locator('strong', { hasText: /^Duplicate → Open$/ }) })).toHaveCount(1);
    await expect(labelRows.nth(1)).toContainText('Report ' + PRIOR);
    // GAP (actual behaviour): the second identical label is rendered exactly like
    // the first — no "repeated"/"same label" marker — and history never mentions evidence.
    await expect(history).not.toContainText(/evidence/i);
    await expect(history).not.toContainText(/repeat|same label|already/i);
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ animations: 'disabled', path: info.outputPath('r3204-history-duplicate.png') });
    await history.getByRole('button', { name: 'Close' }).click();
    await expect(history).toBeHidden();

    // Review history of the changed-evidence item: the new occurrence carries no history.
    const evGroup = groups.filter({ hasText: EV_TITLE });
    const showEv = evGroup.getByRole('button', { name: 'Show details' });
    if (await showEv.count()) await showEv.first().click();
    await expect(evGroup.getByTestId('occurrence-status')).toHaveText('New');
    await evGroup.getByRole('button', { name: 'Review history' }).click();
    await expect(history).toBeVisible();
    // GAP (actual behaviour): nothing here says the evidence changed or that a
    // Duplicate label existed — only Review continuity states that.
    await expect(history).toContainText('No recorded changes.');
    await expect(history).not.toContainText(/evidence|Duplicate/i);
    await history.getByRole('button', { name: 'Close' }).click();
    await expect(history).toBeHidden();

    // Counts unchanged after reading everything; nothing written; nothing external.
    await expect(panel.getByText(/Loaded report · 0 in progress · 1 not relevant/)).toBeVisible();
    expect(historyReads.some((r) => r.endsWith('?r3204-dup'))).toBe(true);
    expect(writes, writes.join('\n')).toEqual([]);
    expect(external, external.join('\n')).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
    writeFileSync(info.outputPath('r3204-observed.json'), JSON.stringify({ evReasons, dupReasons, historyReads, unrouted, writes, external }, null, 2));
  });
});
