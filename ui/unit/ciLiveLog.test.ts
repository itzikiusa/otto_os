import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

const settle = () => new Promise<void>(resolve => setImmediate(resolve));
const outline = (lines: number, complete = false) => ({
  lines, complete, more: !complete, fetched: lines * 12,
  stages: [{ id: 0, blocks: 1, status: complete ? 'failed' : 'running', lines: [0, lines] }],
});
const blocks = (lines: number) => ({ blocks: [{ id: 3, lines: [0, lines] }], total: 1 });
const windowOf = (length: number) => ({ lines: Array.from({ length }, (_, i) => ({ text: String(i) })), total: length });

function log(
  api: Record<string, unknown>,
  extraSource: Record<string, unknown> = {},
) {
  let poll: (signal: AbortSignal) => Promise<boolean>;
  const mod = loadSource(new URL('../src/modules/ci/jenkins/log/logModel.svelte.ts', import.meta.url), {
    'lib/poll': { pollWhileVisible(fn: typeof poll) { poll = fn; return { stop() {}, now() {} }; } },
    'lib/api/client': { isAbortError: () => false },
    'lib/components/terminalLinks': {}, 'lib/pathLinks/open': {}, 'lib/ideProjectsModel': {},
    'lib/jenkins/replayModel': {}, 'lib/stores/git.svelte': {}, 'lib/hl': {},
    'modules/ci/jenkins/log/renderers': { renderBody: (rows: unknown) => rows },
  }, {}, { relative: true });
  const model = new mod.LogModel({ key: 'job', api: { filter: () => ({ blocks: [] }), ...api }, ...extraSource });
  return { model, tick: () => poll(new AbortController().signal) };
}

test('Retry on a finished log replays the failed stage page and line window', async () => {
  let offline = true;
  const check = () => { if (offline) throw new Error('offline'); };
  const { model } = log({ blocks() { check(); return blocks(1); }, lines() { check(); return windowOf(1); } });
  model.outline = outline(1, true);
  await model.needPage(0, 0);
  await model.needLines(0);
  assert.ok(model.error);
  offline = false;
  model.retry();
  await settle();
  assert.equal(model.error, '');
  assert.equal(model.pages.get(0)?.total, 1);
  assert.equal(model.line(0)?.text, '0');
});

test('a final outline wins if the primed Jenkins snapshot arrives after polling', async () => {
  const old = deferred<any>();
  const { model, tick } = log({ outline: (_: unknown, kept: boolean) => kept ? old.promise : outline(3, true) });
  model.prime();
  model.start();
  await tick();
  old.resolve(outline(1));
  await settle();
  assert.equal(model.outline.lines, 3);
  assert.equal(model.outline.complete, true);
});

test('growth keeps existing visible lines and refreshes a partial window even across a window boundary', async () => {
  let n = 490;
  const { model, tick } = log({ outline: () => outline(n), lines: () => windowOf(Math.min(500, n)) });
  model.start();
  await tick();
  await model.needLines(489);
  n = 520;
  await tick();
  await settle();
  assert.equal(model.line(489)?.text, '489');
  assert.equal(model.line(499)?.text, '499');
});

test('a short window arriving after the final poll cannot starve new lines', async () => {
  const old = deferred<any>();
  let reads = 0;
  const { model, tick } = log({ outline: () => outline(4, true), lines: () => ++reads === 1 ? old.promise : windowOf(4) });
  model.outline = outline(1);
  model.start();
  const wait = model.needLines(0);
  await tick();
  old.resolve(windowOf(1));
  await wait;
  await settle();
  assert.equal(model.line(3)?.text, '3');
});

test('a pending first block page catches up when the last outline lands before it does', async () => {
  const old = deferred<any>();
  let reads = 0;
  const { model, tick } = log({ outline: () => outline(4, true), blocks: () => ++reads === 1 ? old.promise : blocks(4) });
  model.outline = outline(1);
  model.start();
  const wait = model.needPage(0, 0);
  await tick();
  old.resolve(blocks(1));
  await wait;
  await settle();
  assert.equal(model.pages.get(0).list[0].lines[1], 4);
});

test('an open formatted block catches the final lines while the first render is pending', async () => {
  const old = deferred<any>();
  let reads = 0;
  const { model, tick } = log({ outline: () => outline(4, true), blocks: () => blocks(4), block: () => ++reads === 1 ? old.promise : ['final'] });
  model.outline = outline(1);
  model.pages.set(0, { list: blocks(1).blocks, total: 1 });
  model.start();
  const wait = model.needBody(3);
  await tick();
  old.resolve(['old']);
  await wait;
  await settle();
  assert.equal(model.bodies.get(3)[0], 'final');
});

test('quiet ticks preserve the second page of matching lines and do not cancel an in-flight search', async () => {
  const pending = deferred<any>();
  let searches = 0;
  const { model, tick } = log({
    outline: () => outline(1000),
    filter: (_: unknown, offset: number) => ({ total: 2, hits: [{ line: offset }], blocks: [], next_offset: offset ? undefined : 1, complete: false }),
    search: () => { searches++; return pending.promise; },
  });
  model.start();
  await tick();
  await model.runFilter({ errors: true });
  await model.moreFilter();
  const wait = model.runSearch('x', false);
  await tick();
  pending.resolve({ hits: [], count: 0, complete: false });
  await wait;
  await settle();
  assert.equal(searches, 1);
  assert.equal(model.filter.hits.length, 2);
});

test('a search page cancelled by a new query exits without rejecting or moving the new hit', async () => {
  const pending = deferred<any>();
  const { model } = log({
    search: (q: string, _: boolean, offset: number) => offset ? pending.promise : { count: 2, hits: [{ line: q === 'a' ? 0 : 5 }], next_offset: 1, complete: true },
  });
  await model.runSearch('a', false);
  const wait = model.hitAt(1);
  await model.runSearch('b', false);
  pending.reject(new Error('cancelled'));
  assert.equal(await wait, undefined);
  assert.equal(model.search.hits[0].line, 5);
  assert.equal(model.search.error, '');
});

test('reconnect during attempt 2 with continuous log growth marks seamless 0 B gap with exact revision', async () => {
  const rev = '9999ffff8888eeee7777dddd6666cccc5555bbbb';
  let step = 0;
  const { model, tick } = log(
    {
      outline: () => {
        step++;
        if (step === 1) {
          return {
            lines: 312,
            complete: false,
            more: true,
            fetched: 48_120,
            stages: [{ id: 0, blocks: 1, status: 'running', lines: [0, 312] }],
          };
        }
        if (step === 2) throw new Error('transient disconnect');
        return {
          lines: 320,
          complete: false,
          more: true,
          fetched: 48_632,
          stages: [{ id: 0, blocks: 1, status: 'running', lines: [0, 320] }],
        };
      },
    },
    {
      key: 'composite|cache|key',
      stem: 'CI-10-a2-test',
      binding: { buildId: 'run-402', revision: rev, attempt: 2, provider: 'github_actions' },
    },
  );
  model.start();
  await tick();
  await tick();
  assert.ok(model.error);
  await tick();
  assert.equal(model.error, '');
  assert.ok(model.reconnectMarker);
  assert.equal(model.reconnectMarker.status, 'seamless');
  assert.equal(model.reconnectMarker.gapBytes, 0);
  assert.equal(model.reconnectMarker.attempt, 2);
  assert.equal(model.reconnectMarker.revision, rev);
  assert.ok(model.reconnectMarker.label.includes('attempt 2'));
  assert.ok(model.reconnectMarker.label.includes('9999ffff'));
  assert.ok(!model.reconnectMarker.label.includes('512 B gap'));
});
