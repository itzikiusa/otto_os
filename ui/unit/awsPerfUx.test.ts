import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

const { s3Route, parseS3Route, splitBucketSegment } = loadSource(
  new URL('../src/modules/aws/util.ts', import.meta.url),
  {
    '../../lib/metric-format': { formatBytes: (n: number) => `${n} B` },
    '../../lib/stores/now.svelte': { rel: (s: string) => s },
    '../../lib/tabKeys': { onTabKey: () => {} },
  },
  { URLSearchParams, decodeURIComponent, encodeURIComponent },
);

const { buildS3BaseIndex, mergeS3SearchRows, s3CsvPreview } = loadSource(
  new URL('../src/modules/aws/s3Model.ts', import.meta.url),
  {
    '../../lib/api/client': { ApiError: Error, getToken: () => null, laneFetch: async () => ({}) },
  },
);

const {
  createAthenaPages,
  appendAthenaPage,
  stepAthenaPage,
  currentAthenaPage,
  hasNextAthenaPage,
  hasPrevAthenaPage,
} = loadSource(new URL('../src/modules/aws/athenaResults.ts', import.meta.url), {});

const { LogsTailCursor } = loadSource(new URL('../src/modules/aws/logsTail.ts', import.meta.url), {});

const { SqsAttrManager } = loadSource(new URL('../src/modules/aws/sqsAttrs.ts', import.meta.url), {});

const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

test('S3 bucket pagination survives a remount and an empty permission-filtered page', async () => {
  const aws = { inventorySignal: () => undefined, accessRevision: 0, s3Buckets: {} as Record<string, any> };
  const tokens: (string | null)[] = [];
  const mount = () => componentFunctions(new URL('../src/modules/aws/S3Browser.svelte', import.meta.url),
    ['loadBuckets'], {
      account: { id: 'a' }, aws, URLSearchParams, bucketsReq: 0, bucketsLoading: false,
      bucketsError: '', bucketsMoreError: '', awsLoadText: String,
      api: { get: async (url: string) => {
        const token = new URL(url, 'http://localhost').searchParams.get('token');
        tokens.push(token);
        if (!token) return { buckets: [{ name: 'first' }], next_token: 'n1:a+b' };
        if (token === 'n1:a+b') return { buckets: [], next_token: 'n1:last' };
        return { buckets: [{ name: 'last' }] };
      } },
    });
  await mount().loadBuckets();
  assert.equal(aws.s3Buckets.a.next_token, 'n1:a+b');
  await mount().loadBuckets(true);
  assert.equal(aws.s3Buckets.a.next_token, 'n1:last');
  await mount().loadBuckets(true);
  assert.deepEqual(tokens, [null, 'n1:a+b', 'n1:last']);
  assert.deepEqual(plain(aws.s3Buckets.a.buckets), [{ name: 'first' }, { name: 'last' }]);
  assert.equal(aws.s3Buckets.a.next_token, null);
});

test('S3 folder prefixes with & and special chars round-trip without truncation', () => {
  const route = s3Route('acct-1', 'prod-bucket', 'team & shared/q?a=1&b=2/');
  assert.equal(route, 'aws/acct-1/s3/prod-bucket/team%20%26%20shared%2Fq%3Fa%3D1%26b%3D2%2F');
  const decodedParts = route.split('/').map(decodeURIComponent);
  assert.deepEqual(plain(parseS3Route(decodedParts, `#/${route}`)), [
    'prod-bucket',
    'team & shared/q?a=1&b=2/',
  ]);

  // Legacy `#/aws/<id>/s3/<bucket>?prefix=<encoded>` link with `%26`
  const legacyHash = '#/aws/acct-1/s3/prod-bucket?prefix=team%20%26%20shared%2F';
  const legacyDecodedParts = legacyHash.replace(/^#\//, '').split('/').map(decodeURIComponent);
  assert.deepEqual(plain(parseS3Route(legacyDecodedParts, legacyHash)), ['prod-bucket', 'team & shared/']);
  assert.deepEqual(plain(splitBucketSegment(legacyDecodedParts[3])), ['prod-bucket', 'team & shared/']);
});

test('S3 base row index stays stable and merges search hits without duplicating keys', () => {
  const base = buildS3BaseIndex(
    ['logs/2026/'],
    [
      { key: 'logs/', size: 0, last_modified: '' },
      { key: 'logs/a.txt', size: 10, last_modified: '' },
    ],
    'logs/',
  );
  assert.equal(base.rows.length, 2);
  assert.equal(mergeS3SearchRows(base, [], [], 'logs/'), base.rows);
  const merged = mergeS3SearchRows(
    base,
    ['logs/2026/', 'logs/2027/'],
    [
      { key: 'logs/a.txt', size: 10, last_modified: '' },
      { key: 'logs/b.txt', size: 20, last_modified: '' },
    ],
    'logs/',
  );
  assert.deepEqual(
    plain(merged.map((r: { key: string }) => r.key)),
    ['logs/2026/', 'logs/a.txt', 'logs/2027/', 'logs/b.txt'],
  );
});

test('Athena result pages bound retained memory and support Prev/Next navigation', () => {
  const mkPage = (tag: string, rows = 2) => ({
    columns: [{ name: 'c' }],
    rows: Array.from({ length: rows }, (_, i) => [`${tag}-${i}`]),
    stats: { duration_ms: 10, row_count: rows },
    truncated: true,
  });
  let st = createAthenaPages(mkPage('p1'), 'tok-2');
  assert.equal(hasPrevAthenaPage(st), false);
  assert.equal(hasNextAthenaPage(st), true);

  st = appendAthenaPage(st, mkPage('p2'), 'tok-3', 2);
  st = appendAthenaPage(st, mkPage('p3'), null, 2);
  assert.equal(st.pages.length, 2);
  assert.equal(st.evictedPages, 1);
  assert.equal(currentAthenaPage(st)?.pageNumber, 3);
  assert.equal(hasNextAthenaPage(st), false);
  assert.equal(hasPrevAthenaPage(st), true);

  st = stepAthenaPage(st, -1);
  assert.equal(currentAthenaPage(st)?.pageNumber, 2);
  assert.equal(hasNextAthenaPage(st), true);
});

const ev = (id: string, timestamp: number) => ({ id, timestamp });

test('CloudWatch continues an empty page with the original range after a delay and a failed request', async () => {
  let now = 10_000;
  const queries: { start: number; token: string | null }[] = [];
  const c = componentFunctions(new URL('../src/modules/aws/LogsView.svelte', import.meta.url),
    ['loadEvents', 'resetEvents', 'pushEvents', 'retryEvents'], {
      AbortController, Date: { now: () => now }, rangeMs: () => 5_000,
      account: { id: 'a' }, region: 'us-east-1', selected: 'logs', stream: '', appliedPattern: 'error',
      seen: new Set(), RING: 5000, events: [], eventsToken: null, eventsStart: 0, eventsAbort: null,
      detail: null, eventsLoading: false, eventsError: '', awsLoadText: String,
      awsApi: { logEvents: async (_id: string, q: typeof queries[number]) => {
        queries.push({ start: q.start, token: q.token });
        if (queries.length === 2) throw new Error('offline');
        return q.token ? { events: [ev('match', 5100)] } : { events: [], next_token: 'n1:next' };
      } },
    });
  await c.loadEvents();
  assert.equal(c.events.length, 0);
  assert.equal(c.eventsToken, 'n1:next');
  now += 2_000;
  await c.loadEvents(true);
  assert.match(c.eventsError, /offline/);
  await c.retryEvents();
  assert.equal(c.eventsError, '');
  assert.equal(c.events[0].id, 'match');
  assert.equal(c.eventsToken, null);
  await c.loadEvents();
  assert.deepEqual(queries, [
    { start: 5000, token: null }, { start: 5000, token: 'n1:next' },
    { start: 5000, token: 'n1:next' }, { start: 7000, token: null },
  ]);
});

test('CloudWatch live tail drains equal-timestamp bursts by token before advancing watermark', () => {
  const cursor = new LogsTailCursor(1000);
  const r1 = cursor.nextRequest(2000)!;
  assert.deepEqual(plain(r1), { start: 1000, end: 2000, token: null });

  // Page 1 of a burst: events all at timestamp 1000 with continuation token.
  const o1 = cursor.recordPage(r1, [ev('a', 1000), ev('b', 1000), ev('c', 1000)], 'tok-page-2');
  assert.equal(o1.draining, true);
  assert.equal(o1.watermark, 1000);

  // Next tick drains the exact same bounded window using tok-page-2.
  const r2 = cursor.nextRequest(4000)!;
  assert.deepEqual(plain(r2), { start: 1000, end: 2000, token: 'tok-page-2' });

  // Final page: token exhausted; watermark stays AT the newest ms (late same-ms events).
  const o2 = cursor.recordPage(r2, [ev('d', 1000), ev('e', 1000)], null);
  assert.equal(o2.draining, false);
  assert.equal(o2.watermark, 1000);

  const r3 = cursor.nextRequest(5000)!;
  assert.deepEqual(plain(r3), { start: 1000, end: 5000, token: null });
});

test('CloudWatch live tail keeps late same-millisecond events and drops only already-seen ids', () => {
  const cursor = new LogsTailCursor(500);
  const r1 = cursor.nextRequest(1000)!;
  const o1 = cursor.recordPage(r1, [ev('a', 900), ev('b', 900)], null);
  assert.equal(o1.watermark, 900);
  assert.equal(o1.fresh.length, 2);

  // A late event at the SAME millisecond appears next to the re-delivered ones.
  const r2 = cursor.nextRequest(2000)!;
  assert.equal(r2.start, 900);
  const o2 = cursor.recordPage(r2, [ev('a', 900), ev('b', 900), ev('late', 900), ev('n', 950)], null);
  assert.deepEqual(plain(o2.fresh.map((e: { id: string }) => e.id)), ['late', 'n']);
  assert.equal(o2.watermark, 950);

  // Events at the old ms are not tracked once the watermark moved on; only the new ms ids are.
  const r3 = cursor.nextRequest(3000)!;
  const o3 = cursor.recordPage(r3, [ev('n', 950), ev('n2', 950)], null);
  assert.deepEqual(plain(o3.fresh.map((e: { id: string }) => e.id)), ['n2']);
});

test('SQS attribute manager coalesces concurrent fetches, reports per-queue errors, and cancels on dispose', async () => {
  const calls: string[] = [];
  const commits: Record<string, unknown>[] = [];
  const statuses: Record<string, { loading: boolean; error: string }> = {};
  let releaseQ1: (() => void) | null = null;

  const mgr = new SqsAttrManager({
    fetch: async (_id: string, url: string) => {
      calls.push(url);
      if (url === 'q1') {
        await new Promise<void>((r) => {
          releaseQ1 = r;
        });
      }
      if (url === 'q-err') throw new Error('AccessDenied');
      return { attributes: { QueueArn: `arn:${url}` }, approx_messages: 3, approx_not_visible: 0, approx_delayed: 0 };
    },
    onCommit: (batch: Record<string, unknown>) => commits.push(batch),
    onStatusChange: (url: string, st: { loading: boolean; error: string }) => {
      statuses[url] = st;
    },
    formatError: (e: unknown) => (e instanceof Error ? e.message : String(e)),
  });

  // Start selection fetch for q1, then start fanOut including q1: q1 must only be fetched once!
  const pSel = mgr.loadOne('a1', 'q1', 'us-east-1', { force: true });
  const pFan = mgr.fanOut('a1', ['q1', 'q-err', 'q2'], 'us-east-1', { force: true });
  releaseQ1!();
  await Promise.all([pSel, pFan]);

  assert.equal(calls.filter((u) => u === 'q1').length, 1);
  assert.equal(statuses['q-err']?.error, 'AccessDenied');
  assert.equal(statuses['q-err']?.loading, false);
  assert.ok(commits.some((b) => 'q1' in b));
  assert.ok(commits.some((b) => 'q2' in b));

  // Non-forced repeat fan-out skips fresh queues (q1 and q2).
  const before = calls.length;
  await mgr.fanOut('a1', ['q1', 'q2'], 'us-east-1', { force: false });
  assert.equal(calls.length, before);

  // Dispose stops future work.
  mgr.dispose();
  await mgr.fanOut('a1', ['q3', 'q4'], 'us-east-1', { force: true });
  assert.equal(calls.filter((u) => u === 'q3' || u === 'q4').length, 0);
});

test('S3 previews count logical CSV records and omit an incomplete tail', () => {
  const csv = 'id,name,amount\r\n1,"north\r\n""west"", WA",15.5\r\n2,east,6.75';
  const preview = s3CsvPreview(csv, ',', false);
  assert.equal(preview.rows.length, 3);
  assert.deepEqual([...preview.rows[1]], ['1', 'north\r\n"west", WA', '15.5']);
  assert.equal(preview.rows[2][2], '6.75');
  for (const truncated of [csv, csv + '\r\n3,"unfinished']) {
    const part = s3CsvPreview(truncated, ',', true);
    assert.equal(part.partial, true);
    assert.equal(part.rows.length, truncated === csv ? 2 : 3);
  }
  assert.equal(s3CsvPreview('a\tb\n1\t"two\nlines"\n', '\t', true).rows[1][1], 'two\nlines');
  const clipped = s3CsvPreview('h\n' + 'record\n'.repeat(201), ',', false);
  assert.equal(clipped.rows.length, 201);
  assert.equal(clipped.clipped, true);
  const both = s3CsvPreview('h\n' + 'record\n'.repeat(201) + '"tail', ',', true);
  assert.equal(both.partial, true);
  assert.equal(both.clipped, true);
  assert.equal(both.rows.length, 201);
});
