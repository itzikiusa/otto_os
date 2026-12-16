// Result auto-refresh (C-214, modules/database/query-settings.ts): the pause
// rules decide each one-second tick.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const { refreshStep } = loadSource(new URL('../src/modules/database/query-settings.ts', import.meta.url), {
  '../../lib/confirm.svelte': { confirmer: {} },
  '../../lib/editor-history': { unpersistEditorState() {} },
  '../../lib/stores/database.svelte': { database: {}, DEFAULT_ROW_LIMIT: 1000, ROW_LIMIT_ALL: 0, TAB_HISTORY_PREFIX: 'db:' },
  '../../lib/stores/database/runSafety.svelte': { runSafety: {} },
  '../../lib/toast.svelte': { toasts: {} },
  './destructive-gate': { confirmRun() {} },
  '../../lib/poll': { pollWhileVisible() {} },
  '../../lib/router.svelte': { router: { module: 'database' } },
});

const tab = { refreshEvery: 5, running: false, error: null, ran_statement: 'SELECT 1' };
const env = { hidden: false, pendingEdits: 0, sinceMs: 5000 };

test('auto-refresh runs when due and waits while hidden, busy, editing or early', () => {
  assert.equal(refreshStep(tab, env), 'run');
  assert.equal(refreshStep(tab, { ...env, sinceMs: 4999 }), 'wait');
  assert.equal(refreshStep(tab, { ...env, hidden: true }), 'wait');
  assert.equal(refreshStep(tab, { ...env, pendingEdits: 2 }), 'wait');
  assert.equal(refreshStep({ ...tab, running: true }, env), 'wait');
});

test('auto-refresh stops on an error, when turned off, or with nothing to re-run', () => {
  assert.equal(refreshStep({ ...tab, error: 'boom' }, env), 'stop');
  assert.equal(refreshStep({ ...tab, refreshEvery: null }, env), 'stop');
  assert.equal(refreshStep({ ...tab, ran_statement: null }, env), 'stop');
});

test('automatic refresh stops when the result belongs to an older connection revision', () => {
  assert.equal(refreshStep({ ...tab, ranCurrent: () => false }, env), 'stop');
});
