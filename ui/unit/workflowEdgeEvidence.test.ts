import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { NodeRunState, WorkflowGraph, WorkflowNode } from '../src/lib/api/types.ts';
import { BRANCH_CONDITIONS, branchSide, edgeConditionPill, edgeSuggestions, needsEdgeReview } from '../src/modules/workflows/editor/canvasViewport.ts';
import { ruleFields } from '../src/modules/workflows/editor/conditionRule.ts';
import { rehearse } from '../src/modules/workflows/runs/rehearsal.ts';
import { runEvidence } from '../src/modules/workflows/runs/edgeEvidence.ts';

const step = (id: string, kind: string): WorkflowNode => ({ id, name: id, x: 0, y: 0, kind, params: {} });
const state = (node_id: string, output: unknown): NodeRunState => ({ node_id, output, status: 'success', logs: [], attempts: 1 });
const edges = (kind: string) => BRANCH_CONDITIONS[kind].map((condition, i) => ({ id: String(i), source: 'gate', target: i ? 'deny' : 'post', condition }));

test('both presets survive save and reload with the correct scope, without treating legacy edges as safe', () => {
  for (const kind of ['condition', 'check']) {
    const saved = JSON.stringify(edges(kind));
    const [yes, no] = JSON.parse(saved);
    assert.equal(branchSide(kind, yes.condition), 'yes');
    assert.equal(branchSide(kind, no.condition), 'no');
    assert.match(yes.condition, /^output\./);
    assert.match(no.condition, /^output\./);
  }
  for (const c of ['result == true', 'result == false', 'verdict != "achieved"', 'output.verdict != "achieved"', 'approved==false']) {
    assert.ok(needsEdgeReview(c));
    assert.equal(branchSide('condition', c), null);
    assert.equal(branchSide('check', c), null);
  }
  for (const kind of ['script', 'check', 'condition', 'review_run', 'api_run', 'human_approval', 'other']) {
    for (const c of edgeSuggestions(kind, true)) assert.match(c, /^(?:has\()?output\./);
  }
  assert.ok(!needsEdgeReview('input.result == true && run.input.message == "result == true"'));
  assert.equal(ruleFields([]).at(-1)?.field, 'result');
});

test('recorded branch with one retry runs the expected outward step once and keeps the first explicit null', () => {
  const graph = {
    nodes: [step('fetch', 'api_run'), step('gate', 'condition'), step('post', 'channel_notify'), step('deny', 'channel_notify')],
    edges: [{ id: 'in', source: 'fetch', target: 'gate' }, ...edges('condition')],
  };
  const payload = { items: [{ id: null }] };
  const run = { input: { items: [{ id: 'private' }] }, nodes: [
    { ...state('fetch', payload), attempts: 2 },
    { ...state('gate', { ...payload, result: true }), logs: ['edge → deny not taken (output.result == false)'] },
    state('post', { sent: 1 }),
    { ...state('deny', null), status: 'skipped' as const, attempts: 0 },
  ] };
  const preview = rehearse(graph, 'fetch', { input: run.input, outputs: { fetch: payload } });
  const chosen = preview.filter(step => step.outcome === 'selected' && step.effects.some(effect => effect.kind === 'channel_notify')).map(s => s.id);
  assert.deepEqual(chosen, ['post']);
  const observed = runEvidence(run, graph);
  assert.deepEqual(observed.effects.filter(e => e.kind === 'channel_notify').map(e => e.id), chosen);
  assert.deepEqual(observed.branches.map(b => [b.target, b.state]), [['post', 'Matched'], ['deny', 'Skipped']]);
  assert.match(observed.branches[1].reason, /output.result is true/);
  assert.equal(observed.retries, 1);
  assert.deepEqual(observed.effects.filter(e => e.kind === 'channel_notify').map(e => [e.id, e.attempts]), [['post', 1]]);
  assert.deepEqual(observed.nulls.map(n => [n.path, n.id, n.before, n.count]), [['$.items[0].id', 'fetch', 'present', 2]]);
  assert.ok(!JSON.stringify(observed).includes('private'));
});

test('separate branches, array paths, missing keys and explicit input nulls stay distinct', () => {
  const graph: WorkflowGraph = {
    nodes: [step('a', 'log'), step('b', 'log'), step('c', 'log')],
    edges: [{ id: 'ab', source: 'a', target: 'b' }],
  };
  const run = { input: { present: null }, nodes: [
    state('b', { other: null }), state('a', { present: null, 'x.y': null }), state('c', { other: null }),
  ] };
  const observed = runEvidence(run, graph);
  assert.deepEqual(observed.nulls.filter(n => n.path === '$.other').map(n => n.id).sort(), ['b','c']);
  assert.equal(observed.nulls.find(n => n.path === '$.present')?.id, null);
  assert.equal(observed.nulls.find(n => n.path === '$["x.y"]')?.before, 'missing');
});

test('the trace distinguishes missing values, failed evaluation, partial evidence, and absent logs', () => {
  const graph = { nodes: [step('gate', 'api_run'), step('post', 'log')], edges: [{ id: 'e', source: 'gate', target: 'post', condition: 'output.body.ok' }] };
  const source = state('gate', {});
  const decision = (logs: string[]) => runEvidence({ input: {}, nodes: [{ ...source, logs }] }, graph).branches[0];
  assert.equal(decision([]).state, 'Unknown');
  assert.match(decision(['edge → post not taken (output.body.ok) · evaluation failed · output.body.ok is missing']).reason, /evaluation failed.*missing/);
  assert.equal(decision(['Inconclusive · response body incomplete. Held edge to post (output.body.ok)']).state, 'Held');
});

test('warning, approval and custom labels fit adjacent 116 px fan-out midpoints', () => {
  const approval = step('gate', 'human_approval');
  assert.equal(edgeConditionPill(approval, 'output.approved == true'), 'Approved');
  assert.equal(edgeConditionPill(approval, 'output.approved == false'), 'Denied');
  for (const c of ['result == false', 'output.approved == true', 'input.score >= 80 && output.result']) {
    assert.ok(edgeConditionPill(approval, c).length * 6.8 + 20 < 116);
  }
});

test('a join only inherits nulls from the paths that matched, with source-keyed fields', () => {
  const graph = {
    nodes: [step('a', 'log'), step('b', 'log'), step('c', 'log'), step('join', 'log')],
    edges: ['a', 'b', 'c'].map(source => ({ id: source, source, target: 'join', condition: 'output.result == true' })),
  };
  const run = { input: {}, nodes: [
    state('a', { result: true, x: null }), state('b', { result: true, y: null }),
    state('c', { result: false, z: null }), state('join', { a: { x: null }, b: { y: null }, c: { z: null } }),
  ] };
  const observed = runEvidence(run, graph);
  assert.deepEqual(observed.nulls.map(n => [n.id, n.count]), [['a',2], ['b',2], ['c',1], ['join',1]]);
  assert.equal(observed.nulls.at(-1)?.path, '$.c.z');
});

test('large runs disclose incomplete coverage without traversing unbounded outputs', () => {
  const graph = { nodes: [step('large', 'log')], edges: [] };
  const observed = runEvidence({ input: {}, nodes: [state('large', Array(5000).fill(null))] }, graph);
  assert.ok(observed.limited);
  assert.equal(observed.nulls.length, 4096);
});
