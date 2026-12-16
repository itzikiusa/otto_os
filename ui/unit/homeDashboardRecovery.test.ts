import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const box = (name: string) => new URL(`../src/modules/home/boxes/${name}Box.svelte`, import.meta.url);
const report = { kind: 'daily', period_start: '2026-11-23', period_end: '2026-11-23', html_path: null };
test('Insights dates keep the report calendar day west of UTC', () => {
  const tz = process.env.TZ;
  try {
    process.env.TZ = 'America/Los_Angeles';
    const s = componentFunctions(box('Insights'), ['period'], { Date });
    const expected = new Date(2026, 10, 23).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
    assert.equal(s.period(report), expected);
  } finally {
    if (tz === undefined) delete process.env.TZ;
    else process.env.TZ = tz;
  }
});

test('a hidden Home space cannot restore a stale Insights response over a later poll', async () => {
  const first = deferred<any[]>();
  let calls = 0;
  const s = componentFunctions(box('Insights'), ['load'], {
    insightsApi: { latestReports: () => ++calls === 1 ? first.promise : Promise.resolve([report]) },
    loading: true, error: '', reports: [], loadErrorText: String,
  });
  const before = new AbortController();
  const pending = s.load(before.signal);
  before.abort();
  await s.load(new AbortController().signal);
  first.resolve([]);
  assert.equal(await pending, false);
  assert.equal(s.reports.length, 1);
});

function usage() {
  return componentFunctions(box('Usage'), ['load', 'fetchUsageBundle'], {
    api: { bg: {} }, seq: 0, days: 7, settledDays: 7, forceRefresh: false, summary: { total_tokens: 10 },
    status: { available: true, enabled: true }, error: '', loading: false, loadErrorText: String,
    usageCache: new Map(), USAGE_TTL_MS: 15000,
  });
}

test('Home distinguishes a retrying Usage database from a disabled engine, and retry reaches the daemon', async () => {
  const s = usage();
  const status = { available: false, enabled: true, outage_since: '2026-11-23T00:00:00Z' };
  s.api.bg.get = async (path: string) => path.endsWith('/status') ? status : { total_tokens: 20 };
  assert.equal(await s.load(), false);
  assert.match(s.error, /retry/i);
  assert.equal(s.summary.total_tokens, 10);
  status.available = true;
  assert.equal(await s.load(), true);
  assert.equal(s.summary.total_tokens, 20);
  s.forceRefresh = true;
  status.available = false;
  status.enabled = false;
  assert.equal(await s.load(), true);
  assert.equal(s.summary, null);
});

test('returning to a Usage range cannot reuse an aborted in-flight request', async () => {
  const s = usage();
  const old = deferred<any>();
  const before = new AbortController();
  s.api.bg.get = async (path: string, signal: AbortSignal) =>
    path.endsWith('/status') ? { available: true } : signal === before.signal ? old.promise : { total_tokens: 35 };
  const pending = s.load(before.signal);
  before.abort();
  const after = s.load(new AbortController().signal);
  old.reject(new Error('abort'));
  await pending;
  assert.equal(await after, true);
  assert.equal(s.summary.total_tokens, 35);
});
