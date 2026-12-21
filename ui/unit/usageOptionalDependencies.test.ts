import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function fixture(post: (path: string, body: unknown, signal?: AbortSignal) => Promise<unknown>) {
  return loadSource(new URL('../src/lib/api/usage.svelte.ts', import.meta.url), {
    './client': { api: { post } }, '../poll': {}, '../lazyModule': { announceModule() {} },
    '../toast.svelte': { toasts: { info() {}, success() {}, error() {} } },
    '../loadError': { loadErrorText: String }, '../components/exporters': {},
  }, { AbortController }).usage;
}

test('cancelling the download aborts the request and preserves the active engine', async () => {
  let signal: AbortSignal | undefined;
  const usage = fixture(async (_, __, requestSignal) => {
    signal = requestSignal;
    return new Promise((_, reject) => signal?.addEventListener('abort', () => reject(signal?.reason)));
  });
  const previous = { available: true, binary: '/existing/clickhouse' };
  usage.status = previous;
  const pending = usage.install();
  assert.equal(usage.installing, true);
  usage.cancelInstallation();
  assert.equal(signal?.aborted, true);
  await pending;
  assert.equal(usage.installing, false);
  assert.equal(usage.status, previous);
});

test('comparison failures preserve the report and show the pinned version', async () => {
  const usage = fixture(async () => ({
    ran: false, command: 'ccusage@20.0.26 daily --json', error: 'Version mismatch',
  }));
  const report = { days: 7, totals: { total_tokens: 42 } };
  usage.report = report;
  await usage.runCcusage(7);
  assert.equal(usage.ccusage.ran, false);
  assert.match(usage.ccusage.command, /20\.0\.26/);
  assert.equal(usage.report, report);
  assert.equal(usage.reportError, null);
  assert.equal(usage.ccusageRunning, false);
});

test('declining a ClickHouse update never reaches the download and approval identifies GitHub', async () => {
  let calls = 0;
  let accepted = false;
  const usage = { status: { available: true }, install() { calls++; return '/verified/clickhouse'; } };
  const action = loadSource(new URL('../src/modules/usage/clickhouseInstall.ts', import.meta.url), {
    '../../lib/api/usage.svelte': { usage },
    '../../lib/confirm.svelte': { confirmer: { ask(message: string, opts: { confirmLabel: string }) {
      assert.match(message, /GitHub/);
      assert.match(message, /SHA-256/);
      assert.equal(opts.confirmLabel, 'Update ClickHouse');
      return accepted;
    } } },
  });
  assert.equal(await action.requestClickHouseInstall(), undefined);
  assert.equal(calls, 0);
  accepted = true;
  assert.equal(await action.requestClickHouseInstall(), '/verified/clickhouse');
  assert.equal(calls, 1);
});

test('a failed verification or an account switch cannot replace the current engine', async () => {
  const previous = { available: true, binary: '/existing/clickhouse' };
  const failed = fixture(async () => { throw new Error('SHA-256 mismatch'); });
  failed.status = previous;
  assert.equal(await failed.install(), undefined);
  assert.equal(failed.status, previous);
  assert.equal(failed.installing, false);

  let signal: AbortSignal | undefined;
  const switched = fixture(async (_, __, pending) => {
    signal = pending;
    return { available: true, binary: '/earlier-user/clickhouse' };
  });
  const pending = switched.install();
  switched.resetAuthContext();
  assert.equal(signal?.aborted, true);
  assert.equal(await pending, undefined);
  assert.equal(switched.status, null);
});
