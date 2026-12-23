// Settings forms that follow a save made in another window: an untouched form
// takes the saved version, typed text stays with a notice, a failed read keeps
// what is on screen.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const module = (name: string) => new URL(`../src/modules/${name}.svelte`, import.meta.url);
const loadErrorText = (e: Error) => e.message;
/** A value from the component's own realm, as plain data. */
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

// ---- Self-improvement -----------------------------------------------------

const siConfig = (over: Record<string, unknown> = {}) => ({
  enabled: true, live_evolve: false, cadence_minutes: 60, lookback_hours: 24, autonomy: 'tiered', providers: ['claude'], skill_allowlist: ['a', 'b'], last_run_at: null, next_run_at: null, ...over,
});

async function selfImprovement() {
  const answer = { config: async (): Promise<unknown> => siConfig() };
  const c = componentFunctions(module('settings/SelfImprovement'), ['formKey', 'adopt', 'load'], {
    cfg: null, cfgWs: null, wsId: 'w1', allowlistText: '', savedKey: '', savedEnabled: false, newer: null, configRevision: 0, loading: false,
    loadError: '', reviewsError: '', runsError: '', runs: [], pending: [], loadErrorText,
    loads: { begin: () => ({ current: true }) },
    improveApi: { getConfig: () => answer.config(), listRuns: async () => [], listEdits: async () => [] },
  });
  Object.defineProperty(c, 'dirty', { get: () => c.cfg != null && c.formKey(c.cfg, c.allowlistText) !== c.savedKey });
  await c.load('w1');
  return { c, answer };
}

test('Self-improvement: an untouched form takes what was saved elsewhere', async () => {
  const { c, answer } = await selfImprovement();
  answer.config = async () => siConfig({ cadence_minutes: 90 });
  await c.load('w1');
  assert.equal(c.cfg.cadence_minutes, 90);
  assert.equal(c.newer, null);
});

test('Self-improvement: typed values stay, and only a changed saved version is offered', async () => {
  const { c, answer } = await selfImprovement();
  c.cfg = { ...c.cfg, lookback_hours: 48 };
  await c.load('w1');
  assert.equal(c.newer, null, 'nothing was saved elsewhere');
  answer.config = async () => siConfig({ cadence_minutes: 90, next_run_at: 'later' });
  await c.load('w1');
  assert.equal(c.cfg.lookback_hours, 48);
  assert.equal(c.cfg.cadence_minutes, 60);
  assert.equal(c.cfg.next_run_at, 'later');
  c.adopt('w1', c.newer);
  assert.deepEqual([c.cfg.cadence_minutes, c.cfg.lookback_hours, c.newer], [90, 24, null]);
});

test('Self-improvement: a read overtaken by a save here changes no setting', async () => {
  const { c, answer } = await selfImprovement();
  const slow = deferred<unknown>();
  answer.config = () => slow.promise;
  const pending = c.load('w1');
  c.configRevision++;
  slow.resolve(siConfig({ cadence_minutes: 90 }));
  await pending;
  assert.deepEqual(plain(c.cfg.cadence_minutes), 60);
});
