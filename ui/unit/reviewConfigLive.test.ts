import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// The "Configure review agents" dialog follows the saved config while it is
// open, and never drops what a person typed.
const url = new URL('../src/modules/git/ReviewConfigModal.svelte', import.meta.url);
const cfg = (name: string) => ({ agents: [{ name }], summarizer: {}, custom_presets: [] });

function dialog(over: Record<string, unknown> = {}) {
  let saved = { global: cfg('g1'), binding: { scope: 'global', preset_id: null, config: cfg('g1') } as Record<string, unknown> };
  const seeded: string[] = [];
  let dirty = false;
  const s = componentFunctions(url, ['syncSaved', 'showSaved', 'presetPicked'], {
    repoId: 'r1', disposed: false, configLoading: false, configSaving: false, configScope: 'global',
    globalCfg: cfg('g1'), repoCfg: { scope: 'global', preset_id: null, config: cfg('g1') }, namedPresets: [], selectedPresetId: '', editPresets: [],
    scopeDrafts: { global: null, repo: null }, changedElsewhere: { global: false, repo: false },
    isCurrentScopeDirty: () => dirty,
    seedEditFields: (c: { agents: { name: string }[] }) => { seeded.push(c.agents[0].name); },
    normalizeReviewAgent: (a: unknown) => a, defaultAgentProvider: () => 'claude',
    api: { bg: { get: async (u: string) => (u.endsWith('/presets') ? [] : u.endsWith('/review-config') ? saved.binding : saved.global) } },
    ...over,
  });
  return { s, seeded, save: (n: typeof saved) => { saved = n; }, edit: (v: boolean) => { dirty = v; } };
}

test('an untouched dialog follows a config saved elsewhere', async () => {
  const d = dialog();
  d.save({ global: cfg('g2'), binding: { scope: 'global', preset_id: null, config: cfg('g2') } });
  await d.s.syncSaved();
  assert.deepEqual(d.seeded, ['g2']);
  assert.equal(d.s.changedElsewhere.global, false);
});

test('unsaved edits stay, with a notice; the saved one is a click away', async () => {
  const d = dialog();
  d.edit(true);
  d.save({ global: cfg('g2'), binding: { scope: 'global', preset_id: null, config: cfg('g2') } });
  await d.s.syncSaved();
  assert.deepEqual(d.seeded, []);
  assert.equal(d.s.changedElsewhere.global, true);
  d.s.showSaved();
  assert.deepEqual(d.seeded, ['g2']);
  assert.equal(d.s.changedElsewhere.global, false);
});

test('an unrelated settings change touches nothing', async () => {
  const d = dialog();
  await d.s.syncSaved();
  assert.deepEqual(d.seeded, []);
  assert.equal(d.s.changedElsewhere.global, false);
});

test('a preset picked but not saved counts as an edit; edits in the other tab are flagged too', async () => {
  const d = dialog({ configScope: 'repo', selectedPresetId: 'p9', scopeDrafts: { global: { cfg: cfg('mine'), presetId: '' }, repo: null } });
  d.save({ global: cfg('g2'), binding: { scope: 'repo', preset_id: null, config: cfg('r2') } });
  await d.s.syncSaved();
  assert.deepEqual(d.seeded, []);
  assert.deepEqual({ ...d.s.changedElsewhere }, { global: true, repo: true });
});
