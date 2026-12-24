// Export file names follow the period ON SCREEN (summary.days), not a newer
// period still loading or failed (usage.days) — R2-005.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const shown = { days: 7, providers: [{ provider: 'claude' }], models: [], by_kind: [], sessions: [] };

test('the usage page names the summary and daily exports by the period shown', async () => {
  const said: string[] = [];
  const usage = { exportName: (group: string, ext = 'csv') => `otto-${group}-${shown.days}d-otto-2026-12-12.${ext}`, days: 180, summary: shown, exportSummaryJson: async () => true, exportDailyCsv: async () => true };
  const toasts = { success: (_t: string, body: string) => said.push(body) };
  const f = componentFunctions(new URL('../src/modules/usage/UsagePage.svelte', import.meta.url), ['exportSummary', 'exportDaily'], { usage, toasts });
  const summary = f.exportSummary();
  const daily = f.exportDaily();
  assert.deepEqual(said, [], 'Do not confirm until the Save sheet resolves');
  await Promise.all([summary, daily]);
  assert.deepEqual(said, ['otto-usage-summary-7d-otto-2026-12-12.json', 'otto-usage-daily-7d-otto-2026-12-12.csv']);
});

test('Where it went names its exports — the attribution CSV too — by the period shown', () => {
  const written: string[] = [];
  const usage = { exportName: (group: string, ext = 'csv') => `otto-${group}-${shown.days}d-otto-2026-12-12.${ext}`, days: 180, exportProvidersCsv() {}, exportRows: (_rows: unknown, file: string) => written.push(file) };
  const state = {
    summary: shown, usage, day: '', usageUi: { where: 'provider' }, attrRows: [{ key: 'x', cost_usd: 1, tokens: 2, sessions: 1 }], attrDim: 'origin',
    DIM_LABELS: { origin: 'Origin' },
  };
  const f = componentFunctions(new URL('../src/modules/usage/WhereItWent.svelte', import.meta.url), ['exportShown', 'exportName'], state);
  assert.equal(f.exportShown().file, 'otto-usage-providers-7d-otto-2026-12-12.csv');
  state.usageUi.where = 'work';
  assert.equal(f.exportShown().file, 'otto-attribution-origin-7d-otto-2026-12-12.csv');
  assert.deepEqual(written, ['otto-attribution-origin-7d-otto-2026-12-12.csv']);
});

test('canceling a Usage export is distinct from an empty view or a completed save', async () => {
  const said: string[] = [];
  const usage = {
    summary: shown,
    exportName: () => 'shown.csv',
    exportSummaryJson: async () => false,
    exportDailyCsv: async () => false,
  };
  const f = componentFunctions(new URL('../src/modules/usage/UsagePage.svelte', import.meta.url),
    ['exportSummary', 'exportDaily', 'exportShown'], {
      usage, settledScopeLabel: 'December',
      overview: { exportShown: () => ({ file: 'shown.csv', saved: Promise.resolve(false) }) },
      toasts: { success: (message: string) => said.push(message), info: (message: string) => said.push(message) },
    });
  await Promise.all([f.exportSummary(), f.exportDaily(), f.exportShown()]);
  assert.deepEqual(said, []);
  f.overview.exportShown = () => null;
  await f.exportShown();
  assert.deepEqual(said, ['Nothing to export in this view yet']);
  f.overview.exportShown = () => ({ file: 'shown.csv', saved: Promise.resolve(true) });
  const saving = f.exportShown();
  f.settledScopeLabel = 'January';
  await saving;
  assert.equal(said[1], 'Exported December as CSV');
});
