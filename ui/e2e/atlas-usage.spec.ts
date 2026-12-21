import { expect, test, type Page } from '@playwright/test';
import type { PriceBasis, UsageBudgetConfig, UsageBudgetStatus, UsageSummary, UsageStatus, UnattendedStatus } from '../src/lib/api/types/usage';
import type { LimitsResp } from '../src/lib/api/types/usage-limits';
import { taskEvidence, taskTheme } from './task-evidence';
import { USAGE_STATUS } from './usage-page-fixture';
import { cannedLimits } from './usage-remaining-fixture';

// Isolate even the shell. Never allow a provider check or a budget edit to
// escape the fixture. A fixed calendar keeps the month projection testable.
test.use({
  serviceWorkers: 'block', storageState: { cookies: [], origins: [] },
  viewport: { width: 1440, height: 980 }, timezoneId: 'UTC', locale: 'en-US',
});
const today = '2026-11-20';
const now = Date.parse(today + 'T12:00:00Z');
const workspace = { id: 'harbor', name: 'Harbor', root_path: '/fixture/harbor', my_role: 'admin', settings: {} };
const user = { id: 'owner', username: 'owner', display_name: 'Owner', is_root: true };

function summary(missing: boolean, cost = 70, historical = false): UsageSummary {
  const measuredDay = historical ? '2026-11-19' : today;
  const price_bases: PriceBasis[] = ['recorded'];
  const totals = { price_bases, events: 2, input_tokens: 30, output_tokens: 20, cache_read_tokens: 50, cache_write_tokens: 0, total_tokens: 100, cost_usd: cost };
  const provider = { ...totals, provider: 'codex' };
  const model = { ...provider, model: 'gpt-5.5', pricing: [{
    ...totals, day: measuredDay, account_id: 'work', billing_mode: 'api', price_basis: 'recorded' as const,
    priced_as_of: '2026-11-01', cache_write_1h_tokens: 0, long_prompt: false,
  }] };
  const daily = Array.from({ length: 30 }, (_, i) => ({
    day: new Date(now - (29 - i) * 86_400_000).toISOString().slice(0, 10),
    ...(i === (historical ? 28 : 29) ? totals : { price_bases, events: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 0, cost_usd: 0 }),
  })).filter(d => !missing || d.day < '2026-11-14' || d.day === today);
  return {
    days: 30, scope: 'all', total_events: 2, total_input_tokens: 30, total_output_tokens: 20,
    total_cache_read_tokens: 50, total_cache_write_tokens: 0, total_tokens: 100, total_cost_usd: cost,
    providers: [provider], models: [model], daily,
    daily_models: daily.map(d => ({ ...d, provider: model.provider, model: model.model })),
    by_kind: [{ ...totals, feature: 'review', sessions: 1 }], session_count: 1,
    sessions: [{ ...model, workspace_id: workspace.id, workspace_name: workspace.name, session_id: 'run-1',
      kind: 'review', title: 'Release review', account_label: 'Work', last_active: measuredDay + ' 12:00:00.000' }],
  };
}

function budgets(): UsageBudgetStatus {
  const daily = summary(false).daily.slice(-7).map(({ day, cost_usd }) => ({ day, cost_usd, workspace_id: workspace.id }));
  return {
    config: {
      enforce: true, block_on_exceed: false, window_days: 30,
      providers: [{ provider: 'codex', monthly_usd: 100 }],
      workspaces: [{ workspace_id: workspace.id, monthly_usd: 100 }],
    },
    window_days: 30, as_of: today, rows: [
      { scope: 'workspace', key: workspace.id, label: workspace.name, spent_usd: 70, limit_usd: 100, exceeded: false, used_fraction: 0.7, warning: false, daily },
      { scope: 'provider', key: 'codex', label: 'Codex', spent_usd: 70, limit_usd: 100, exceeded: false, used_fraction: 0.7, warning: false },
    ],
  };
}

async function openUsage(page: Page, baseURL: string | undefined) {
  const state = {
    budgets: budgets(), missing: false, limits: cannedLimits(now) as LimitsResp,
    writes: [] as UsageBudgetConfig[], status: { ...USAGE_STATUS } as UsageStatus,
  };
  const ui = baseURL ?? process.env.OTTO_E2E_UI;
  if (!ui) throw new Error('Set OTTO_E2E_UI to the local Vite origin.');
  const origin = new URL(ui).origin;
  await page.clock.setFixedTime(now);
  await taskTheme(page);
  await page.addInitScript(id => Object.assign(localStorage, {
    otto_base: location.origin, otto_token: 'fixture', otto_workspace: id,
    otto_firstrun_dismissed: '1', otto_bar_pref: 'hidden',
  }), workspace.id);
  await page.routeWebSocket(/.*/, () => {});
  await page.route('**/*', route => {
    const req = route.request();
    const url = new URL(req.url());
    if (url.origin !== origin) return route.abort();
    if (!url.pathname.startsWith('/api/v1/')) return route.continue();
    const path = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown) => route.fulfill({ json });
    if (path === '/meta') return send({ needs_onboarding: false, version: 'fixture', tools: [], providers: ['codex'] });
    if (path === '/auth/me') return send({ user, real_user: user });
    if (path === '/auth/capabilities') return send({ capabilities: {} });
    if (path === '/workspaces') return send([workspace]);
    if (path === '/usage/status') return send(state.status);
    if (path === '/usage/summary') return send(summary(state.missing, state.budgets.rows[0].spent_usd, state.budgets.rows[0].historical_crossing));
    if (path === '/usage/limits') return send(state.limits);
    if (path === '/usage/budgets') {
      if (req.method() === 'PUT') {
        state.budgets.config = req.postDataJSON();
        state.writes.push(state.budgets.config);
      }
      return send(state.budgets);
    }
    return send([]);
  });
  await page.goto(origin + '/#/usage');
  await expect(page.getByTestId('usage-spend')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('budget-mode')).toHaveText('Warn only');
  await expect(page.getByTestId('usage-remaining')).toContainText('Work');
  return state;
}

async function refresh(page: Page) {
  await page.getByTestId('page-header').getByRole('button', { name: 'Refresh', exact: true }).click();
}

test('missing days pause projections until backfill and workspace caps require matching history', async ({ page, baseURL }) => {
  const state = await openUsage(page, baseURL);
  await page.getByRole('button', { name: 'Est. cost' }).click();
  const outlook = page.getByTestId('usage-month-outlook');
  const forecasts = page.getByTestId('budget-forecast');
  await expect(outlook).toContainText('on track for $170.00');
  await expect(outlook).toContainText('7 of 7 complete days');
  await expect(forecasts).toHaveText([/reaches cap in ~3 days/, /reaches cap in ~3 days/]);
  await expect(page.getByTestId('usage-spend')).toContainText('Recorded $70.00');
  await expect(page.getByTestId('usage-daily-details')).toContainText('$70.00 · recorded');
  await taskEvidence(page, 'qa_usage-forecast');

  state.missing = true;
  const harbor = state.budgets.rows[0];
  const own = harbor.daily!;
  harbor.daily = own.map(d => ({ ...d, workspace_id: 'foreign', cost_usd: 1_000 }));
  await refresh(page);
  await expect(outlook).toContainText('Forecast paused');
  await expect(outlook).toContainText('1 of 7 complete days');
  await expect(outlook).not.toContainText('on track');
  const details = page.getByTestId('usage-daily-details');
  await expect(details).toContainText('No reading for Nov 19');
  await page.getByLabel('Chart day').selectOption('2026-11-19');
  await expect(details).toContainText('No reading for Nov 19');
  await expect(details).not.toContainText('0 tokens');
  await page.getByLabel('Chart day').selectOption(today);
  await expect(forecasts).toHaveText([/30d window average \$2.33\/day · 0 of 7/, /1 of 7 complete days/]);
  await taskEvidence(page, 'qa_usage-missing');

  state.missing = false;
  harbor.daily = own;
  await refresh(page);
  await expect(outlook).toContainText('on track for $170.00');
  await expect(details).toContainText('$70.00 more than Nov 19');
  await expect(forecasts).toHaveText([/reaches cap in ~3 days/, /reaches cap in ~3 days/]);
});

test('sub-cap meter, exact crossing and historical overspend preserve enforcement intent', async ({ page, baseURL }) => {
  const state = await openUsage(page, baseURL);
  const row = state.budgets.rows[0];
  const meter = page.getByRole('meter', { name: 'Harbor spend' });
  state.budgets.config.task = { cap_usd: 15, reserve_usd: 2 };
  const setSpend = (value: number) => {
    for (const budget of state.budgets.rows) Object.assign(budget, {
      spent_usd: value, used_fraction: value / budget.limit_usd, exceeded: value >= budget.limit_usd,
      warning: value >= 0.8 * budget.limit_usd, daily: [],
    });
  };
  state.budgets.rows[1].limit_usd = state.budgets.config.providers[0].monthly_usd = 200;
  setSpend(99.6);
  await refresh(page);
  await expect(meter).toHaveAttribute('aria-valuetext', /99\.6% of budget .*Warn only/);
  await expect(page.getByTestId('usage-spend')).toContainText('Harbor budget 99.6 % used');
  await taskEvidence(page, 'qa_usage-near-cap');

  setSpend(100);
  await refresh(page);
  await expect(meter).toHaveAttribute('aria-valuetext', /100% of budget .*cap reached.*Warn only/);
  setSpend(102);
  Object.assign(row, { historical_crossing: true, today_usd: 0 });
  await refresh(page);
  await expect(meter).toHaveAttribute('aria-valuetext', /102% of budget .*2% over.*Warn only/);
  await expect(page.getByTestId('budget-historical')).toContainText('Today so far $0.');
  await page.getByRole('button', { name: 'Edit budgets' }).click();
  await expect(page.getByRole('combobox', { name: 'Workspace', exact: true })).toHaveValue(workspace.id);
  await page.getByRole('checkbox', { name: /Block new work/ }).check();
  await expect(page.getByRole('checkbox', { name: /Share a cap/ })).toBeChecked();
  await expect(page.getByLabel('Run cap ($)')).toHaveValue('15');
  const reserve = page.getByLabel('Reserve per step ($)');
  const save = page.getByRole('button', { name: 'Save budgets' });
  await reserve.fill('16');
  await reserve.blur();
  await expect(save).toBeDisabled();
  await expect(page.getByRole('dialog', { name: 'Budgets' }).getByText(/Set a positive cap/)).toBeVisible();
  await reserve.fill('2');
  await taskEvidence(page, 'qa_usage-editor', true);
  await save.click();
  await expect(page.getByText(/blocked immediately: Harbor/)).toBeVisible();
  await expect(page.getByText(/Each worker reserves \$2/)).toBeVisible();
  expect(state.writes).toEqual([]);
  await taskEvidence(page, 'qa_usage-confirm');
  await page.getByRole('button', { name: 'Enable blocking' }).click();
  await expect(meter).toHaveAttribute('aria-valuetext', /2% over.*Blocks new work at the cap/);
  expect(state.writes).toEqual([{ ...budgets().config, block_on_exceed: true,
    task: { cap_usd: 15, reserve_usd: 2 }, providers: [{ provider: 'codex', monthly_usd: 200 }] }]);
  await taskEvidence(page, 'qa_usage-blocking');
});

test('an elapsed reset hides the old balance until a fresh reading, then staleness removes pace', async ({ page, baseURL }) => {
  const state = await openUsage(page, baseURL);
  const primary = page.getByTestId('limits-window-primary');
  await expect(primary).toContainText('awaiting refresh');
  await expect(primary).toContainText(/Reported reset .*11:00 AM UTC.*Last observed .*7:00 AM UTC/);
  await expect(primary).not.toContainText('%');
  const account = state.limits.accounts[0];
  account.status = 'ok';
  account.taken_at = new Date(now).toISOString();
  Object.assign(account.windows[0], {
    left_percent: 20, used_percent: 80, resets_at: new Date(now + 2 * 3_600_000).toISOString(),
    reset_since_snapshot: false,
    pace: { since: new Date(now - 3_600_000).toISOString(), samples: 3, points_per_hour: 8, slow: 5, fast: 11 },
  });
  await refresh(page);
  await expect(primary).toContainText('8 points/h');
  await expect(primary).toContainText('0–10% left at reset');
  await expect(primary).toContainText('May run out before reset');
  await taskEvidence(page, 'qa_usage-pace', true);
  account.status = 'stale';
  await refresh(page);
  await expect(primary).toContainText('was 20% left');
  await expect(primary).not.toContainText('points/h');
});

test('assigned and unassigned turns reconcile and missing final counts filter by login', async ({ page, baseURL }) => {
  const state = await openUsage(page, baseURL);
  state.status.tailer = { state: 'running' };
  state.status.scan = { last_pass: now / 1000, last_full: now / 1000 - 180, failed: false, held: 1, awaiting_owner: 1, pending_seconds: 45 };
  await refresh(page);
  await expect(page.getByText(/All accounts · Delivery pending/)).toContainText('Journal waiting 45');
  const groups = [{ key: 'PR-75', tokens: 70, cost_usd: 49, sessions: 1 }, { key: '', tokens: 30, cost_usd: 21, sessions: 1 }];
  const ended = new Date(now).toISOString();
  const common = { provider: 'codex', session_id: 'run-1', account_id: 'work' };
  await page.route('**/api/v1/usage/attribution?*', route => {
    const query = new URL(route.request().url()).searchParams;
    if (query.get('otto_only') !== 'true' || query.get('days') !== '30') return route.fulfill({ status: 400 });
    if (query.get('by') !== 'pr') return route.fulfill({ json: [] });
    if (query.get('detail') === 'coverage') return route.fulfill({ json: {
      observations: [
        { ...common, ended, surface: 'thread', state: 'missing_final', known_tokens: 100, turn_id: 'last-turn' },
        { ...common, ended, surface: 'thread', state: 'zero', known_tokens: 0, turn_id: 'empty-turn', session_id: 'run-2', account_id: 'home' },
      ], truncated: false,
    } });
    if (query.get('detail') === 'events') {
      const group = groups.find(g => g.key === query.get('key'));
      if (!group) return route.fulfill({ status: 400 });
      return route.fulfill({ json: { more: false, events: [{
        ...common, tokens: group.tokens, cost_usd: group.cost_usd, model: 'gpt-5.5', kind: 'review',
        workspace_id: workspace.id, recorded: ended, record_id: group.key ? 'retry-1' : 'unknown-1',
        retry: group.key ? { attempt: 2, node: 'Review', run_id: 'workflow-1' } : undefined,
      }] } });
    }
    return route.fulfill({ json: groups });
  });
  await page.getByTestId('usage-where-work').click();
  const panel = page.getByRole('region', { name: 'Usage by work item', exact: true });
  await panel.getByLabel('Group by').selectOption('pr');
  await expect(panel).toContainText('70 assigned + 30 unassigned = 100 measured tokens');
  await panel.getByRole('button', { name: 'PR-75', exact: true }).click();
  const evidence = panel.getByRole('region', { name: 'Usage evidence' });
  await expect(evidence).toContainText('70 tokens');
  await expect(evidence.getByText(/Retry · Attempt 2/)).toHaveCount(1);
  await evidence.scrollIntoViewIfNeeded();
  await taskEvidence(page, 'qa_usage-retry');
  const unassigned = panel.getByRole('button', { name: 'Unassigned', exact: true });
  await unassigned.click();
  await expect(evidence).toContainText('30 tokens');
  await expect(evidence).not.toContainText('Retry');
  await unassigned.click();
  await panel.getByRole('button', { name: 'Check closed sessions' }).click();
  await expect(evidence).toContainText('1 confirmed zero final count · 1 with gaps');
  await evidence.getByLabel('Account').selectOption({ label: 'codex · work' });
  await expect(evidence).toContainText('Incomplete final count');
  await expect(evidence).toContainText('last-turn');
  await expect(evidence).toContainText('100 known tokens');
  await evidence.scrollIntoViewIfNeeded();
  await taskEvidence(page, 'qa_usage-gaps');
  await evidence.getByLabel('Account').selectOption({ label: 'codex · home' });
  await expect(evidence).toContainText('1 confirmed zero final count · 0 with gaps');
  await expect(evidence).not.toContainText('last-turn');
});

test('unattended reserve uses the chosen login and clips at reset, with no pace for missing readings', async ({ page, baseURL }) => {
  await openUsage(page, baseURL);
  const at = (minutes: number) => new Date(now + minutes * 60_000).toISOString();
  const pace = { since: at(-60), samples: 3, points_per_hour: 8, slow: 5, fast: 10 };
  const status: UnattendedStatus = {
    config: null, checked_at: at(0), paused_reason: null, valid_until: null,
    windows: [
      { login: 'work', window: 'weekly', label: 'Work · Weekly', left_percent: 50, observed_at: at(0), resets_at: at(120), current: true, pace },
      { login: 'home', window: 'weekly', label: 'Home · Weekly', left_percent: 41, observed_at: at(0), resets_at: at(6), current: true, pace: { ...pace, fast: 20 } },
      { login: 'home', window: 'primary', label: 'Home · 5-hour', left_percent: 90, observed_at: at(-35), resets_at: at(120), current: false },
      { login: 'work', window: 'primary', label: 'Work · 5-hour', left_percent: null, observed_at: null, resets_at: null, current: false },
    ],
  };
  await page.route('**/api/v1/usage/budgets/unattended', r => r.fulfill({ json: status }));
  await page.getByRole('button', { name: 'Unattended work' }).click();
  const window = page.getByLabel('Subscription window');
  const outlook = page.getByTestId('reserve-outlook');
  await window.selectOption({ label: 'Work · Weekly' });
  await expect(outlook).toContainText('45% left in 30 min · 5 points above reserve');
  await page.getByLabel('Check interval').selectOption({ label: '15 minutes' });
  await expect(outlook).toContainText('47.5% left in 15 min · 7.5 points above reserve');
  await window.selectOption({ label: 'Home · Weekly' });
  await expect(outlook).toContainText('39% left by reset · reserve at risk');
  await expect(outlook).not.toContainText('$');
  await taskEvidence(page, 'qa_usage-reserve', true);
  for (const label of ['Home · 5-hour', 'Work · 5-hour']) {
    await window.selectOption({ label });
    await expect(outlook).toHaveText('Hold new starts until a fresh reading arrives for this window.');
  }
  await taskEvidence(page, 'qa_usage-hold');
});

test('cost estimate stays lazy and exposes the matching mix only after a successful retry', async ({ page, baseURL }) => {
  await openUsage(page, baseURL);
  const requests: unknown[] = [];
  await page.route('**/api/v1/usage/forecast', route => {
    requests.push(route.request().postDataJSON());
    return route.fulfill({ json: requests.length === 1
      ? { projected_cost_usd: 0, basis: 'no recent measured runs in 30 days · estimate unavailable' }
      : { projected_cost_usd: 0.42, basis: '2 matching runs in 30 days · 100000 tokens · 10.0% input, 10.0% output, 80.0% cache reads, 0.0% writes · 2026-11-01 · observed range $0.320000–$0.520000' } });
  });
  await page.getByTestId('usage-where-feature').click();
  expect(requests).toHaveLength(0);
  await page.getByRole('button', { name: 'Est. cost' }).click();
  const where = page.getByTestId('usage-where');
  await expect(where).toContainText('estimate unavailable');
  await where.getByRole('button', { name: 'Retry' }).click();
  await where.getByText(/Next agent run on Codex ≈ \$0.42/).click();
  await expect(where).toContainText('2 matching runs');
  await expect(where).toContainText('80.0% cache reads');
  await expect(where).toContainText('observed range $0.320000–$0.520000');
  expect(requests).toEqual(Array(2).fill({ feature: 'agent', provider: 'codex' }));
  await taskEvidence(page, 'qa_usage-mix');
});
