// Scripts the daemon runs: what is sent, the one question before a new one, and
// when a person's own text needs none.
import assert from 'node:assert/strict';
import test from 'node:test';
import { loadSource } from './sourceHarness.ts';
import * as scriptLangs from '../src/lib/api/scriptLangs.ts';
import { typedScripts, scriptPlace } from '../src/lib/stores/apiClient/typedScripts.ts';

class ApiError extends Error {
  readonly status: number;
  constructor(status: number, message: string) { super(message); this.status = status; }
}
const state = Object.assign((v: unknown) => v, { raw: (v: unknown) => v });
const done = { logs: ['hi'], error: null, error_line: null, tests: [{ name: 't', passed: true, error: null }], vars: {}, request: null };

function setup(answer: (path: string, body: any) => any, host: object | null = {}) {
  const calls: { path: string; body: any }[] = [];
  const post = async (path: string, body: any) => { calls.push({ path, body: structuredClone(body) }); return answer(path, body); };
  const savedAccess: any = { question: null, host };
  const { scriptRuns } = loadSource(new URL('../src/lib/stores/apiClient/scriptRuns.svelte.ts', import.meta.url), {
    '../../api/client': { ApiError, api: { post, long: { post } }, isAbortError: (e: any) => e?.name === 'AbortError' },
    '../../api/scriptLangs': scriptLangs, '../../loadError': { providerErrorText: String },
    '../apiClient.svelte': { apiClient: { base: () => '/w' } }, './savedAccess.svelte': { savedAccess },
    './typedScripts': { typedScripts, scriptPlace },
  }, { $state: state, DOMException });
  return { scriptRuns, savedAccess, calls };
}
const needs = () => { throw new ApiError(409, 'needs_confirm=script: you have not approved this script yet'); };
const input = (vars: Record<string, string> = {}): any => ({ kind: 'pre', code: 'x', vars, request: { method: 'GET', url: 'u', headers: [], body: '' } });
const step = (name: string | null, code = 'x'): any => ({ name, code, lang: 'python' });
const plain = (v: unknown) => JSON.parse(JSON.stringify(v));

test('a Keychain value goes as its name, and only what changed comes back as written', async () => {
  const { scriptRuns, calls } = setup((_p, b) => ({ ...done, vars: { ...b.vars, a: '2', own: 'n' } }));
  const out = await scriptRuns.run(step('P'), input({ a: '1', b: '1' }), 't1:pre', ['key'], new AbortController().signal);
  assert.equal(calls[0].path, '/w/scripts/run');
  assert.deepEqual(calls[0].body.vars, { key: '{{key}}', a: '1', b: '1' });
  assert.equal(calls[0].body.approve, undefined);
  assert.deepEqual(plain(out.run.writes), { a: '2', own: 'n' });
  assert.deepEqual(plain(out.vars), { a: '2', b: '1', own: 'n' }, 'the next script doesn’t read the name as a value');
});

test('a new script is shown once; a no stops the send', async () => {
  const { scriptRuns, savedAccess, calls } = setup((_p, b) => (b.approve ? done : needs()));
  const yes = scriptRuns.run(step('Sign'), input(), 't2:pre', [], new AbortController().signal);
  await new Promise((r) => setImmediate(r));
  assert.equal(savedAccess.question.step.code, 'x');
  savedAccess.question.answer(true);
  assert.deepEqual(plain((await yes).run.logs), ['hi']);
  assert.deepEqual(calls.map((c) => !!c.body.approve), [false, true]);
  assert.equal(savedAccess.question, null);

  const no = scriptRuns.run(step('Sign'), input(), 't2:pre', [], new AbortController().signal);
  await new Promise((r) => setImmediate(r));
  savedAccess.question.answer(false);
  await assert.rejects(no, { name: 'AbortError' });
  assert.equal(calls.length, 3, 'nothing runs after a no');
});

test('stopping the send takes the question away', async () => {
  const { scriptRuns, savedAccess } = setup(needs);
  const stop = new AbortController();
  const run = scriptRuns.run(step('Sign'), input(), 't3:pre', [], stop.signal);
  await new Promise((r) => setImmediate(r));
  stop.abort();
  await assert.rejects(run, { name: 'AbortError' });
  assert.equal(savedAccess.question, null);
});

test('without a page to ask on, it says where to approve it', async () => {
  const { scriptRuns } = setup(needs, null);
  await assert.rejects(scriptRuns.run(step('Sign'), input(), 't4:pre', [], new AbortController().signal), /Send the request from the API page/);
});

test('what a person typed here runs without the question; a preset never does', async () => {
  const { scriptRuns, calls } = setup((_p, b) => (b.approve ? done : needs()));
  typedScripts.edited('t5:pre', '', 'mine');
  await scriptRuns.run(step(null, 'mine'), input(), 't5:pre', [], new AbortController().signal);
  assert.deepEqual(calls.map((c) => c.body.approve), [true]);
  const preset = scriptRuns.run(step('Sign', 'mine'), input(), 't5:pre', [], AbortSignal.abort());
  await assert.rejects(preset, { name: 'AbortError' });
  assert.equal(calls[1].body.approve, undefined);
});

test('an error keeps its line, for the send and for the editor', async () => {
  const { scriptRuns } = setup(() => ({ ...done, error: 'NameError: y', error_line: 3 }));
  const out = await scriptRuns.run(step('P'), input(), 't6:pre', [], new AbortController().signal);
  assert.equal(out.run.error, 'line 3: NameError: y');
  assert.deepEqual(plain(scriptRuns.problem), { lang: 'python', code: 'x', message: 'NameError: y', line: 3 });
});

test('saving approves only the person’s own text', async () => {
  const { scriptRuns, calls } = setup(() => null);
  typedScripts.edited('t7:pre', '', 'mine');
  await scriptRuns.approveDraft({ tabId: 't7', pre_request_script: 'mine', pre_lang: 'go', post_response_script: 'imported', post_lang: 'shell' });
  assert.deepEqual(calls, [{ path: '/w/scripts/approve', body: { lang: 'go', code: 'mine' } }]);
});
