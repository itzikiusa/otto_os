import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

// The "Configure review agents" dialog follows the saved config while it is
// open, and never drops what a person typed.
const url = new URL('../src/modules/git/ReviewConfigModal.svelte', import.meta.url);
const cfg = (name: string, presets: string[] = []) => ({ agents: [{ name }], summarizer: {}, custom_presets: presets.map((n) => ({ name: n })) });

function dialog(over: Record<string, unknown> = {}) {
  let saved = { global: cfg('g1'), binding: { scope: 'global', preset_id: null, config: cfg('g1') } as Record<string, unknown> };
  const seeded: string[] = [];
  let dirty = false;
  const s = componentFunctions(url, ['syncSaved', 'showSaved', 'presetPicked', 'persistPresets', 'presetsOf'], {
    repoId: 'r1', disposed: false, configLoading: false, configSaving: false, configScope: 'global',
    globalCfg: cfg('g1'), repoCfg: { scope: 'global', preset_id: null, config: cfg('g1') }, namedPresets: [], selectedPresetId: '', editPresets: [],
    presetWrite: Promise.resolve(), syncProviders: (a: unknown) => a, toastError() {},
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

const names = (s: Record<string, any>) => Array.from(s.editPresets, (p: any) => p.name);

test('a preset saved elsewhere joins the list on every tab, so the next save keeps it', async () => {
  for (const over of [{ configScope: 'repo' }, { configScope: 'global' }]) {
    const d = dialog(over);
    d.edit(over.configScope === 'global');
    d.save({ global: cfg('g1', ['theirs']), binding: { scope: 'global', preset_id: null, config: cfg('g1', ['theirs']) } });
    await d.s.syncSaved();
    assert.deepEqual(names(d.s), ['theirs'], over.configScope);
  }
});

test('a read that began before a preset was saved here never takes it away', async () => {
  const gate = deferred<void>();
  let first = true;
  let global = cfg('g1');
  const d = dialog({ api: {
    put: async (_u: string, next: ReturnType<typeof cfg>) => { global = next; },
    bg: { get: async (u: string) => {
      if (u.endsWith('/presets')) return [];
      if (u.endsWith('/review-config')) return { scope: 'global', preset_id: null, config: cfg('g1') };
      const answer = global;
      if (first) { first = false; await gate.promise; }
      return answer;
    } },
  } });
  const reading = d.s.syncSaved();
  for (let i = 0; i < 10; i++) await Promise.resolve();
  d.s.editPresets = [{ name: 'mine' }];
  await d.s.persistPresets(d.s.editPresets);
  gate.resolve();
  await reading;
  assert.deepEqual(names(d.s), ['mine']);
  assert.deepEqual(Array.from(d.s.globalCfg.custom_presets, (p: any) => p.name), ['mine']);
});

test('two presets saved quickly: the first answer does not take the second one off the list', async () => {
  const puts: ReturnType<typeof deferred<void>>[] = [];
  const d = dialog({ api: { put: () => { const p = deferred<void>(); puts.push(p); return p.promise; } } });
  d.s.editPresets = [{ name: 'a' }];
  const a = d.s.persistPresets(d.s.editPresets);
  d.s.editPresets = [{ name: 'a' }, { name: 'b' }];
  const b = d.s.persistPresets(d.s.editPresets);
  puts[0].resolve();
  await a;
  assert.deepEqual(names(d.s), ['a', 'b'], 'a third change made now is built on both');
  puts[1].resolve();
  await b;
  assert.deepEqual(names(d.s), ['a', 'b']);
});
