import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { JenkinsLogBlock, JenkinsLogBlockBody, JenkinsLogPart } from '../src/lib/api/types/jenkinsLog.ts';
import type { BodyRow } from '../src/modules/ci/jenkins/log/logRows.ts';
import { renderBody } from '../src/modules/ci/jenkins/log/renderers.ts';
import { command, gridCols, table } from '../src/modules/ci/jenkins/log/blocks/shell.ts';
import { http } from '../src/modules/ci/jenkins/log/blocks/http.ts';
import { jsonRows } from '../src/modules/ci/jenkins/log/blocks/json.ts';
import { dockerBuild, dockerPush } from '../src/modules/ci/jenkins/log/blocks/docker.ts';
import { code } from '../src/modules/ci/jenkins/log/blocks/code.ts';
import { frontend, tests } from '../src/modules/ci/jenkins/log/blocks/tests.ts';
import { stack } from '../src/modules/ci/jenkins/log/blocks/stack.ts';
import { appLog, fields, levelTone, QUIET_RUN } from '../src/modules/ci/jenkins/log/blocks/fields.ts';
import { git, group, input, k8s } from '../src/modules/ci/jenkins/log/blocks/misc.ts';
import { loopRows } from '../src/modules/ci/jenkins/log/blocks/loop.ts';

const blk = (kind: JenkinsLogBlock['kind'], lines: [number, number], status: JenkinsLogBlock['status'] = 'ok'): JenkinsLogBlock => ({ id: 1, stage: 0, kind, title: kind, status, lines, bytes: [0, 0], errors: 0, warnings: 0 });
const part = (kind: JenkinsLogPart['kind'], lines: [number, number], data?: Record<string, unknown>, title?: string): JenkinsLogPart => ({ kind, lines, data, title });
const B = blk('shell', [0, 100]);

/** Every log line a row tree shows (open or folded). */
function lines(rows: BodyRow[]): number[] {
  return rows.flatMap((r) => (r.r === 'fold' ? lines(r.rows) : r.r === 'line' ? [r.line] : []));
}

test('shell: the command is a sub-header, its output the lines after it', () => {
  const rows = command(part('command', [10, 13], { command: 'go version' }), 0, B);
  assert.deepEqual(rows[0], { r: 'title', line: 10, tag: '+', text: 'go version' });
  assert.deepEqual(lines(rows), [11, 12]);
  assert.deepEqual(lines(command(part('command', [5, 6], {}), 0, B)), []);
});

test('table: header + rows, percentages get a bar, long tables fold past 10 rows', () => {
  const rows = table(part('table', [0, 3], { header: ['Filesystem', 'Use%'], rows: [['/dev/sda1', '23%'], ['tmpfs', '95%']] }), 0, B);
  assert.equal(rows.length, 3);
  assert.equal(rows[0].r === 'cells' && rows[0].head, true);
  const r2 = rows[2];
  assert.ok(r2.r === 'cells' && r2.cells[1].bar === 0.95 && r2.cells[1].tone === 'danger');
  const many = table(part('table', [0, 30], { header: ['a'], rows: Array.from({ length: 25 }, (_, i) => [`r${i}`]) }), 2, B);
  const fold = many.at(-1)!;
  assert.ok(fold.r === 'fold' && fold.rows.length === 15 && fold.label === '15 more rows' && fold.id === 'p2.rows');
  assert.deepEqual(lines(table(part('table', [4, 6], {}), 0, B)), [4, 5], 'no data: the lines as they are');
  assert.equal(gridCols([['ab', 'c'], ['abcdef']]), '8ch minmax(0, 1fr)');
});

test('http: method, URL (a link), status tone; headers and body on demand', () => {
  const rows = http(
    part('http', [20, 30], { method: 'post', url: 'https://cd.example.com/api/v1/applications/shop/sync', status: 400, reason: 'Bad Request', request_headers: [['Accept', 'application/json']], response_headers: [], body_lines: [25, 28] }),
    1,
    B,
  );
  const t = rows[0];
  assert.ok(t.r === 'title');
  assert.equal(t.tag, 'POST');
  assert.equal(t.href, 'https://cd.example.com/api/v1/applications/shop/sync');
  assert.equal(t.right, '400 Bad Request');
  assert.equal(t.tone, 'warning');
  assert.deepEqual(rows.filter((r) => r.r === 'fold').map((r) => (r.r === 'fold' ? r.id : '')), ['p1.req', 'p1.body', 'p1.raw']);
  const body = rows.find((r) => r.r === 'fold' && r.id === 'p1.body');
  assert.ok(body?.r === 'fold' && body.open === true && body.rows.every((r) => r.r === 'line' && r.lang === 'json'));
  assert.equal(http(part('http', [0, 2], { url: 'not a url', status: 503 }), 0, B)[0].r === 'title' && (http(part('http', [0, 2], { url: 'x', status: 503 }), 0, B)[0] as { tone?: string }).tone, 'danger');
});

test('json: pretty, escaped, numbered; small documents open, big ones open two levels', () => {
  const rows = jsonRows({ sure: 'Yes', farm: ['<b>', 2], ok: true, n: null }, 7, 'j');
  assert.equal(rows.length, 1);
  const root = rows[0];
  assert.ok(root.r === 'fold' && root.open && root.html);
  assert.equal(root.summary, '… 4 keys }');
  const flat = (rs: BodyRow[]): BodyRow[] => rs.flatMap((r) => (r.r === 'fold' ? [r, ...flat(r.rows)] : [r]));
  const all = flat(rows);
  assert.ok(all.every((r) => r.line === 7));
  assert.deepEqual(all.map((r) => (r.r === 'fold' || r.r === 'text' ? r.n : 0)), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
  const html = all.map((r) => (r.r === 'text' ? r.html : r.r === 'fold' ? r.label : '')).join('\n');
  assert.ok(html.includes('&quot;&lt;b&gt;&quot;'), 'strings are escaped');
  assert.ok(!html.includes('<b>'));
  const big = jsonRows({ a: { b: { c: Array.from({ length: 300 }, (_, i) => i) } } }, 0, 'j');
  const opens = flat(big).filter((r) => r.r === 'fold').map((r) => (r.r === 'fold' ? r.open : null));
  assert.deepEqual(opens, [true, true, false, false]);
  assert.deepEqual(jsonRows([], 3, 'j'), [{ r: 'text', line: 3, indent: 0, n: 1, text: '', html: '[]' }]);
});

test('docker build: one row per step with result and time bar; step output folded', () => {
  const rows = dockerBuild(
    part('docker_build', [0, 40], {
      steps: [
        { id: '1', name: '[internal]', instruction: 'load build definition', cached: false, done: true, error: false, seconds: 0.1, lines: [0, 1] },
        { id: '5', name: '[build 1/4]', instruction: 'FROM golang', cached: true, done: true, error: false, lines: [1, 2] },
        { id: '8', name: '[build 4/4]', instruction: 'RUN make build', cached: false, done: true, error: false, seconds: 111, lines: [2, 30] },
        { id: '9', name: '[build 5/5]', instruction: 'RUN make test', cached: false, done: false, error: true, seconds: 3, lines: [30, 40] },
      ],
    }),
    0,
    B,
  );
  const cells = rows.filter((r) => r.r === 'cells');
  assert.equal(cells.length, 5);
  const results = cells.slice(1).map((r) => (r.r === 'cells' ? r.cells[2].text : ''));
  assert.deepEqual(results, ['done', 'cached', 'done', 'error']);
  const bars = cells.slice(1).map((r) => (r.r === 'cells' ? r.cells[4].bar : 0));
  assert.equal(bars[2], 1);
  assert.equal(bars[1], undefined);
  const folds = rows.filter((r) => r.r === 'fold');
  assert.deepEqual(folds.map((r) => (r.r === 'fold' ? [r.id, r.open] : [])), [['p0.s8', false], ['p0.s9', true]]);
  assert.deepEqual(lines(dockerBuild(part('docker_build', [3, 5], { steps: [] }), 0, B)), [3, 4]);
  const push = dockerPush(part('docker_push', [0, 148], { layers: 12, pushed: 3, existed: 9, digest: 'sha256:abc', tag: 'shop:1.2' }), 0, B);
  assert.deepEqual(push.slice(0, 3).map((r) => (r.r === 'kv' ? r.k : '')), ['Image', 'Layers', 'Digest']);
  assert.ok(push[3].r === 'fold' && push[3].label === 'Progress output · 148 lines');
});

test('yaml / file: titled, highlighted, numbered, folded past 12 lines', () => {
  const rows = code(part('file', [100, 120], { language: 'dockerfile', name: 'Dockerfile' }), 0, B);
  assert.ok(rows[0].r === 'title' && rows[0].text === 'Dockerfile' && rows[0].right === 'dockerfile · 20 lines');
  const shown = rows.slice(1, 13);
  assert.ok(shown.every((r, i) => r.r === 'line' && r.lang === 'dockerfile' && r.n === i + 1));
  assert.ok(rows[13].r === 'fold' && rows[13].label === '8 more lines');
  assert.equal(lines(rows).length, 20);
  const env = code(part('file', [0, 3], { language: 'env' }), 0, B);
  assert.ok(env.every((r) => r.r === 'line' && r.lang === 'bash'));
});

test('tests: failures first and open, passing rows folded with their counts', () => {
  const rows = tests(
    part('tests', [0, 50], {
      framework: 'go', passed: 2, failed: 1, skipped: 0,
      rows: [
        { name: 'shop/cart', result: 'fail', seconds: 0.4, line: 30 },
        { name: 'shop/flow', result: 'pass', seconds: 0.098, coverage: '70.6%', line: 10 },
        { name: 'shop/pay', result: 'pass', seconds: 0.044, coverage: '37.3%', line: 11 },
      ],
    }),
    0,
    B,
  );
  assert.ok(rows[0].r === 'cells' && rows[0].head && rows[0].cells.length === 4);
  assert.ok(rows[1].r === 'cells' && rows[1].tone === 'danger' && rows[1].cells[1].text === 'failed');
  const ok = rows[2];
  assert.ok(ok.r === 'fold' && ok.label === '2 passed' && ok.open === false && ok.rows.length === 2);
  assert.ok(ok.rows[0].r === 'cells' && ok.rows[0].cells[3].bar === 0.706);
  const allPass = tests(part('tests', [0, 5], { passed: 1, rows: [{ name: 'a', result: 'pass', line: 1 }] }), 0, B);
  assert.ok(allPass[1].r === 'fold' && allPass[1].open === true);
  const fe = frontend(part('frontend', [0, 9], { chunks: [{ name: 'main.js', size: '1 MB' }], diagnostics: [{ level: 'warning', file: 'app.html', line: 48, message: 'unused', at: 7 }] }), 0, B);
  assert.ok(fe.some((r) => r.r === 'title' && r.tag === 'WARN' && r.text === 'app.html:48 — unused' && r.line === 7));
});

test('stack: message first, application frames shown, library runs folded', () => {
  const rows = stack(part('stack', [10, 20], { language: 'java', message: 'java.lang.IllegalStateException: boom', frames: 9, app_frames: [11, 12, 16] }), 0, B);
  assert.ok(rows[0].r === 'title' && rows[0].tone === 'danger');
  assert.deepEqual(rows.slice(1).map((r) => (r.r === 'fold' ? `fold:${r.rows.length}` : r.line)), [11, 12, 'fold:3', 16, 'fold:3']);
  assert.deepEqual(lines(rows), [11, 12, 13, 14, 15, 16, 17, 18, 19]);
});

test('fields and application log lines', () => {
  const fr = fields(part('fields', [0, 3], { rows: [{ line: 1, fields: [['sync', 'Synced'], ['health', 'Progressing']], changed: ['health'] }] }), 0, B);
  assert.deepEqual(fr.map((r) => r.r), ['line', 'chips', 'line']);
  assert.ok(fr[1].r === 'chips' && fr[1].chips[1].changed && !fr[1].chips[0].changed);
  assert.equal(levelTone('ERROR'), 'danger');
  assert.equal(levelTone('warn'), 'warning');
  assert.equal(levelTone('DEBUG'), 'dim');
  const n = QUIET_RUN + 5;
  const rows = Array.from({ length: n }, (_, i) => ({ line: i, level: 'INFO', message: `m${i}` }));
  rows.push({ line: n, level: 'ERROR', message: 'boom' });
  const out = appLog(part('app_log', [0, n + 1], { rows }), 0, B);
  assert.equal(out.length, 2);
  assert.ok(out[0].r === 'fold' && out[0].label === `${n} INFO lines`);
  assert.ok(out[1].r === 'cells' && out[1].tone === 'danger');
  const short = appLog(part('app_log', [0, 3], { rows: [{ line: 0, level: 'INFO', message: 'a' }] }), 0, B);
  assert.deepEqual(short.map((r) => r.r), ['cells', 'line', 'line']);
});

test('git, input slot, kubernetes rows, groups', () => {
  const g = git(part('git', [0, 14], { branch: 'release/1.2', commit: '5e0c9abffff', subject: 'Bump' }), 0, B);
  assert.ok(g[0].r === 'title' && g[0].text === 'release/1.2 @ 5e0c9abf  Bump');
  assert.ok(g[1].r === 'fold' && g[1].label === 'Git commands · 14 lines');
  const inp = input(part('input', [0, 2], { message: 'Approve to production', outcome: 'waiting' }), 0, B);
  assert.ok(inp[0].r === 'slot' && inp[0].data.message === 'Approve to production');
  const k = k8s(part('k8s', [0, 3], { rows: [{ line: 0, resource: 'deployment.apps/shop', outcome: 'configured' }, { line: 1, resource: 'pod/x', outcome: 'CrashLoopBackOff' }] }), 0, B);
  assert.deepEqual(k.slice(0, 2).map((r) => (r.r === 'cells' ? r.cells[1].tone : '')), ['success', 'danger']);
  const gr = group(part('group', [0, 4], { title: 'Install', tool: 'github' }), 0, B);
  assert.ok(gr[0].r === 'fold' && gr[0].label === 'Install · 4 lines' && !gr[0].open);
  // A group that is its whole block (a GitHub ##[group]): the block row is the fold, so its lines show as they are.
  const whole = group(part('group', [10, 14], { title: 'Install', tool: 'azure' }), 0, blk('group', [10, 14]));
  assert.deepEqual(whole.map((r) => r.r), ['line', 'line', 'line', 'line']);
  assert.deepEqual(lines(whole), [10, 11, 12, 13]);
});

test('loop: one fold per check, the last one open', () => {
  const body: JenkinsLogBlockBody = {
    block: blk('loop', [0, 6], 'failed'),
    formatted: true,
    parts: [
      part('fields', [0, 3], { rows: [{ line: 1, fields: [['sync', 'OutOfSync']], changed: [] }] }, 'OutOfSync · Progressing'),
      part('fields', [3, 6], { rows: [{ line: 4, fields: [['sync', 'Synced']], changed: ['sync'] }] }, 'Synced · Degraded'),
    ],
  };
  const rows = loopRows(body);
  assert.deepEqual(rows.map((r) => (r.r === 'fold' ? [r.label, r.open, r.tone] : [])), [['#1  OutOfSync · Progressing', false, undefined], ['#2  Synced · Degraded', true, 'danger']]);
});

test('renderBody: unknown kinds and a renderer that throws leave the lines; every line stays reachable', async () => {
  const body: JenkinsLogBlockBody = {
    block: blk('shell', [0, 10]),
    formatted: true,
    parts: [
      part('command', [0, 3], { command: 'ls' }),
      part('plain', [3, 5]),
      part('json', [5, 6], { value: { a: 1 } }),
      part('table', [6, 8], { header: 5, rows: 'x' } as unknown as Record<string, unknown>),
      part('docker_build', [8, 10], { steps: [{ id: 1 }] } as unknown as Record<string, unknown>),
    ],
  };
  const rows = await renderBody(body);
  assert.ok(rows.some((r) => r.r === 'title' && r.text === 'ls'));
  const shown = lines(rows);
  for (const l of [1, 2, 3, 4, 6, 7]) assert.ok(shown.includes(l), `line ${l} is shown`);
  const loop = await renderBody({ block: blk('loop', [0, 2]), formatted: false, parts: [part('plain', [0, 2])] });
  assert.deepEqual(lines(loop), [0, 1], 'an unformatted loop is its lines');
});
