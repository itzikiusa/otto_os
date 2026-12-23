// The Security page follows scans, reviews and settings changed in another window (live
// updates, B/I5): in the background, never lost, and never over settings being edited.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ReportCue } from '../src/modules/ide/security/reportCue.ts';
import { formKey, formSettings, settingsForm, settingsStep } from '../src/modules/ide/security/settingsForm.ts';
import { componentFunctions } from './componentFunctions.ts';
import type { ProjectScans } from '../src/lib/api/types/ide-security.ts';

const page = new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url);
const signal = new AbortController().signal;
const saved = (memory = 1024, cron = '0 9 * * *'): ProjectScans => ({
  settings: { checks: ['sast', 'secret'], excludes: ['gen/**'], parallelism: 1, memory_mib: memory, timeout_secs: 180 },
  schedule: { cron, timezone: 'UTC', next_runs: ['2026-12-23T09:00:00Z'] },
  scans: [], baseline: null, engine: null, opengrep: null, nuclei: null,
});

test('a change elsewhere is read once in the background, and again when that read failed', async () => {
  let polls = 0, fail = true, reads = 0;
  const cue = new ReportCue(() => { polls++; }, async () => { reads++; if (fail) throw new Error('offline'); });
  assert.equal(cue.owed, false);
  cue.settled();
  assert.equal(polls, 0, 'nothing owed: an action that ends asks for nothing');
  cue.mark();
  assert.equal(polls, 1);
  assert.equal(await cue.take(signal), false, 'false makes the poller back off');
  assert.equal(cue.owed, true);
  cue.settled();
  assert.equal(polls, 2, 'a change that came in while an action ran is read when it ends');
  fail = false;
  assert.equal(await cue.take(signal), true);
  assert.equal(cue.owed, false);
  assert.equal(reads, 2);
});

test('a change that lands during the read is read again', async () => {
  const cue: ReportCue = new ReportCue(() => {}, async () => { cue.mark(); });
  cue.mark();
  await cue.take(signal);
  assert.equal(cue.owed, true);
});

function securityPage(get: (path: string) => Promise<unknown>, over: Record<string, unknown> = {}) {
  const read: string[] = [];
  const state = componentFunctions(page, ['refresh', 'resetSettings', 'followSettings', 'saveSettings', 'action'], {
    auth: { me: { id: 'owner' } }, ws: { currentId: 'w' }, projectId: 'p', base: '/security', alive: true, request: 0,
    active: { status: 'running' }, overview: saved(), detail: { scan: { id: 's1', status: 'completed' } }, selected: 's1', settings: null, savedKey: '',
    showSettings: false, savedElsewhere: false, excludes: '', cron: '', timezone: '', schedulePreview: null, reachFilter: 'all', limit: 1, groups: [], quick: {},
    editorReport: { last: undefined, invalidate() {}, update: async () => {} }, reportReturn: { restore: () => null }, quickFilters: { change() {} },
    chooseReport: (scans: unknown[]) => scans[0], latestFileScan: () => undefined, scanDetailChanged: () => false,
    readScanDetail: async () => { read.push('detail'); return { scan: { id: 's1', status: 'completed' }, triaged: true }; },
    clearSnippetCache() {}, onDiagnostics() {}, loadErrorText: String, error: '', loading: false,
    settingsForm, formKey, formSettings, settingsStep, acting: false, api: { get: (path: string) => { read.push(path); return get(path); } }, ...over,
  });
  return { state, read };
}

test('a cue reads the whole report, and a failed one shows no error', async () => {
  const scans = [{ id: 's1', status: 'completed' }];
  const ok = securityPage(async () => ({ ...saved(), scans }));
  await ok.state.refresh(undefined, signal, true);
  assert.deepEqual(ok.read, ['/security', 'detail'], 'a review does not change the scan, so its detail is read again');
  assert.equal(ok.state.detail.triaged, true);
  const down = securityPage(async () => { throw new Error('offline'); });
  await assert.rejects(down.state.refresh(undefined, signal, true), /offline/);
  assert.equal(down.state.error, '');
  assert.equal(down.state.overview.settings.memory_mib, 1024, 'the last report stays');
  await down.state.refresh();
  assert.match(down.state.error, /offline/, 'the person asked: say so');
});

test('settings saved elsewhere show in an unedited form and never replace edits', () => {
  const { state } = securityPage(async () => saved(), { showSettings: true });
  state.resetSettings(saved());
  state.followSettings(saved(2048));
  assert.equal(state.settings.memory_mib, 2048);
  state.excludes = 'mine/**';
  state.followSettings(saved(2048));
  assert.equal(state.savedElsewhere, false, 'the same version read again');
  state.followSettings(saved(4096, '0 1 * * *'));
  assert.deepEqual([state.excludes, state.settings.memory_mib, state.cron, state.savedElsewhere], ['mine/**', 2048, '0 9 * * *', true]);
  state.resetSettings(saved(4096, '0 1 * * *'));
  assert.deepEqual([state.excludes, state.settings.memory_mib, state.cron, state.savedElsewhere], ['gen/**', 4096, '0 1 * * *', false]);
});

test('settings typed after a save whose refresh failed are not replaced by the next one', async () => {
  let down = true;
  const stored = saved(2048);
  const { state } = securityPage(async () => { if (down) throw new Error('offline'); return stored; }, { showSettings: true });
  state.api.put = async (_path: string, config: unknown) => Object.assign(stored, { settings: config }).settings;
  state.manage = async () => stored.schedule;
  state.resetSettings(saved());
  state.settings.memory_mib = 2048;
  state.excludes = 'gen/**\n\n';
  state.saveSettings({ preventDefault() {} });
  await new Promise((r) => setImmediate(r));
  assert.match(state.error, /offline/);
  assert.equal(state.showSettings, true);
  state.excludes = 'mine/**';
  down = false;
  await state.refresh(undefined, signal, true);
  assert.equal(state.excludes, 'mine/**');
  assert.equal(state.savedElsewhere, false, 'the saved version is this window’s own');
});

test('settings: only the saved values count, not the next run or the order of the checks', () => {
  const a = saved(), b = saved();
  b.schedule!.next_runs = ['2026-12-24T09:00:00Z'];
  b.settings.checks.reverse();
  assert.equal(formKey(settingsForm(a)), formKey(settingsForm(b)));
  assert.equal(settingsStep('a', 'a', 'a'), 'same');
  assert.equal(settingsStep('a', 'mine', 'a'), 'same');
  assert.equal(settingsStep('a', 'a', 'b'), 'load');
  assert.equal(settingsStep('a', 'b', 'b'), 'load', 'both windows made the same edit');
  assert.equal(settingsStep('', 'mine', 'b'), 'load', 'just saved here');
  assert.equal(settingsStep('a', 'mine', 'b'), 'moved');
});
