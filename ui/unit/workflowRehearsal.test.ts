import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { WorkflowGraph, WorkflowNode } from '../src/lib/api/types';
import { describeBound, graphSideEffects } from '../src/modules/workflows/sideEffects.ts';
import { observedSteps, rehearse, sampleFrom } from '../src/modules/workflows/runs/rehearsal.ts';
import { behaviorChanges } from '../src/modules/workflows/editor/versionCompare.ts';
import { credentialBindings } from '../src/modules/workflows/list/credentialBindings.ts';
import { actionOf, storedOf } from '../src/modules/workflows/recording/recordingModel.ts';
import { draftFrom, graphFrom, preview } from '../src/modules/workflows/recording/recordingDraft.ts';

const step = (id: string, kind: string, params: unknown = {}): WorkflowNode => ({ id, kind, name: id, params, x: 0, y: 0 });
const retry = { max_attempts: 1, backoff_ms: 1000, factor: 2 };
const send = { ...step('publish', 'http_request', { method: 'POST', url: 'https://orders.example.org/api?secret=private' }), retry };
const branch: WorkflowGraph = {
  nodes: [
    step('start', 'manual_trigger'), step('read', 'api_run', { request_id: 'item' }),
    step('eligible', 'condition', { expr: 'passed == true' }), send, step('declined', 'log'),
  ],
  edges: [
    { id: 'a', source: 'start', target: 'read' }, { id: 'b', source: 'read', target: 'eligible' },
    { id: 'c', source: 'eligible', target: 'publish', condition: 'output.result == true' },
    { id: 'd', source: 'eligible', target: 'declined', condition: 'output.result == false' },
  ],
};

test('one write step in eight rounds counts 8 before retries, 16 configured, 40 transient', () => {
  const loop = (max_iterations?: number, max_active_s?: number) =>
    step('loop', 'loop', { steps: [send], max_iterations, max_active_s });
  const estimate = (n: WorkflowNode) => graphSideEffects({ nodes: [n], edges: [] })[0].bound!;
  assert.deepEqual(estimate(loop(8)), { beforeRetries: 8, withRetries: 16, transientCeiling: 40, loop: true, fanOut: false });
  assert.match(describeBound(estimate(loop(8)), 'http_request'), /Up to 8 requests before retries/);
  assert.equal(estimate(loop()).beforeRetries, 3);
  assert.equal(estimate(loop(0)).beforeRetries, 1);
  assert.equal(estimate(loop(80)).beforeRetries, 10);
  assert.equal(estimate(loop(80, 300)).beforeRetries, 50);
  assert.equal(estimate({ ...loop(8), retry }).withRetries, 32);
  assert.match(describeBound(estimate(step('tell', 'channel_notify'))), /sends unknown/);
});

test('three run samples, local edits, selected entry, exact decisions and safe destination', () => {
  for (const passed of [true, false, undefined]) {
    const run = { input: { passed: false, token: 'private', id: 12345678, nested: { message: 'private' } },
      nodes: [{ node_id: 'read', status: 'success' as const, logs: ['private'], output: {
        passed, status: 200, headers: ['private'], body: 'private', auth: { bearer: 'private' },
      } }] };
    const sample = sampleFrom(branch, run);
    assert.doesNotMatch(JSON.stringify(sample), /private|12345678|token|auth|headers/);
    assert.equal((sample.outputs.read as {status: number}).status, 200);
    // JSON cannot contain undefined. Missing fields resolve to null.
    if (passed === undefined) delete (sample.outputs.read as {passed?: boolean}).passed;
    const result = rehearse(branch, '', sample);
    assert.deepEqual(result[2].edges.map(e => e.outcome), passed ? ['selected', 'skipped'] : ['skipped', 'selected']);
    assert.equal(result[3].effects.length, passed ? 1 : 0);
    sample.outputs.read = { passed: true };
    const edited = rehearse(branch, 'read', sample);
    assert.deepEqual(edited.map(row => row.id), ['read', 'eligible', 'publish', 'declined']);
    assert.equal(edited[2].effects[0].summary, 'POST request to orders.example.org');
    assert.equal(edited[2].effects[0].bound?.withRetries, 2);
    assert.equal(edited[3].outcome, 'skipped');
    assert.equal(run.nodes[0].output.passed, passed);
    assert.equal(rehearse(branch, 'eligible', sample)[1].outcome, 'skipped');
  }
});

test('unknown outputs, unsupported expressions, approvals and redacted paths hold writes', () => {
  for (const replacement of [branch.nodes[2], step('eligible', 'condition', { expr: 'int(x) > 8' }), step('eligible', 'human_approval')]) {
    const graph = { ...branch, nodes: branch.nodes.map(n => n.id === 'eligible' ? replacement : n) };
    for (const sample of [{}, { read: { passed: '[replace]' } }]) {
      const rows = rehearse(graph, '', { input: {}, outputs: sample });
      assert.equal(rows[3].outcome, 'unresolved');
      assert.deepEqual(rows[3].effects, []);
    }
  }
});

test('version comparison identifies paths, operation and retry changes, ignoring geometry', () => {
  const before = structuredClone(branch);
  before.nodes[1].x = 900;
  assert.deepEqual(behaviorChanges({ graph: before }, { graph: branch }), []);
  before.nodes[3].retry = null;
  before.edges[2].condition = 'output.result == false';
  const changes = behaviorChanges({ graph: before }, { graph: branch }).join('\n');
  assert.match(changes, /retries 0 → 1/);
  assert.match(changes, /2 with retries/);
  assert.match(changes, /Added path · eligible → publish · output.result == true/);
  assert.doesNotMatch(changes, /private/);
});

test('copy lists nested bindings without revealing auth, references or URLs', () => {
  const graph = { nodes: [step('check', 'loop', { steps: [step('call', 'api_run', {
    request_id: 'private', auth: { type: 'bearer', token: 'private' }, environment_id: 'private',
    ssh_connection_id: 'private', headers: ['private'],
  })] }), step('database', 'db_execute', { connection_id: 'private', allow_write: true })], edges: [] };
  const text = credentialBindings(graph).join('\n');
  assert.match(text, /check → call.*saved request/);
  assert.match(text, /API environment/);
  assert.match(text, /database connection/);
  assert.doesNotMatch(text, /private/);
});

test('restart revalidates saved GET reference, swaps build, gates PR and identifies missing Jira text', () => {
  const actions = [
    { kind: 'navigate', module: 'ci' }, { kind: 'build.open', number: 15, controller: 'ci', job: 'build' },
    { kind: 'api.read', request: 'item', url: 'private', body: 'private', response: 'private' },
    { kind: 'pr.review', repo: 'site', number: 91, verdict: 'changes' },
    { kind: 'jira.comment', issue: 'APP-31', text: 'private' },
  ].map((a, i) => ({ ...a, at: i + 1 }));
  assert.equal(actionOf({ ...actions[2], request: 'https://invalid/' }), null);
  const stored = storedOf(JSON.stringify({ v: 1, recordedAt: 10, actions }))!;
  assert.doesNotMatch(JSON.stringify(stored), /private/);
  const draft = draftFrom(stored.actions);
  assert.equal(draft.removed[0].kind, 'navigate');
  const edits = { values: { build: '27' } };
  const lines = preview(draft, edits);
  assert.match(lines[0].text, /#27/);
  assert.equal(lines[2].stop, true);
  assert.match(lines.at(-1)!.text, /Comment text was omitted/);
  const graph = graphFrom(draft, edits);
  assert.match((graph.nodes[1].params as {prompt: string}).prompt, /\{input\.build\}/);
  assert.deepEqual(graph.nodes[2].params, { method: 'GET', request_id: 'item' });
  assert.deepEqual(graph.nodes.slice(3).map(n => n.kind), ['human_approval', 'log', 'human_approval', 'log']);
});

test('compare a captured retry with the original preview, then change just the simulated upstream value', () => {
  const run = {
    input: {},
    nodes: [
      { node_id: 'read', status: 'success' as const, logs: [], output: { passed: true } },
      { node_id: 'publish', status: 'success' as const, attempts: 2, logs: ['private'], output: { status: 201 } },
      { node_id: 'declined', status: 'skipped' as const, logs: [] },
    ],
  };
  const history = observedSteps(branch, run);
  const sample = sampleFrom(branch, run);
  const rows = rehearse(branch, '', sample);
  assert.equal(history.get('publish'), 'Recorded run · success · 2 attempts');
  assert.equal(history.get('declined'), 'Recorded run · skipped');
  assert.equal(rows[3].effects[0].bound?.withRetries, run.nodes[1].attempts);
  sample.outputs.read = { passed: false };
  assert.equal(rehearse(branch, '', sample)[3].effects.length, 0);
  assert.equal(history.get('publish'), 'Recorded run · success · 2 attempts');
});

test('a partial response cannot establish that an omitted field is missing', () => {
  const graph = structuredClone(branch);
  graph.nodes[2].params = { expr: 'body.missing == null' };
  const scenario = { input: {}, outputs: { read: { status: 200, truncated: true, body: {} } } };
  assert.equal(rehearse(graph, '', scenario)[3].outcome, 'unresolved');
  graph.nodes[2].params = { expr: 'status == 200' };
  const steps = rehearse(graph, '', scenario);
  assert.equal(steps[2].edges[0].outcome, 'selected');
  assert.equal(steps[3].outcome, 'unresolved');
  assert.deepEqual(steps[3].effects, []);
});

test('sample round-trip holds omitted body checks and incomplete opaque consumers', () => {
  const graph = structuredClone(branch);
  for (const flags of [{}, { truncated: true }, { too_large: true }]) {
    const sample = sampleFrom(graph, { input: {}, nodes: [
      { node_id: 'read', status: 'success', logs: [], output: {
        status: 200, body: { id: 'private' }, token: 'private', ...flags,
      } },
    ] });
    const text = JSON.stringify(sample);
    assert.doesNotMatch(text, /private|token/);
    const scenario = JSON.parse(text);
    for (const expr of ['body.id == null', 'token == null']) {
      graph.nodes[2].params = { expr };
      assert.equal(rehearse(graph, '', scenario)[3].outcome, 'unresolved');
    }
    graph.nodes[2].params = { expr: 'status == 200' };
    const rows = rehearse(graph, '', scenario);
    assert.equal(rows[2].edges[0].outcome, 'selected');
    assert.equal(rows[3].effects.length, Object.keys(flags).length ? 0 : 1);
    scenario.outputs.read = { status: 200, nested: [scenario.outputs.read] };
    assert.equal(rehearse(graph, '', scenario)[3].effects.length, Object.keys(flags).length ? 0 : 1);
  }
});
