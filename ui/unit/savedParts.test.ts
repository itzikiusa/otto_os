import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  addLink, exportRequest, GONE, groupRows, headersCopy, keyMember, mergeHeaders, moveLink, namesText, needsKeyText,
  noTokenText, partSummary, removeLink, scriptCopy, sortParts, tidyLinks, usedText, wholeRequest, withLogin, type SavedParts,
} from '../src/lib/api/savedParts.ts';
import { signedTokenHeader } from '../src/lib/api/apiSecretShapes.ts';

const part = (id: string, kind: string, data: object, over: object = {}): any =>
  ({ id, workspace_id: 'w', kind, name: id.toUpperCase(), data, used_by: 1, created_at: '', updated_at: '1', ...over });
const parts = (...list: any[]): SavedParts => new Map(list.map((p) => [p.id, p]));
const row = (key: string, value: string, enabled = true) => ({ key, value, enabled });
const draft = (over: object = {}): any =>
  ({ kind: 'http', headers: [], auth: { type: 'none' }, pre_request_script: '', post_response_script: '', ...over });
const pairs = (rows: readonly any[]) => rows.map((r) => `${r.key}: ${r.value}`);

test('links keep the person’s order and no empty lists', () => {
  const one = addLink(undefined, 'headers', 'a');
  assert.deepEqual(one, { headers: ['a'] });
  const two = addLink(one, 'headers', 'b');
  assert.deepEqual(addLink(two, 'headers', 'a'), two, 'one group is used once');
  assert.deepEqual(moveLink(two, 'headers', 'b', -1), { headers: ['b', 'a'] });
  assert.equal(moveLink(two, 'headers', 'a', -1), two);
  assert.deepEqual(withLogin(two, 'l'), { auth: 'l', headers: ['a', 'b'] });
  assert.equal(removeLink(one, 'headers', 'a'), undefined);
  assert.equal(tidyLinks({ headers: [], pre: [] }), undefined);
});

test('a later header replaces an earlier one of the same name, in any case', () => {
  const merged = mergeHeaders([
    [row('X-App', 'first'), row('Accept', 'a'), row('X-Two', '1'), row('x-two', '2')],
    [row('x-app', 'second'), row('ACCEPT', 'off', false)],
    [row('X-APP', 'own'), row('', 'no name')],
  ]);
  assert.deepEqual(pairs(merged), ['Accept: a', 'X-Two: 1', 'x-two: 2', 'X-APP: own']);
});

test('a request is sent with its groups, its scripts apart and its saved login', () => {
  const all = parts(
    part('g1', 'headers', { headers: [row('X-App', 'group')] }), part('g2', 'headers', { headers: [row('Accept', 'json')] }),
    part('s1', 'script', { code: 'one()' }), part('s2', 'script', { code: 'after()' }),
    part('l', 'auth', { auth: { type: 'bearer', token: { $secret: 'x' } } }),
  );
  const whole = wholeRequest(draft({
    headers: [row('x-app', 'own')], pre_request_script: 'own()', auth: { type: 'basic', username: 'u', password: 'p' },
    saved: { auth: 'l', headers: ['g1', 'g2'], pre: ['s1'], post: ['s2'] },
  }), all);
  assert.equal(whole.problem, undefined);
  assert.deepEqual(pairs(whole.draft.headers), ['Accept: json', 'x-app: own']);
  assert.deepEqual(whole.pre, [{ name: 'S1', code: 'one()' }, { name: null, code: 'own()' }]);
  assert.deepEqual(whole.post, [{ name: 'S2', code: 'after()' }]);
  assert.equal(whole.savedAuth, 'l');
  assert.equal(whole.draft.auth.type, 'bearer');
});

test('gRPC and messages take the headers only, a stream no scripts', () => {
  const all = parts(part('g', 'headers', { headers: [row('trace', '1')] }), part('s', 'script', { code: 'x()' }), part('l', 'auth', { auth: { type: 'bearer', token: 't' } }));
  const saved = { auth: 'l', headers: ['g'], pre: ['s'] };
  const grpc = wholeRequest(draft({ kind: 'grpc', saved }), all);
  assert.deepEqual([pairs(grpc.draft.headers), grpc.savedAuth, grpc.pre], [['trace: 1'], undefined, []]);
  const sse = wholeRequest(draft({ kind: 'sse', saved }), all);
  assert.deepEqual([sse.savedAuth, sse.pre], ['l', []]);
  const message = wholeRequest(draft({ kind: 'message', message: { headers: [row('own', '2')] }, saved }), all);
  assert.deepEqual(pairs((message.draft as any).message.headers), ['trace: 1', 'own: 2']);
  assert.deepEqual(message.draft.headers, []);
});

test('a preset that is gone, lacks its key or its token is never sent without', () => {
  const problem = (saved: object, ...list: any[]) => wholeRequest(draft({ saved }), parts(...list)).problem;
  assert.equal(problem({ auth: 'l' })?.message, GONE.auth);
  assert.equal(problem({ headers: ['l'] }, part('l', 'auth', {}))?.kind, 'headers', 'a preset of another kind is not it');
  assert.equal(problem({ pre: ['s'] })?.message, GONE.script);
  const jwt = part('l', 'auth', { auth: { type: 'jwt', signing_key: '' } }, { needs_key: true });
  assert.equal(problem({ auth: 'l' }, jwt)?.message, needsKeyText('L'));
  const oauth = (over: object) => part('l', 'auth', { auth: { type: 'oauth2', client_secret: { $secret: 'x' }, access_token: '', ...over } });
  assert.equal(problem({ auth: 'l' }, oauth({}))?.message, noTokenText('L'));
  assert.equal(problem({ auth: 'l' }, oauth({ access_token: { $secret: 'y' } })), undefined);
});

test('a copy leaves what is sent as it was', () => {
  const group = [row('X-App', 'group'), row('Accept', 'a'), row('Off', '1', false)];
  const own = [row('x-app', 'own')];
  const copy = headersCopy(group, [own]);
  assert.deepEqual(pairs(copy), ['Accept: a']);
  assert.deepEqual(pairs(mergeHeaders([[...copy, ...own]])), pairs(mergeHeaders([group, own])));
  const seen: string[] = [];
  new Function('seen', scriptCopy('Sign\nit', "const a = 1; seen.push('preset'); return;", "const a = 2; seen.push('own' + a);"))(seen);
  assert.deepEqual(seen, ['preset', 'own2'], 'its return and its names stay its own');
  assert.equal(scriptCopy('Sign', 'x()', ' '), 'x()');
});

test('an export has the headers and scripts written in and no link', () => {
  const all = parts(part('g', 'headers', { headers: [row('A', '1')] }), part('s', 'script', { code: 'x()' }), part('l', 'auth', { auth: { type: 'bearer', token: { $secret: 'k' } } }));
  const request: any = { id: 'r', headers: [row('B', '2')], auth: { type: 'none' }, extras: { v: 1, saved: { auth: 'l', headers: ['g'], pre: ['s'] } } };
  const out = exportRequest(request, all);
  assert.deepEqual([pairs(out.headers), out.auth.type, out.extras?.scripts], [['A: 1', 'B: 2'], 'bearer', { pre: 'x()' }]);
  assert.equal(out.extras?.saved, undefined);
  assert.ok(request.extras.saved, 'the request itself keeps its links');
  assert.equal(exportRequest({ ...request, extras: null }, all).extras, null);
});

test('the Content-Type of the body stays with the request', () => {
  const rows = [row('Content-Type', 'application/json'), row('X-App', '1'), row('', '')];
  assert.deepEqual(pairs(groupRows(rows, true).group), ['X-App: 1']);
  assert.equal(groupRows(rows, true).keep.length, 2);
  assert.equal(groupRows(rows, false).group.length, 2);
});

test('words about a preset', () => {
  assert.equal(usedText(1), 'used by 1 request');
  assert.equal(usedText(0), 'not used yet');
  assert.equal(partSummary(part('s', 'script', { code: '\n  // sign it\nx()' }), () => ''), '// sign it');
  assert.equal(partSummary(part('h', 'headers', { headers: [row('A', '1'), row('B', '2')] }), () => ''), 'A, B');
  assert.equal(keyMember({ type: 'jwt' } as any), 'signing_key');
  assert.equal(keyMember({ type: 'none' }), null);
  assert.equal(namesText(['a', 'b', 'c'], 2, 2), '• a\n• b\n• and 1 more\n• 2 requests you can’t see');
  assert.deepEqual(sortParts([part('b', 'script', {}), part('a', 'script', {}), part('c', 'auth', {})], 'script').map((p) => p.id), ['a', 'b']);
});

test('a signed token is never written out, only its place', () => {
  const line = JSON.stringify(signedTokenHeader({ type: 'jwt', header: '', prefix: 'Bearer', signing_key: 'top-secret' } as any));
  assert.match(line, /Authorization/);
  assert.match(line, /Bearer/);
  assert.doesNotMatch(line, /top-secret/);
});

test('every place that sends or copies a request asks for its presets first', () => {
  const read = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');
  for (const path of ['lib/stores/apiClient/execute.svelte.ts', 'modules/api/RequestBuilder.svelte', 'modules/api/CodeDialog.svelte', 'modules/api/requestActions.ts', 'lib/uiCommands/api.ts']) {
    assert.match(read(path), /savedAccess\.whole\(/, path);
  }
  assert.match(read('lib/stores/apiClient/collectionsSync.ts'), /savedAccess\.written\(/);
});
