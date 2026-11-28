// rc.7 should #7: "Check with Clippy on save" picks rust-analyzer's check command, in its
// initialization options and in what a settings change sends (the same settings object).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { buildLspInitializationOptions, rustAnalyzerSettings } from '../src/lib/components/cm-ide-lsp-completion.ts';
import { DEFAULT_IDE_PREFERENCES, IDE_PREFS_STORAGE_KEY, normalizeIdePreferencesRecord } from '../src/lib/components/cm-ide-prefs.ts';

const store = new Map<string, string>();
(globalThis as { localStorage?: unknown }).localStorage = {
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => void store.set(k, v),
  removeItem: (k: string) => void store.delete(k),
};

test('rust-analyzer checks on save with cargo check by default and with clippy when chosen', () => {
  store.clear();
  const off = buildLspInitializationOptions('rust')!;
  assert.equal(off.checkOnSave, true);
  assert.deepEqual(off.check, { command: 'check' });
  store.set(IDE_PREFS_STORAGE_KEY, JSON.stringify({ rustClippyCheck: true }));
  const on = buildLspInitializationOptions('rust')!;
  assert.deepEqual(on.check, { command: 'clippy' });
  assert.deepEqual(on.cargo, { buildScripts: { enable: false } }, 'build scripts stay off');
  assert.deepEqual(on, rustAnalyzerSettings(true), 'a settings change sends the same object');
});

test('the preference is off unless set to true', () => {
  assert.equal(DEFAULT_IDE_PREFERENCES.rustClippyCheck, false);
  assert.equal(normalizeIdePreferencesRecord({ rustClippyCheck: true }).rustClippyCheck, true);
  assert.equal(normalizeIdePreferencesRecord({ rustClippyCheck: 'yes' }).rustClippyCheck, false);
});
