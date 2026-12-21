import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { runPostResponse } from '../src/lib/api/scripts.ts';
import { assertionCounts, requestDefinitionHref, evaluateContract, generateResponseTests, graphErrors, type ResponseRule } from '../src/modules/api/responseChecks.ts';
import { compareTimings, previousSuccessfulRequest, redactedExcerpt, ResponseDiffHistory, snapshotFromResponse, summarizeResponseDelta } from '../src/modules/api/responseDiff.ts';
import { evalJsonPath } from '../src/modules/api/responseSearch.ts';
import { childPath } from '../src/lib/api/jsonTree.ts';

const rules: ResponseRule[] = [
  { path: '$.data.id', mode: 'required' },
  { path: '$.data["a.b"]["01"]', mode: 'required' },
  { path: '$.data.items', mode: 'optional' },
  { path: '$.data.timestamp', mode: 'ignore' },
];
const fields = { id: 17, 'a.b': { '01': 'private fixture value' }, timestamp: 1000, items: [1] };
const response = (data: unknown) => ({ body: JSON.stringify({ data }) });
const original = response(fields);

test('contracts detect missing fields, type changes and incomplete evidence independently', () => {
  const check = (data: unknown) => evaluateContract(original, response(data), rules);
  const valid = check({ ...fields, id: 22, timestamp: 'new', items: undefined });
  assert.equal(valid.result, 'Passed');
  assert.deepEqual(valid.lines.map(l => l.outcome), ['Passed', 'Passed', 'Skipped', 'Ignored']);
  assert.equal(check({ ...fields, items: {} }).result, 'Failed');
  assert.equal(check({ ...fields, id: undefined }).result, 'Failed');
  assert.equal(check({ ...fields, id: null }).result, 'Failed');
  assert.equal(check({ ...fields, 'a.b': { 1: 'value' } }).result, 'Failed');
  assert.equal(evaluateContract(original, { ...original, truncated: true }, rules).result, 'Inconclusive');
  assert.equal(evaluateContract({ ...original, too_large: true }, original, rules).result, 'Inconclusive');
  assert.equal(evaluateContract(original, original, [rules[3]]).result, 'Inconclusive');
});

test('generated checks run in the API script runtime without emitting response values or evaluating keys', () => {
  const key = '"); pm.test("injected", () => {}); //';
  const data = { ...fields, [key]: false };
  const generated = generateResponseTests({ data }, [...rules, { path: childPath('$.data', key), mode: 'required' }]);
  assert.doesNotMatch(generated, /private fixture value|timestamp/);
  const verify = (value: unknown) => {
    const report = runPostResponse(generated, { bodyText: response(value).body, headers: {}, code: 200, status: 'OK', responseTime: 1 }, {});
    assert.equal(report.error, undefined);
    assert.equal(report.tests.length, 4);
    return report.tests.map(t => t.passed);
  };
  const absent = runPostResponse(generated, { bodyText: response({ ...data, items: undefined }).body, headers: {}, code: 200, status: 'OK', responseTime: 1 }, {});
  assert.equal(absent.tests.length, 3);
  assert.match(absent.logs.join(' '), /Skipped optional field/);
  assert.deepEqual(verify(data), [true, true, true, true]);
  assert.deepEqual(verify({ ...data, id: '17', items: {}, [key]: undefined }), [false, true, false, false]);
});

test('excerpt masks only selected paths, never rounds other ids, and fails closed on missing selections', () => {
  const body = '{"a.b":"hidden","a":{"b":"public"},"items":[{"secret":"private"}],"id":9007199254740993}';
  const copy = redactedExcerpt(body, ['$["a.b"]', '$.items[0].secret']);
  assert.ok(copy);
  assert.doesNotMatch(copy, /hidden|private/);
  assert.match(copy, /public/);
  assert.match(copy, /9007199254740993/);
  assert.equal(redactedExcerpt(body, ['$["a.b"]', '$.missing']), null);
  assert.equal(redactedExcerpt(body, []), null);
  assert.equal(redactedExcerpt(body.slice(0, -1), ['$.id']), null);
});

test('selected environments reach the send lane once each, with partial GraphQL failures and stable last success', async t => {
  const sent: string[] = [];
  const { ApiExecute } = loadSource(new URL('../src/lib/stores/apiClient/execute.svelte.ts', import.meta.url), {
    '../../api/client': { api: { long: {
      async post(url: string, body: {environment_id: string}) {
        assert.equal(url, '/fixture/execute');
        const env = body.environment_id;
        sent.push(env);
        const fail = env === 'qa';
        const payload = fail
          ? { data: { users: [{ 'profile.name': null }], id: 'wrong' }, errors: [{ message: 'Unavailable', path: ['users', 0, 'profile.name'] }] }
          : { data: fields };
        return { status: fail ? 500 : 200, status_text: fail ? 'Error' : 'OK', duration_ms: fail ? 19 : 8,
          body: JSON.stringify(payload), content_type: 'application/json', headers: [],
          trace: [{ label: 'Waiting (TTFB)', level: 'timing', ms: fail ? 16 : 5 }], size_bytes: JSON.stringify(payload).length };
      },
    } }, isAbortError: () => false, newHostConfirmHost: () => null },
    '../../live': { appLive: { connected: () => false } },
    '../../toast.svelte': { toasts: {} },
    '../../api/scripts': {},
    '../../api/scriptRunner': {},
    '../../api/graphqlVars': { parseGraphqlVariables: () => ({}) },
    './model': { liveKv: (pairs: unknown[]) => pairs },
  });
  const slot = {};
  const draft = { tabId: 'a', method: 'POST', url: 'https://fixture.invalid', body_mode: 'graphql', body: '{ users { name } }', headers: [], query: [] };
  const host = {
    draft, wsId: () => 'fixture', base: () => '/fixture', activeEnv: { id: 'dev' }, loadHistory() {},
    tabSet: { tabs: [draft], slot: () => slot, patchSlot: (_id: string, patch: object) => Object.assign(slot, patch), cancelExecute() {} },
  };
  const execute = new ApiExecute(host);
  const history = new ResponseDiffHistory();
  for (const id of ['dev', 'qa', 'qa']) {
    host.activeEnv = { id };
    const r = await execute.execute();
    assert.ok(r);
    history.observe('a', snapshotFromResponse(r, id));
  }
  assert.deepEqual(sent, ['dev', 'qa', 'qa']);
  t.diagnostic(`Expected 3 requests (dev 200, qa 500, qa 500). Recorded ${sent.length} sends: ${sent.join(', ')}`);
  const { latest, lastSuccess, previous } = history.get('a');
  assert.ok(latest && lastSuccess && previous);
  assert.equal(previous.status, 500);
  assert.equal(requestDefinitionHref('failing request#1'), '#/api/failing%20request%231');
  assert.equal(latest.status, 500);
  assert.equal(lastSuccess.status, 200);
  assert.equal(history.get('b').lastSuccess, null);
  assert.equal(summarizeResponseDelta(lastSuccess, latest).durationDeltaMs, 11);
  const phases = compareTimings(lastSuccess, latest);
  assert.equal(phases.find(p => p.label === 'Waiting (TTFB)')?.delta, 11);
  assert.equal(phases.find(p => p.label === 'TLS (reported)')?.delta, null);
  const parsed = JSON.parse(latest.body);
  const errors = graphErrors(parsed);
  assert.deepEqual(errors, [{ path: '$.data.users[0]["profile.name"]', message: 'Unavailable' }]);
  assert.equal(evalJsonPath(parsed, errors[0].path), null);
  assert.equal(evaluateContract(lastSuccess, latest, rules).result, 'Failed');
  assert.equal(evaluateContract(lastSuccess, { ...latest, truncated: true }, rules).result, 'Inconclusive');
  assert.deepEqual(assertionCounts([{ assertions: [{ passed: true }, { passed: false, skipped: true }, { passed: false }] }]),
    { passed: 1, failed: 1, skipped: 1 });
});

test('history comparison excludes newer, mismatched and cross-workspace responses', () => {
  const identity = { method:'GET', url:'https://{{host}}/a', workspaceId:'one', recordedAt:'2026-01-04', before:Date.now() };
  const match = { method:'GET', url:'https://fixture.invalid/a', workspace_id:'one', request_id:null, status:200, executed_at:'2026-01-01' };
  const anchor = { ...match, status:500, executed_at:'2026-01-04' };
  const history = [
    { ...match, executed_at:'2026-01-05' }, anchor, { ...match, status:400 }, { ...match, method:'POST' },
    { ...match, workspace_id:'two' }, { ...match, url:match.url + 'b' }, { ...match, request_id:'other' }, match,
  ];
  assert.equal(previousSuccessfulRequest(history, identity), match);
  assert.equal(previousSuccessfulRequest(history.slice(0,-1), identity), undefined);
  assert.equal(previousSuccessfulRequest([anchor,...history], identity), undefined);
  assert.equal(previousSuccessfulRequest(history, { ...identity, requestId:'other', recordedAt:undefined })?.request_id, 'other');
});

test('timing deltas distinguish locally measured setup and server-reported TLS or server time', () => {
  function measured(values: number[]) {
    return snapshotFromResponse({ status:200, status_text:'OK', duration_ms:80, size_bytes:2, content_type:null, body:'{}',
      trace: ['DNS','Connection','TLS (reported)','Server (reported)'].map((label, i) => ({ label, level:'timing', ms:values[i] })),
    }, 'response');
  }
  const timings = compareTimings(measured([2,3,8,17]),measured([1,4,12,22]));
  assert.deepEqual(timings.map(row => row.delta), [-1,1,4,5]);
});
