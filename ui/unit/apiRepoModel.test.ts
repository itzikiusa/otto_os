import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  changeWords, checkLines, collectionLines, countsLine, defaultPicks, documentedOnly, environmentLine, justEnded, limitsText, parsePlace,
  mayTry, placeLabel, placeRoute, readLine, readNotes, resultWords, routeText, shapes, stateWords, stepState,
} from '../src/modules/api/repo/repoModel.ts';

const row = (over: Record<string, unknown> = {}): any => ({
  key: 'GET /orders', method: 'GET', path: '/orders', name: 'List orders', folder: null, file: 'src/orders.py', line: 28,
  request: 'code', response: 'code', auth: 'code', body: null, returns: 'Order list', state: 'checked',
  request_id: 'r1', edited: [], last_change: null, ...over,
});
const report = (over: Record<string, unknown> = {}): any => ({
  spec_file: null, docs: null, docs_error: null, files_scanned: 12, truncated: false, needs_look: [],
  only_in_spec: [], only_in_code: [], spec_errors: [], example_errors: [], secrets_hidden: 0, ...over,
});

test('a checked request says who else had a hand in it', () => {
  assert.deepEqual(stateWords(row()), { label: 'Checked', tone: 'ok' });
  assert.equal(stateWords(row({ edited: ['name'] })).label, 'Checked, edited by you');
  assert.equal(stateWords(row({ response: 'agent' })).label, 'Checked, response from an agent');
  assert.deepEqual(stateWords(row({ state: 'removed' })), { label: 'Removed from the code', tone: 'warn' });
});

test('routes that differ only in host or pattern read differently', () => {
  assert.equal(routeText(row()), '/orders');
  assert.equal(routeText(row({ key: 'GET /orders [www.a.example]' })), '/orders [www.a.example]');
  assert.equal(routeText(row({ key: 'GET /seeds/{id} [id=[0-9]+]', path: '/seeds/{id}' })), '/seeds/{id} [id=[0-9]+]');
});

test('the check lines never call an incomplete reading complete', () => {
  assert.equal(checkLines(report(), [row()])[0].ok, true);
  assert.equal(checkLines(report({ truncated: true }), [row()])[0].ok, false);
  assert.equal(checkLines(report({ needs_look: [{ file: 'a', line: 1, text: '', reason: '' }] }), [row()])[0].ok, false);
  const gone = checkLines(report(), [row(), row({ key: 'GET /old', state: 'removed' })])[0];
  assert.equal(gone.ok, false);
  assert.deepEqual(gone.detail, ['GET /old']);
  const spec = checkLines(report({ spec_file: 'openapi.yaml', only_in_code: ['GET /new'] }), [row()]);
  assert.match(spec[1].text, /1 route is missing from openapi\.yaml/);
  assert.equal(checkLines(report({ example_errors: ['x'] }), [row()]).at(-1)?.ok, false);
});

test('a route only the documentation has is not called a place in the code', () => {
  const doc = { file: 'api-openapi.yaml', line: 1, text: 'GET /old', reason: 'Documented, but not found in the code' };
  const code = { file: 'src/a.py', line: 4, text: 'add(path)', reason: 'The path is made while it runs' };
  assert.equal(documentedOnly(doc), true);
  assert.equal(documentedOnly(code), false);
  const only = checkLines(report({ needs_look: [doc] }), [row()]);
  assert.equal(only[0].ok, true);
  assert.deepEqual([only[1].ok, only[1].text], [false, '1 documented route was not found in the code']);
  const both = checkLines(report({ needs_look: [code, doc, { ...doc, text: 'GET /older' }] }), [row()]);
  assert.match(both[0].text, /^1 place in the code may hold a route/);
  assert.match(both[1].text, /^2 documented routes were not found/);
  assert.equal(new Set(both.map((l) => l.id)).size, both.length);
});

test('an unreadable place and a request to look at are two lines', () => {
  const code = { file: 'src/a.py', line: 4, text: 'add(path)', reason: 'The path is made while it runs' };
  const lines = collectionLines({
    report: report({ needs_look: [code] }), operations: [row(), row({ key: 'POST /orders', method: 'POST', state: 'look' })],
    environment_name: 'Staging', missing_vars: [],
  } as any);
  // The list is keyed by id: two of one kind take the page down.
  assert.equal(new Set(lines.map((l) => l.id)).size, lines.length);
  assert.match(lines[0].text, /^1 place in the code may hold a route/);
  assert.equal(lines.at(-1)?.text, '2 things need a look: 1 request and 1 place in the code');
});

test('the line about what needs a look has the number of the tab', () => {
  const place = { file: 'src/a.py', line: 4, text: 'add(path)', reason: 'The path is made while it runs' };
  const documented = { file: 'openapi.yaml', line: null, text: 'GET /old', reason: 'Documented, but not found in the code' };
  const last = (needs_look: unknown[], requests: number): string | undefined => collectionLines({
    report: report({ needs_look }), operations: Array.from({ length: requests }, (_, i) => row({ key: `GET /${i}`, state: 'look' })),
    environment_name: 'Staging', missing_vars: [],
  } as any).at(-1)?.text;
  assert.equal(last([], 1), '1 request needs a look');
  assert.equal(last([], 2), '2 requests need a look');
  assert.equal(last([place, place, documented], 1), '4 things need a look: 1 request, 2 places in the code and 1 documented route');
  // Only places: their own line says it.
  assert.equal(last([place], 0), 'Address and login set up for Staging');
});

test('the environment line names what is still to fill in', () => {
  assert.equal(environmentLine({ environment_name: null, missing_vars: [] }).ok, false);
  assert.equal(environmentLine({ environment_name: 'Staging', missing_vars: ['orders_token'] }).text, 'Fill in orders_token for Staging');
  assert.equal(environmentLine({ environment_name: 'Staging', missing_vars: [] }).ok, true);
});

test('the Vault document and hidden secrets are said', () => {
  const notes = readNotes(report({ docs: { vault: 'Team', path: 'orders/api-openapi.yaml' }, secrets_hidden: 1 }), true);
  assert.equal(notes.length, 3);
  assert.match(notes[0], /orders\/api-openapi\.yaml in the Vault “Team”/);
  assert.match(notes[2], /1 example value looked like a secret and was left out/);
  assert.equal(countsLine({ repo_spec: 0, code: 3, docs: 1, agent: 0, unknown: 2 }), '3 from the code · 1 from the documentation · 2 with something unknown');
});

test('a place opens the IDE inside the repository only', () => {
  assert.equal(placeLabel('src/orders.py', 28), 'orders.py:28');
  assert.equal(placeRoute('/w/orders/', 'src/orders.py', 28), 'ide?root=%2Fw%2Forders%2F&file=%2Fw%2Forders%2Fsrc%2Forders.py&line=28');
  assert.equal(placeRoute('/w/orders', '../secrets', 1), null);
  assert.deepEqual(parsePlace('src/a.ts:4'), { file: 'src/a.ts', line: 4 });
  assert.deepEqual(parsePlace('src/a.ts'), { file: 'src/a.ts', line: null });
  assert.equal(shapes(row({ body: 'NewOrder', returns: 'Order' })), 'NewOrder, Order');
});

test('an update never ticks a request the person deleted', () => {
  const change = (key: string, kind: string, over = {}): any => ({ key, kind, name: key, file: null, line: null, updates: [], keeps: [], ...over });
  assert.deepEqual(defaultPicks([change('a', 'added'), change('b', 'removed'), change('c', 'deleted_by_you')]), ['a', 'b']);
  assert.equal(changeWords(change('a', 'changed', { updates: ['parameters'], keeps: ['name'] })), 'Updates parameters; keeps your name');
  assert.equal(changeWords(change('a', 'changed', { keeps: ['body'] })), 'Keeps your body');
  assert.match(changeWords(change('b', 'removed')), /keeps it/);
});

test('a reading that ended is told once, and not while it is on screen', () => {
  const job = (id: string, stage: string): any => ({ id, stage });
  const before = [job('1', 'reading'), job('2', 'checking'), job('3', 'ready')];
  const now = [job('1', 'ready'), job('2', 'failed'), job('3', 'ready')];
  assert.deepEqual(justEnded(before, now, null).map((j) => j.id), ['1', '2']);
  assert.deepEqual(justEnded(before, now, '1').map((j) => j.id), ['2']);
  assert.deepEqual(justEnded(now, now, null), []);
  assert.equal(stepState('docs', 'reading'), 'done');
  assert.equal(stepState('reading', 'reading'), 'now');
  assert.equal(stepState('checking', 'reading'), 'later');
});

test('a tried request says when the answer differs from the spec', () => {
  const r = (over = {}): any => ({ request_id: 'r', status: 200, duration_ms: 1, history_id: null, fits: true, note: null, redirects_to: null, needs_confirm: false, error: null, ...over });
  assert.deepEqual(resultWords(r()), { label: '200, matches the spec', tone: 'ok' });
  assert.equal(resultWords(r({ fits: false, note: 'total is text' })).label, '200, differs from the spec: total is text');
  assert.equal(resultWords(r({ status: 500, fits: null })).tone, 'warn');
  assert.equal(resultWords(r({ needs_confirm: true })).tone, 'warn');
  assert.deepEqual(resultWords(r({ status: 302, fits: null, redirects_to: 'login.example.com' })), {
    label: '302, redirects to login.example.com, not followed', tone: 'warn',
  });
});

test('a target nobody can call "not production" needs a tick', () => {
  const plan = (over = {}) => ({ origin: 'https://api.example.com', refused: null, unsure: null, ...over });
  assert.equal(mayTry(plan(), false), true);
  assert.equal(mayTry(plan({ unsure: 'x' }), false), false);
  assert.equal(mayTry(plan({ unsure: 'x' }), true), true);
  assert.equal(mayTry(plan({ refused: 'x' }), true), false);
  assert.equal(mayTry(plan({ origin: null }), true), false);
});

test('a reading shows a percentage only while files are read', () => {
  const at = { files_done: 12, files_total: 48 };
  assert.equal(readLine({ ...at, stage: 'reading', percent: 25 }), '25%, 12 of 48 files');
  assert.equal(readLine({ ...at, stage: 'reading', percent: null }), null);
  assert.equal(readLine({ ...at, stage: 'checking', percent: null }), null);
});

test('a reading never claims to be complete, and says why something is missing', () => {
  assert.equal(limitsText(0), 'Read from the code. Some routes or details may be missing.');
  assert.match(limitsText(1), / 1 needs a look\.$/);
  assert.match(limitsText(4), / 4 need a look\.$/);
  assert.doesNotMatch(checkLines(report(), [row()])[0].text, /all|nothing/i);

  const why = 'example.org/router v1.2.0 is not on this computer, so what it does is not known.';
  const empty = checkLines(report({ notes: [why] }), []);
  assert.deepEqual([empty[0].ok, empty[0].text], [false, 'No route was found in the code']);
  assert.deepEqual([empty[1].id, empty[1].text], ['notes', why]);
  const several = checkLines(report({ notes: [why, 'Another reason.'] }), [row()]).find((l) => l.id === 'notes');
  assert.deepEqual(several?.detail, [why, 'Another reason.']);
  assert.equal(checkLines(report(), [row()]).some((l) => l.id === 'notes'), false, 'an older reading has no reasons');
});
