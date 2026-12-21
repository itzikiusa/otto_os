import assert from 'node:assert/strict';
import { test } from 'node:test';
import { choices, missingOrigin, preview, requestMeta, slots } from '../src/modules/workflows/inspector/variables.ts';
import type { ApiRequest, WorkflowGraph, WorkflowNode } from '../src/lib/api/types';

function node(id: string, kind: string, params: unknown = {}): WorkflowNode {
  return { id, name: id.toUpperCase(), kind, x: 0, y: 0, params };
}
const start = node('start', 'manual_trigger', { inputs: [{ key: 'id' }] });
const first = node('a-1', 'agent_prompt');
const last = node('finish', 'agent_prompt', {
  prompt: 'For {input.id}, {steps.a-1.output.reply} {input.ok} {input.count} {"k":2} {{input.id}} \\{input.id}',
});
const graph: WorkflowGraph = {
  nodes: [start, first, last, node('sibling', 'agent_prompt')],
  edges: [{ id: 'e', source: 'start', target: 'a-1' }, { id: 'f', source: 'a-1', target: 'finish' }],
};

test('prompt inserts only real ancestors, marks pending outputs and matches the engine fixture', () => {
  assert.deepEqual(choices(graph, last).map(v => v.path), ['input.id', 'steps.a-1.output.reply']);
  const input = { id: 'A-9', count: 0, ok: false };
  const planned = preview(graph, last, input);
  assert.equal(planned.issue, '');
  assert.equal(planned.sources[1].state, 'pending');
  assert.equal(planned.sources[1].id, 'a-1');
  const actual = preview(graph, last, input, { 'a-1': { reply: 'keep {input.id}' } });
  assert.equal(actual.text, 'For A-9, keep {input.id} false 0 {"k":2} {{input.id}} {input.id}');
  assert.match(preview(graph, last, { ...input, id: ' ' }).issue, /input\.id.*START/);
  assert.match(preview(graph, last, input, { 'a-1': {} }).issue, /steps\.a-1\.output\.reply/);
  assert.match(preview(graph, { ...last, params: { prompt: '{input.constructor}' } }, {}).issue, /Missing/);
});

const req = {
  workspace_id: 'ws', name: 'Case', id: 'saved', updated_at: 'revision', method: 'GET',
  url: 'https://api.test/records/{{id}}?q={{id}}', body_mode: 'none', body: 'private payload',
} as ApiRequest;
const saved = requestMeta(req, 'ws');
const api = { ...last, kind: 'api_run', params: {
  request_id: req.id, method: 'GET', request_updated_at: 'revision', path_bindings: { id: 'input.id' },
} };

test('two path previews are encoded once without changing the request or exposing query values', () => {
  const before = JSON.stringify(req);
  assert.deepEqual(slots(req.url), ['id']);
  assert.deepEqual(slots('{{endpoint}}/records/:id'), ['id']);
  assert.deepEqual(slots('https://{{host}}/api?x={{token}}'), []);
  assert.equal(preview(graph, api, { id: 'A' }, {}, saved).text, 'GET https://api.test/records/A');
  assert.equal(preview(graph, api, { id: 'B /?#' }, {}, saved).text, 'GET https://api.test/records/B%20%2F%3F%23');
  for (const id of [undefined, '', ' ', '..', [], {}]) assert.ok(preview(graph, api, { id }, {}, saved).issue);
  assert.equal(JSON.stringify(req), before);
  assert.ok(!JSON.stringify(saved).includes('private payload'));
  const nested = { ...api, params: { ...api.params, path_bindings: { id: 'steps.a-1.output.body.id' } } };
  assert.match(preview(graph, nested, {}, { 'a-1': { body: { id: 42 } } }, saved).text, /records\/42$/);
});

test('preflight blocks changed methods, stale revisions, unsupported settings and foreign requests', () => {
  assert.match(preview(graph, api, {}, {}, { ...saved, method: 'POST' }).issue, /changed/);
  assert.match(preview(graph, api, {}, {}, { ...saved, updated: 'next' }).issue, /changed/);
  assert.throws(() => requestMeta(req, 'other'), /workspace/);
  assert.ok(requestMeta({ ...req, extras: { v: 1, transport: 'grpc' } }, 'ws').issue);
  assert.ok(requestMeta({ ...req, extras: { v: 1, scripts: { pre: 'test' } } }, 'ws').issue);
  for (const body_mode of ['raw', 'json', 'none'] as const) {
    assert.equal(requestMeta({ ...req, body_mode }, 'ws').mode, body_mode);
  }
});

test('missing dispatch references jump only within the active run', () => {
  const nodes = [{ node_id: 'prior' }];
  assert.deepEqual(missingOrigin('Invalid: Missing required value {input.id}.', nodes), { id: null });
  assert.deepEqual(missingOrigin('Missing required value {steps.prior.output.reply}.', nodes), { id: 'prior' });
  assert.equal(missingOrigin('Missing required value {steps.foreign.output}.', nodes), undefined);
  assert.equal(missingOrigin('An unrelated error', nodes), undefined);
});
