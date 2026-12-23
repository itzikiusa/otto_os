// Unit tests for Usage perf/UX/state/a11y fixes:
// - calendarDayRange zero-fill for daily charts
// - rolling-window aging budget forecasts
// - limitReachedShown reconciled against exhausted windows' reset times
// - WhereItWent provider-filtered model export + non-admin work-view normalization
// - BudgetsEditor effective blocking transition + submitted-cap preview
// - OttoTelemetryStore.toggleEnabled preserving unrelated unsaved draft edits
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { calendarDayRange } from '../src/modules/usage/calendarDays.ts';
import { computeBudgetForecast } from '../src/modules/usage/budgetForecast.ts';
import { limitReachedShown } from '../src/modules/usage/limitsText.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import type { WindowLimit } from '../src/lib/api/types/usage-limits.ts';

const MIN = 60_000;
const HOUR = 60 * MIN;
const NOW = Date.parse('2026-12-03T12:00:00Z');
const iso = (t: number) => new Date(t).toISOString();

function win(over: Partial<WindowLimit> = {}): WindowLimit {
  return {
    id: 'primary',
    name: '5-hour',
    window_minutes: 300,
    used_percent: 13,
    left_percent: 87,
    resets_at: iso(NOW + 2 * HOUR),
    reset_since_snapshot: false,
    ...over,
  };
}

test('calendarDayRange fills intervening zero-use dates across the requested window', () => {
  assert.deepEqual(calendarDayRange(7, [], '2026-12-03'), []);

  // Monday and Friday with zero-use days between them must NOT appear adjacent.
  const live = calendarDayRange(7, ['2026-11-30', '2026-12-04'], '2026-12-04');
  assert.equal(live.length, 7);
  assert.equal(live[0], '2026-11-28');
  assert.equal(live[live.length - 1], '2026-12-04');
  assert.equal(live.indexOf('2026-12-04') - live.indexOf('2026-11-30'), 4);

  // Historical snapshot anchors cleanly to the latest observed day.
  const hist = calendarDayRange(7, ['2026-10-01', '2026-10-05'], '2026-12-03');
  assert.equal(hist.length, 7);
  assert.equal(hist[0], '2026-09-29');
  assert.equal(hist[hist.length - 1], '2026-10-05');
  assert.ok(hist.includes('2026-10-02') && hist.includes('2026-10-03') && hist.includes('2026-10-04'));
});

test('computeBudgetForecast accounts for spend aging out of the rolling window', () => {
  // Steady $3.30/day across all 30 days ($99 total against $100 cap):
  // $3.30 expires each day as $3.30 is added, so it stays on track.
  const steady30 = Array.from({ length: 30 }, (_, i) => ({
    day: new Date(Date.UTC(2026, 10, 4 + i)).toISOString().slice(0, 10),
    provider: 'claude',
    cost_usd: 3.3,
  }));
  const steadyFc = computeBudgetForecast(
    { scope: 'provider', key: 'claude', spent_usd: 99, limit_usd: 100, exceeded: false },
    { windowDays: 30, summaryDays: 30, dailyModels: steady30 },
  );
  assert.equal(steadyFc?.tone, 'ok');
  assert.equal(steadyFc?.daysUntilCap, null);
  assert.match(steadyFc?.label ?? '', /^On track/);

  // Same steady spend when UI is currently viewing a 7d summary window:
  // older spend ($99 - 7*3.30 = $75.90 across 23 days = $3.30/day) also rolls off.
  const steady7Summary = computeBudgetForecast(
    { scope: 'provider', key: 'claude', spent_usd: 99, limit_usd: 100, exceeded: false },
    { windowDays: 30, summaryDays: 7, dailyModels: steady30.slice(-7) },
  );
  assert.equal(steady7Summary?.tone, 'ok');
  assert.equal(steady7Summary?.daysUntilCap, null);
  assert.match(steady7Summary?.label ?? '', /^On track/);

  // Accelerating spend: first 23 days at $2/day ($46), last 7 days at $6.29/day ($44.03) -> $90.03 total.
  // Net delta = +$4.29/day -> crosses $100 in ~2.33 days (~3 days, warn).
  const accel = Array.from({ length: 30 }, (_, i) => ({
    day: new Date(Date.UTC(2026, 10, 4 + i)).toISOString().slice(0, 10),
    provider: 'claude',
    cost_usd: i < 23 ? 2 : 6.29,
  }));
  const accelFc = computeBudgetForecast(
    { scope: 'provider', key: 'claude', spent_usd: 90.03, limit_usd: 100, exceeded: false },
    { windowDays: 30, summaryDays: 30, dailyModels: accel },
  );
  assert.equal(accelFc?.tone, 'warn');
  assert.ok(accelFc?.daysUntilCap != null && accelFc.daysUntilCap > 2 && accelFc.daysUntilCap < 3);

  // Huge old spike on day 1 ($40) rolling off tomorrow drops rolling total to ~$60,
  // pushing crossing out to ~12 days (ok) instead of ~1 day (warn/bad).
  const spike = Array.from({ length: 30 }, (_, i) => ({
    day: new Date(Date.UTC(2026, 10, 4 + i)).toISOString().slice(0, 10),
    provider: 'claude',
    cost_usd: i === 0 ? 40 : i === 29 ? 27 : 1,
  }));
  const spikeFc = computeBudgetForecast(
    { scope: 'provider', key: 'claude', spent_usd: 95, limit_usd: 100, exceeded: false },
    { windowDays: 30, summaryDays: 30, dailyModels: spike },
  );
  assert.equal(spikeFc?.tone, 'ok');
  assert.ok(spikeFc?.daysUntilCap != null && spikeFc.daysUntilCap > 10);
});

test('limitReachedShown clears after exhausted windows pass their reset even on a fresh snapshot', () => {
  const exhaustedReset = win({ id: '5h', used_percent: 100, left_percent: 0, resets_at: iso(NOW - 2 * MIN) });
  // Fresh snapshot, exhausted window already passed reset -> NOT blocked.
  assert.equal(limitReachedShown({ limit_reached: 'usage_limit_exceeded', windows: [exhaustedReset] }, false, NOW), false);
  // Fresh snapshot with a healthy weekly window + an exhausted 5h window that reset -> NOT blocked.
  const weeklyOk = win({ id: '7d', used_percent: 40, left_percent: 60, resets_at: iso(NOW + 48 * HOUR) });
  assert.equal(
    limitReachedShown({ limit_reached: 'usage_limit_exceeded', windows: [exhaustedReset, weeklyOk] }, false, NOW),
    false,
  );
  // Fresh snapshot with an exhausted window that has NOT reset yet -> still blocked.
  const exhaustedActive = win({ id: '5h', used_percent: 100, left_percent: 0, resets_at: iso(NOW + 10 * MIN) });
  assert.equal(limitReachedShown({ limit_reached: 'usage_limit_exceeded', windows: [exhaustedActive] }, false, NOW), true);
  // Fallback for provider with no reset timestamp on exhausted window -> still blocked while fresh.
  const noReset = win({ id: '5h', used_percent: 100, left_percent: 0, resets_at: null });
  assert.equal(limitReachedShown({ limit_reached: 'usage_limit_exceeded', windows: [noReset] }, false, NOW), true);
});

test('WhereItWent model export respects the selected provider and normalizes non-admin work view', () => {
  const exported: { rows: unknown[]; file: string }[] = [];
  let allModelsCalled = 0;
  let providersCalled = 0;
  const models = [
    { provider: 'claude', model: 'sonnet', events: 2, input_tokens: 10, output_tokens: 5, cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 15, cost_usd: 0.1 },
    { provider: 'codex', model: 'gpt-5', events: 3, input_tokens: 20, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 30, cost_usd: 0.2 },
  ];
  const state = {
    admin: true, day: '',
    summary: { days: 7, providers: [{ provider: 'claude' }], models, by_kind: [], sessions: [] },
    usage: {
      exportName: (group: string) => `otto-${group}-7d-otto-2026-12-12.csv`,
      exportModelsCsv: () => { allModelsCalled++; },
      exportProvidersCsv: () => { providersCalled++; },
      exportRows: (rows: unknown[], file: string) => exported.push({ rows, file }),
    },
    usageUi: { where: 'model', modelProvider: 'codex' },
    matchingModels: models, needle: '',
    attrRows: [],
    attrDim: 'origin',
    DIM_LABELS: { origin: 'Origin' },
  };
  const f = componentFunctions(new URL('../src/modules/usage/WhereItWent.svelte', import.meta.url), ['exportShown', 'exportName', 'selectedModelProvider'], state);

  assert.equal(f.exportShown().file, 'otto-usage-models-codex-7d-otto-2026-12-12.csv');
  assert.equal(allModelsCalled, 0);
  assert.equal(exported.length, 1);
  assert.equal(exported[0].rows.length, 1);
  assert.equal((exported[0].rows[0] as { provider: string }).provider, 'codex');

  // Stale provider filter not present in models falls back to exporting all models.
  state.usageUi.modelProvider = 'grok';
  assert.equal(f.exportShown().file, 'otto-usage-models-7d-otto-2026-12-12.csv');
  assert.equal(allModelsCalled, 1);

  // Non-admin with remembered `work` view normalizes to `provider`.
  const nonAdminF = componentFunctions(new URL('../src/modules/usage/WhereItWent.svelte', import.meta.url), ['exportShown', 'exportName'], {
    ...state,
    admin: false,
    usageUi: { where: 'work', modelProvider: 'all' },
  });
  assert.equal(nonAdminF.exportShown().file, 'otto-usage-providers-7d-otto-2026-12-12.csv');
  assert.equal(providersCalled, 1);
});

test('BudgetsEditor confirms re-enabling enforcement when block_on_exceed was saved off and previews submitted caps', async () => {
  const asks: string[] = [];
  let saved = 0;

  const page = componentFunctions(
    new URL('../src/modules/usage/BudgetsEditor.svelte', import.meta.url),
    ['saveBudgets'],
    {
      onclose: () => {},
      budgetValidation: '',
      budgetsDirty: true,
      budgetCfg: {
        enforce: true,
        block_on_exceed: true,
        window_days: 30,
        // Lowered ws-1 cap from $100 to $20 (spent_usd is $50 -> newly exceeded!)
        // Raised ws-2 cap from $10 to $200 (spent_usd is $30 -> no longer exceeded!)
        workspaces: [
          { workspace_id: 'ws-1', monthly_usd: 20 },
          { workspace_id: 'ws-2', monthly_usd: 200 },
        ],
        providers: [],
      },
      usage: {
        savingBudgets: false,
        budgets: {
          // block_on_exceed was ALREADY saved as true while enforce was false!
          config: { enforce: false, block_on_exceed: true, window_days: 30, workspaces: [], providers: [] },
          rows: [
            { scope: 'workspace', key: 'ws-1', spent_usd: 50, limit_usd: 100, exceeded: false },
            { scope: 'workspace', key: 'ws-2', spent_usd: 30, limit_usd: 10, exceeded: true },
          ],
        },
        summary: { days: 30, providers: [] },
        saveBudgets: async () => {
          saved++;
          return true;
        },
      },
      wsName: (id: string) => (id === 'ws-1' ? 'Alpha' : 'Beta'),
      confirmer: {
        ask: async (msg: string) => {
          asks.push(msg);
          return false;
        },
      },
    },
  );

  await page.saveBudgets();
  assert.equal(asks.length, 1, 're-enabling enforce with saved block_on_exceed must confirm');
  assert.match(asks[0], /Alpha/, 'newly exceeded submitted cap must be named');
  assert.doesNotMatch(asks[0], /Beta/, 'raised cap above current spend must not be listed as exceeded');
  assert.equal(saved, 0);
});

test('OttoTelemetryStore.toggleEnabled submits last saved config and preserves unrelated draft edits', async () => {
  const puts: unknown[] = [];
  const savedCfg = { enabled: false, retention_days: 14, max_rows: 100000 };
  let serverCfg = { ...savedCfg };

  const mod = loadSource(new URL('../src/modules/usage/ottoTelemetryStore.svelte.ts', import.meta.url), {
    '../../lib/announce.svelte': { announce() {} },
    '../../lib/api/client': {
      api: {
        get: async (path: string) => {
          if (path === '/telemetry/config') return { ...serverCfg };
          if (path === '/telemetry/status') return { enabled: serverCfg.enabled, collector_ready: false };
          if (path.startsWith('/telemetry/overview')) return { operations: [] };
          return [];
        },
        put: async (_path: string, body: Record<string, unknown>) => {
          puts.push(body);
          serverCfg = { ...serverCfg, ...(body as typeof savedCfg) };
          return { ...serverCfg };
        },
      },
    },
    '../../lib/loadError': { loadErrorText: String },
    '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}` },
    '../../lib/poll': { pollWhileVisible: () => ({ stop() {} }) },
    '../../lib/pageActive.svelte': { syncPollerWithPageActive: () => () => {} },
    '../../lib/telemetryBoot': { telemetrySettingsChanged() {} },
  });

  const store = mod.ottoTelemetry;
  await store.load(true);
  assert.equal(store.dirty, false);

  // User makes an unrelated draft edit to retention_days (unsaved).
  store.config = { ...store.config, retention_days: 60 };
  assert.equal(store.dirty, true);

  // Toggling collection must NOT commit retention_days=60, and must preserve it in the draft.
  await store.toggleEnabled(true);
  assert.equal(puts.length, 1);
  assert.equal((puts[0] as { enabled: boolean; retention_days: number }).enabled, true);
  assert.equal((puts[0] as { enabled: boolean; retention_days: number }).retention_days, 14);
  assert.equal(store.config.enabled, true);
  assert.equal(store.config.retention_days, 60);
  assert.equal(store.dirty, true, 'unrelated draft edit must remain dirty after toggling collection');
});

test('provider pace counts every calendar day through the budget snapshot, including a quiet week', () => {
  const dailyModels = Array.from({ length: 7 }, (_, i) => ({
    day: new Date(Date.UTC(2026, 10, 15 + i)).toISOString().slice(0, 10), provider: 'codex', cost_usd: 70,
  }));
  const row = { scope: 'provider', key: 'codex', spent_usd: 490, limit_usd: 500, exceeded: false };
  const idle = computeBudgetForecast(row, { windowDays: 30, asOf: '2026-12-12', dailyModels });
  assert.equal(idle?.dailyPaceUsd, 0);
  assert.equal(idle?.daysUntilCap, null);
  const active = computeBudgetForecast(row, {
    windowDays: 30, asOf: '2026-12-12',
    dailyModels: [...dailyModels, { day: '2026-12-10', provider: 'codex', cost_usd: 7 }],
  });
  assert.equal(active?.dailyPaceUsd, 1);
});
