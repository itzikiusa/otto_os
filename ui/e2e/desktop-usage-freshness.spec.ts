// The retained snapshot owns the visible period, CSV and chart until its
// replacement succeeds. These routes never need provider credentials.
import { expect, test } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import { holdResponse } from './controlled-transport';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { routeUsage, usageMore, usageSummary, USAGE_STATUS } from './usage-page-fixture';
import { cannedLimits } from './usage-remaining-fixture';

test.use({ serviceWorkers: 'block' });

test('phone keeps a scrolled model, period and CSV consistent through a failed switch', async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 750 });
  await routeUsage(page);
  const held = await holdResponse(page, { path: /api\/v1\/usage\/summary\?days=7&otto_only=true/, scope: 'Weekly usage' });
  await page.goto('/#/usage');
  const jump = page.getByRole('button', { name: 'Jump to breakdown' });
  await expectFullyInViewport(page, jump);
  await jump.click();
  const model = page.getByTestId('usage-where-model');
  await expectFullyInViewport(page, model);
  await model.click();
  await page.getByRole('group', { name: 'Provider' }).getByRole('button', { name: 'codex' }).click();
  const rows = page.getByTestId('usage-models').locator('.cost-row');
  await expect(rows).toHaveCount(1);
  const period = (days: number) => page.getByRole('button', { name: days + 'd', exact: true });
  const before = (await model.boundingBox())!.y;
  await period(7).click();
  await held.pending;
  await expect(period(30)).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('usage-scope-status')).toContainText('loading');
  const retry = page.getByRole('button', { name: 'Retry', exact: true });
  await held.failUntil(503, 'Weekly summary unavailable', () => expect(retry).toBeVisible());
  await expectFullyInViewport(page, retry);
  await expect(page.getByTestId('usage-export')).toHaveAttribute('title', /Model · Codex, last 30 days/);
  await expect(page.getByTestId('usage-scope-status')).toContainText(/30d.*7d.*failed/i);
  expect(Math.abs((await model.boundingBox())!.y - before)).toBeLessThan(2);
  await page.screenshot({ path: info.outputPath('phone-retained.png') });
  const download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  const file = await download;
  expect(file.suggestedFilename()).toMatch(/^otto-usage-models-codex-30d-otto-\d{4}-\d\d-\d\d\.csv$/);
  const data = await readFile(await file.path(), 'utf8');
  expect(data).toContain('gpt-5.5');
  expect(data).not.toContain('claude');
  await retry.click();
  await expect(period(7)).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByTestId('usage-spend')).toContainText('in 7 days');
  await expectNoHorizontalOverflow(page);
});

test('explicit refresh waits for limits and a failed reading is historical', async ({ page }) => {
  const { calls } = await routeUsage(page);
  const held = await holdResponse(page, { path: /usage\/limits\?refresh=1/, scope: 'Forced limits read' });
  await page.goto('/#/usage');
  const refresh = page.getByRole('button', { name: 'Refresh', exact: true });
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await refresh.click();
  await held.pending;
  await expect(page.getByTestId('page-header')).toContainText('Refreshing limits');
  await expect(refresh).toBeDisabled();
  await expect(page.getByTestId('usage-where-model')).toBeEnabled();
  await held.failUntil(503, 'Limits unavailable', () => expect(page.getByTestId('page-header')).toContainText('Limits stale'));
  const retry = await holdResponse(page, { path: /usage\/limits\?refresh=1/, scope: 'Retry limits only' });
  await page.getByTestId('usage-remaining').getByRole('button', { name: 'Retry', exact: true }).click();
  await retry.pending;
  await retry.release({ ...(cannedLimits() as object), save_pending: true });
  await expect(page.getByTestId('usage-remaining')).toContainText('Latest limits aren’t saved');
  expect(calls.filter(x => x.endsWith('/usage/summary'))).toHaveLength(2);
  await expect(refresh).toBeEnabled();
});

test('a failed budget refresh marks retained spend and removes the current projection until retry', async ({ page }) => {
  const cap = { scope: 'provider', key: 'claude', label: 'Claude', limit_usd: 500, spent_usd: 460, used_fraction: 0.92, warning: true, exceeded: false };
  await routeUsage(page, { budgetRows: [cap] });
  await page.goto('/#/usage');
  await expect(page.getByTestId('budget-forecast')).toBeVisible();
  const held = await holdResponse(page, { path: '**/usage/budgets', scope: 'Budget read' });
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await held.pending;
  const details = page.getByTestId('usage-remaining');
  await held.failUntil(503, 'Could not read budgets', () => expect(page.getByTestId('budget-stale')).toContainText('last updated'));
  await expect(details).toContainText('$460 of $500');
  await expect(page.getByTestId('budget-forecast')).toHaveCount(0);
  await expect(details.getByRole('status').filter({ hasText: '92 %' })).toHaveCount(0);
  await page.route('**/usage/budgets', route => route.fulfill({ json: {
    config: { window_days: 30 }, rows: [{ ...cap, spent_usd: 200, used_fraction: 0.4, warning: false }],
  } }));
  await details.getByRole('button', { name: 'Retry' }).click();
  await expect(details).toContainText('$200 of $500');
  await expect(page.getByTestId('budget-stale')).toHaveCount(0);
  await expect(page.getByTestId('budget-forecast')).toBeVisible();
});

test('Work item refresh at the same range blocks stale CSV until attribution settles', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-work').click();
  await expect(page.locator('.attr-row')).toHaveCount(2);
  const held = await holdResponse(page, { path: /usage\/attribution\?by=origin&days=30&otto_only=true/, scope: '30d work items' });
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await held.pending;
  const save = page.getByTestId('usage-export');
  await expect(save).toBeDisabled();
  await held.release([{ key: 'updated-work-item', cost_usd: 3, tokens: 321, sessions: 1 }]);
  await expect(page.locator('.attr-row')).toContainText('updated-work-item');
  const download = page.waitForEvent('download');
  await save.click();
  expect(await readFile(await (await download).path(), 'utf8')).toContain('updated-work-item');
});

test('feature drilldown includes dated historical sessions and cannot reopen a deleted session', async ({ page }, info) => {
  await routeUsage(page);
  const base = usageSummary();
  const sample = base.sessions[1];
  const history = [
    { ...sample, kind: 'thread', title: 'Archived checkout fix', historical: true, session_id: 'old', first_active: '2026-12-02 10:30', last_active: '2026-12-03 12:00' },
    { ...sample, kind: null, title: null, historical: true, session_id: 'id-unknown', last_active: '2026-12-01 14:00' },
    sample,
  ];
  await page.route('**/usage/summary?**', route => route.fulfill({ json: { ...base, sessions: [sample], session_count: history.length,
    by_kind: ['thread', 'agent', 'deleted'].map(feature => ({ ...base.by_kind[0], feature, sessions: 1 })) } }));
  await page.route('**/usage/report?**', route => route.fulfill({ json: { days: 30, otto_only: true, sessions: history } }));
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-feature').click();
  await page.getByRole('button', { name: 'View Threads history' }).click();
  const rows = page.locator('.sess-row');
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText('Archived checkout fix');
  await expect(rows).toContainText('Dec 2, 10:30 AM – Dec 3, 12:00 PM');
  await expect(rows.getByRole('button')).toHaveCount(0);
  await page.getByLabel('Session feature').selectOption('all');
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: 'id-unknown' })).toContainText('Unmatched sessions');
  await page.screenshot({ path: info.outputPath('session-history.png') });
  await page.getByRole('searchbox', { name: 'Search sessions or dates' }).fill('2026-12-03');
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText('Archived checkout fix');
});

test('direct Report visit and refresh read only report data', async ({ page }) => {
  const { calls } = await routeUsage(page);
  await page.goto('/#/usage/report');
  await expect(page.getByTestId('usage-report')).toContainText('No usage in this window');
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect.poll(() => calls.filter(c => c.endsWith('/usage/report')).length).toBe(2);
  expect(calls.filter(c => !c.endsWith('/usage/report'))).toEqual(['GET /usage/status']);
});

test('All sessions keeps unattributed provider rows separate from deleted and IDE activity', async ({ page }) => {
  await routeUsage(page);
  const base = usageSummary();
  const features = ['ide', 'personal_agent', 'git_commit', 'git_pr', 'workflow', 'external', 'deleted'];
  const calls: string[] = [];
  const sessions = features.map((kind, i) => ({
    ...base.sessions[1], session_id: 'run-' + i, kind: ['external', 'deleted'].includes(kind) ? null : kind,
    title: null, historical: kind !== 'external', workspace_id: kind === 'external' ? 'external' : 'w',
  }));
  await page.route('**/usage/summary?**otto_only=false', route => route.fulfill({ json: {
    ...base, session_count: sessions.length, sessions: sessions.slice(0, 1),
    by_kind: features.map(feature => ({ ...base.by_kind[0], feature, sessions: 1 })),
  } }));
  await page.route('**/usage/report?**', route => {
    calls.push(new URL(route.request().url()).search);
    return route.fulfill({ json: { days: 30, otto_only: false, sessions } });
  });
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await page.getByRole('combobox', { name: 'Session scope' }).selectOption('all');
  await expect(page.getByRole('combobox', { name: 'Session scope' })).toHaveValue('all');
  await page.getByTestId('usage-where-feature').click();
  const panel = page.getByTestId('usage-where');
  for (const label of ['IDE', 'Personal agents', 'Commit messages', 'Pull requests', 'Workflows', 'Unattributed', 'Unmatched sessions']) {
    await expect(panel.getByRole('button', { name: 'View ' + label + ' history' })).toBeVisible();
  }
  await panel.getByRole('button', { name: 'View Unattributed history' }).click();
  const rows = panel.locator('.sess-row');
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText('run-5');
  await expect(rows.getByRole('button')).toHaveCount(0);
  expect(calls).toEqual(['?days=30&otto_only=false&sessions_limit=1000']);
  const dropdown = page.getByLabel('Session feature');
  await dropdown.selectOption('deleted');
  await expect(rows).toContainText('run-6');
  await dropdown.selectOption('ide');
  await expect(rows).toContainText('IDE · History');
  await expect(rows).toContainText('run-0');
  expect(calls).toHaveLength(1);
});

test('a temporary engine outage preserves the last totals without asking to reinstall', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const spend = page.getByTestId('usage-spend');
  await expect(spend).toContainText('in 30 days');
  await page.route('**/usage/status', route => route.fulfill({ json: {
    ...USAGE_STATUS, available: false, enabled: true, outage_since: new Date().toISOString(),
  } }), { times: 1 });
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(page.getByTestId('usage-health-outage')).toBeVisible();
  await expect(page.getByTestId('usage-refreshed')).toContainText('Last updated');
  await expect(spend).toContainText('in 30 days');
  await expect(page.getByText('Install ClickHouse')).toHaveCount(0);
  await page.getByTestId('usage-scope-status').getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('usage-health-outage')).toHaveCount(0);
  await expect(page.getByTestId('usage-refreshed')).not.toContainText('Last updated');
});

test('Storage makes title retention explicit, persists opt-out and hides deleted titles', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 750 });
  await routeUsage(page);
  const base = usageSummary();
  let retain: boolean | undefined;
  await page.route('**/usage/status', route => route.fulfill({ json: { ...USAGE_STATUS, retain_session_titles: retain } }));
  await page.route('**/usage/config', route => {
    retain = route.request().postDataJSON().retain_session_titles;
    return route.fulfill({ json: { ...USAGE_STATUS, retain_session_titles: retain } });
  });
  await page.route('**/usage/summary?**', route => route.fulfill({ json: {
    ...base, sessions: [{ ...base.sessions[1], historical: true, title: retain === false ? null : 'Private title' }], session_count: 1,
  } }));
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-session').click();
  await expect(page.locator('.sess-row')).toContainText('Private title');
  const open = () => usageMore(page, 'Storage and retention…');
  await open();
  const setting = page.getByRole('checkbox', { name: 'Keep titles in Usage after deleting sessions' });
  await expect(setting).toBeChecked();
  await expect(page.getByRole('dialog')).toContainText('Titles can include part of the first message.');
  await setting.uncheck();
  await page.getByRole('button', { name: 'Save settings' }).click();
  await expect(setting).toHaveCount(0);
  expect(retain).toBe(false);
  await expect(page.locator('.sess-row')).toContainText('History');
  await expect(page.locator('.sess-row')).not.toContainText('Private title');
  await open();
  await expect(setting).not.toBeChecked();
  await expectNoHorizontalOverflow(page);
});
