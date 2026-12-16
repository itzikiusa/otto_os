// Focus return when an inline panel closes from its own ✕, and the Logs
// Insights poll that must not re-arm after the view unmounted.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

test('a Logs Insights poll in flight at unmount does not re-arm itself', async () => {
  const pending = deferred<any>();
  let armed = 0;
  const c = componentFunctions(src('modules/aws/LogsView.svelte'), ['pollResults'], {
    disposed: false,
    insightsSeq: 1,
    iPollFails: 0,
    qid: 'q1',
    iResult: undefined,
    iError: '',
    iRunning: true,
    iRegion: 'us-east-1',
    iPoll: null,
    iPollN: 0,
    account: { id: 'acc' },
    awsApi: { logsInsightsResults: () => pending.promise },
    statusPollMs: () => 1000,
    document: { visibilityState: 'visible' },
    setTimeout: () => { armed++; return 1; },
  });
  const polling = c.pollResults('q1');
  c.disposed = true; // onDestroy while the `aws` call is still running
  pending.resolve({ done: false, rows: [], columns: [] });
  await polling;
  assert.equal(armed, 0, 'no further poll after unmount');
  assert.equal(c.iResult, undefined, 'the late result is dropped');

  // Control: a mounted view keeps polling an unfinished query.
  const live = deferred<any>();
  c.disposed = false;
  c.awsApi = { logsInsightsResults: () => live.promise };
  const again = c.pollResults('q1');
  live.resolve({ done: false, rows: [], columns: [] });
  await again;
  assert.equal(armed, 1);
});

test('closing the event detail returns focus to the selected row', () => {
  let focused = '';
  const row = { isConnected: true, focus: () => { focused = 'row'; } };
  const pane = { parentElement: { querySelector: (sel: string) => (sel === 'tr.trow.sel' ? row : null) } };
  const button = { closest: (sel: string) => (sel === '.detail' ? pane : null) };
  const c = componentFunctions(src('modules/aws/LogsView.svelte'), ['closeDetail'], { detail: { id: 'e1' } });
  c.closeDetail(button);
  assert.equal(c.detail, null);
  assert.equal(focused, 'row');
});

test('the inline Detail pane column restores focus to its opener on close', () => {
  const s = readFileSync(src('lib/components/side/DetailPane.svelte'), 'utf8');
  assert.match(s, /dialogReturnTarget\(\)/, 'records the opener when the column opens');
  assert.match(s, /queueMicrotask\(/, 'restores after the column unmounts');
  assert.match(s, /target\?\.isConnected/, 'only an opener still in the document');
});

