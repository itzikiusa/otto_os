import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
type BudgetFixture = { enforce: boolean; block_on_exceed: boolean; window_days: number; providers: { provider: string; monthly_usd: number }[]; workspaces: { workspace_id: string; monthly_usd: number }[] };
test.use({ serviceWorkers: 'block', actionTimeout: 10_000 });
test.describe.configure({ timeout: 60_000 });
const report = { kind: 'daily', period_start: '2026-09-24', period_end: '2026-09-24', summary: '# Daily review\n\nOriginal headline.', html_path: '', created_at: '2026-09-25T08:00:00Z' };

test('Insights waits for the requested period when another scheduled report arrives', async ({ page }) => {
  let phase = 0, polls = 0;
  const unrelated = { ...report, kind: 'weekly', period_start: '2026-09-14', period_end: '2026-09-20', summary: '# Scheduled weekly review' };
  await page.route('**/api/v1/insights/reports', r => { return r.fulfill({ json: phase === 0 ? [report] : [unrelated, { ...report, ...(phase === 2 ? { summary: '# Requested daily result', created_at: '2026-09-25T09:00:00Z' } : {}) }] }); });
  await page.route('**/api/v1/insights/report-status?*', r => { polls++; return r.fulfill({ json: { report: { ...report, summary: new URL(r.request().url()).searchParams.get('summary') === 'true' ? (phase === 2 ? '# Requested daily result' : report.summary) : '', html_path: phase === 2 ? '/tmp/synthetic-report.html' : null }, html_revision: phase === 2 ? 'new' : 'old' } }); });
  await page.route('**/api/v1/insights/run', r => { phase = 1; return r.fulfill({ json: { started: true, run_id: 'requested-run', report_revision: 'old', report_key: 'daily:20260924_20260924' } }); });
  await page.goto('/#/insights');
  await expect(page.getByTestId('insight-report')).toContainText('Original headline');
  const before = polls;
  await page.getByRole('button', { name: 'Run now', exact: true }).click();
  await expect.poll(() => polls).toBeGreaterThan(before);
  await expect(page.getByRole('button', { name: 'Running…', exact: true })).toBeDisabled();
  await expect(page.getByText('Insights report ready', { exact: true })).toHaveCount(0);
  phase = 2;
  await expect(page.getByTestId('insight-report')).toContainText('Requested daily result', { timeout: 10_000 });
  await expect(page.getByRole('button', { name: 'Run now', exact: true })).toBeEnabled();
});

test('Usage rejects an invalid window and guards a newer budget draft on navigation', async ({ page }) => {
  let puts = 0;
  await page.route('**/api/v1/usage/**', r => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/limits')) return r.fulfill({ json: { accounts: [], generated_at: report.created_at } });
    if (path.endsWith('/status')) return r.fulfill({ json: { available: true, enabled: true, retention_days: 180, metrics_interval_secs: 60, usage_rows: 0, metric_rows: 0, disk_bytes: 0 } });
    if (path.endsWith('/summary')) return r.fulfill({ json: { days: 30, total_events: 0, total_input_tokens: 0, total_output_tokens: 0, total_cache_read_tokens: 0, total_cache_write_tokens: 0, total_tokens: 0, total_cost_usd: 0, session_count: 0, providers: [], daily: [], sessions: [], by_kind: [] } });
    if (path.endsWith('/budgets')) {
      if (r.request().method() === 'PUT') puts++;
      return r.fulfill({ json: { config: { enforce: false, block_on_exceed: false, window_days: 30, providers: [], workspaces: [] }, window_days: 30, rows: [] } });
    }
    return r.fulfill({ json: [] });
  });
  await page.goto('/#/usage');
  await page.getByRole('button', { name: 'Edit budgets', exact: true }).click();
  const days = page.getByLabel('Compare spend over the last');
  await days.fill('-1');
  await days.blur();
  await expect(page.getByRole('button', { name: 'Save budgets', exact: true })).toBeDisabled();
  await expect(page.getByRole('dialog', { name: 'Budgets' })).toContainText('whole number');
  expect(puts).toBe(0);
  await days.fill('7');
  await page.evaluate(() => { window.location.hash = '#/insights'; });
  await expect(page.getByRole('dialog', { name: 'Discard unsaved changes?' })).toBeVisible();
  await page.getByRole('button', { name: 'Keep editing', exact: true }).click();
  await expect(days).toHaveValue('7');
});

test('Insights regeneration cannot be overwritten by an earlier summary response', async ({ page }) => {
  let replaced = false;
  let release!: () => void;
  let reads = 0;
  const html_path = '/tmp/synthetic-insights/daily/report-daily-20260924_20260924.html';
  await page.route('**/api/v1/insights/reports', r => r.fulfill({ json: [{ ...report, html_path, ...(replaced ? { summary: '# Fresh summary\n\nCurrent result.', created_at: '2026-09-25T09:00:00Z' } : {}) }] }));
  await page.route('**/api/v1/insights/report?*', async r => {
    if (!new URL(r.request().url()).searchParams.get('path')?.includes('summary-')) return r.fulfill({ json: { series: [], ledger: [] } });
    if (++reads === 1) { await new Promise<void>(resolve => { release = resolve; }); return r.fulfill({ body: '# Stale summary\n\nOld generation body.' }); }
    return r.fulfill({ body: '# Fresh summary\n\nCurrent result.' });
  });
  await page.route('**/api/v1/insights/report-status?*', r => r.fulfill({ json: { report: { ...report, html_path }, html_revision: replaced ? 'new' : 'old' } }));
  await page.route('**/api/v1/insights/run', r => { replaced = true; return r.fulfill({ json: { started: true, run_id: 'requested-run', report_revision: 'old', report_key: 'daily:20260924_20260924' } }); });
  await page.goto('/#/insights');
  await expect.poll(() => !!release).toBe(true);
  await page.getByRole('button', { name: 'Run now', exact: true }).click();
  await expect(page.getByTestId('insight-report')).toContainText('Current result.', { timeout: 10_000 });
  release();
  await expect.poll(() => reads).toBeGreaterThan(1);
  await page.waitForTimeout(300);
  await expect(page.getByTestId('insight-report')).toContainText('Current result.');
  await expect(page.getByTestId('insight-report')).not.toContainText('Old generation body.');
});

test('Insights regeneration retains current metrics when an old index arrives late', async ({ page }) => {
  let replaced = false, indexReads = 0;
  let release!: () => void;
  const html_path = '/tmp/synthetic-insights/daily/report-daily-20260924_20260924.html';
  await page.route('**/api/v1/insights/reports', r => r.fulfill({ json: [{ ...report, html_path, ...(replaced ? { summary: '# Current result', created_at: '2026-09-25T09:00:00Z' } : {}) }] }));
  await page.route('**/api/v1/insights/report?*', async r => {
    if (!new URL(r.request().url()).searchParams.get('path')?.endsWith('index.json')) return r.fulfill({ body: '# Synthetic report\n\nReview the measurements.' });
    const first = ++indexReads === 1;
    if (first) await new Promise<void>(resolve => { release = resolve; });
    return r.fulfill({ json: { series: [{ period_key: 'daily:20260924_20260924', kind: 'daily', start: '2026-09-24', end: '2026-09-24', headline: { total_sessions: first ? 12 : 88 } }] } });
  });
  await page.route('**/api/v1/insights/report-status?*', r => r.fulfill({ json: { report: { ...report, html_path }, html_revision: replaced ? 'new' : 'old' } }));
  await page.route('**/api/v1/insights/run', r => { replaced = true; return r.fulfill({ json: { started: true, run_id: 'requested-run', report_revision: 'old', report_key: 'daily:20260924_20260924' } }); });
  await page.goto('/#/insights');
  await expect.poll(() => !!release).toBe(true);
  await page.getByRole('button', { name: 'Run now', exact: true }).click();
  await expect(page.getByTestId('kpi-sessions')).toContainText('88', { timeout: 10_000 });
  release();
  await page.waitForTimeout(300);
  await expect(page.getByTestId('kpi-sessions')).toContainText('88');
});

test('Usage scope caps add remove and save with enforcement on RTL tablet', async ({ page }) => {
  const a = await apiCtx(); const wid = await seedWorkspace(a.ctx, a.base); await a.ctx.dispose();
  await page.addInitScript(() => { localStorage.setItem('otto_theme', 'warm'); localStorage.setItem('otto_scheme', 'dark'); localStorage.setItem('otto_direction', 'rtl'); });
  await page.setViewportSize({ width: 834, height: 1112 });
  let config: BudgetFixture = { enforce: false, block_on_exceed: false, window_days: 30, providers: [], workspaces: [] };
  let submitted: BudgetFixture | null = null;
  await page.route('**/api/v1/usage/**', r => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/limits')) return r.fulfill({ json: { accounts: [], generated_at: report.created_at } });
    if (path.endsWith('/status')) return r.fulfill({ json: { available: true, enabled: true, retention_days: 180, metrics_interval_secs: 60, usage_rows: 0, metric_rows: 0, disk_bytes: 0 } });
    if (path.endsWith('/summary')) return r.fulfill({ json: { days: 30, total_events: 0, total_input_tokens: 0, total_output_tokens: 0, total_cache_read_tokens: 0, total_cache_write_tokens: 0, total_tokens: 0, total_cost_usd: 0, session_count: 0, providers: [], daily: [], sessions: [], by_kind: [] } });
    if (path.endsWith('/budgets')) {
      if (r.request().method() === 'PUT') { submitted = r.request().postDataJSON(); config = submitted!; }
      return r.fulfill({ json: { config, window_days: config.window_days, rows: [] } });
    }
    return r.fulfill({ json: [] });
  });
  await page.goto('/#/usage');
  await page.getByRole('button', { name: 'Edit budgets', exact: true }).click();
  await page.getByRole('button', { name: 'Add provider cap' }).click();
  await page.getByRole('combobox', { name: 'Provider', exact: true }).selectOption('codex');
  await page.getByLabel('Cap in US dollars').fill('25');
  await page.getByRole('button', { name: 'Add workspace cap' }).click();
  await page.getByRole('combobox', { name: 'Workspace', exact: true }).selectOption(wid);
  await page.getByLabel('Cap in US dollars').first().fill('50');
  await page.getByRole('button', { name: 'Add provider cap' }).click();
  await page.getByRole('button', { name: 'Remove this provider cap' }).last().click();
  await page.getByLabel('Enforce budgets: warn prominently when a cap is exceeded').check();
  await page.getByLabel('Block new work in a scope that is over its cap (otherwise warn only)').check();
  await page.getByRole('button', { name: 'Save budgets', exact: true }).click();
  // Turning hard blocking on says what it will refuse before it saves.
  await page.getByRole('dialog', { name: 'Enable hard budget blocking?' }).getByRole('button', { name: 'Enable blocking' }).click();
  await expect(page.getByText('Budgets saved', { exact: true })).toBeVisible();
  expect(submitted).toMatchObject({ enforce: true, block_on_exceed: true, providers: [{ provider: 'codex', monthly_usd: 25 }], workspaces: [{ workspace_id: wid, monthly_usd: 50 }] });
  // A clean save closes the sheet.
  await expect(page.getByRole('dialog', { name: 'Budgets' })).toHaveCount(0);
  await page.screenshot({ path: '/tmp/otto-ux-screenshots/insights-r3-usage-rtl-tablet.png' });
});
