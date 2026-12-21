// Round 4 Workflows editor fixes: validation races, undo keeping raw JSON
// drafts, ⌘S in the prompt zoom, Check branch presets, restart policy in
// version compare, the outward/side-effect classifier and the list sort.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { branchSide, edgeConditionPill } from '../src/modules/workflows/editor/canvasViewport.ts';
import { formatWorkflowText } from '../src/modules/workflows/editor/versionCompare.ts';
import { nodeSideEffect } from '../src/modules/workflows/sideEffects.ts';
import { splitGoals } from '../src/modules/workflows/list/workflowRows.ts';
import type { WorkflowNode } from '../src/lib/api/types.ts';

const EDITOR = new URL('../src/modules/workflows/editor/EditorPage.svelte', import.meta.url);
const snap = { snapshot: (v: unknown) => structuredClone(v) };
const node = (id: string, kind = 'agent_prompt', params: Record<string, unknown> = {}): WorkflowNode => ({ id, kind, name: id, x: 0, y: 0, params });

test('a slower, older Validate never overwrites a newer answer', async () => {
  const replies: ((v: unknown) => void)[] = [];
  const ctx = componentFunctions(EDITOR, ['validate'], {
    validateSeq: 0, workflowId: 'wf', graph: { nodes: [], edges: [] }, phone: false, phoneDraft: null, issues: [], problems: [1],
    showProblems: false, blockers: [], localBlockers: () => [], $state: snap,
    api: { post: () => new Promise((r) => replies.push(r)) }, toasts: { success() {} }, toastError() {},
  });
  const first = ctx.validate();
  const second = ctx.validate();
  replies[1]({ issues: [] });
  await second;
  replies[0]({ issues: [{ node_id: 'gone', edge_id: null, field: '', message: 'stale', class: 'save' }] });
  await first;
  assert.deepEqual(ctx.issues, [], 'the superseded reply is dropped');
});

test('undo keeps the invalid raw JSON of steps that still exist', () => {
  const ctx = componentFunctions(EDITOR, ['restoreGraphSnapshot'], {
    histVer: 0, editSeq: 0, dirty: false, selectedId: null, selectedEdgeId: null, graph: null,
    rawDrafts: { a: { text: '{', error: 'bad' }, b: { text: '[', error: 'bad' } },
  });
  ctx.restoreGraphSnapshot({ nodes: [node('a')], edges: [] });
  assert.deepEqual(Object.keys(ctx.rawDrafts), ['a'], 'a deleted step drops its draft, a surviving one keeps it');
});

test('⌘S saves from the prompt zoom; other dialogs still swallow it', () => {
  let saves = 0;
  const state = { zoom: { field: 'prompt', label: 'Prompt' }, starting: false, compareVersion: null, save: () => saves++, document: undefined };
  const ctx = componentFunctions(EDITOR, ['onKey', 'hasOpenModal', 'isEditableTarget'], state);
  const key = { metaKey: true, ctrlKey: false, altKey: false, key: 's', preventDefault() {}, target: null };
  ctx.onKey(key);
  assert.equal(saves, 1);
  ctx.zoom = null;
  ctx.starting = true;
  ctx.onKey(key);
  assert.equal(saves, 1, 'the start form keeps ⌘S to itself');
});

test('Check branches on its verdict, a condition on result', () => {
  assert.equal(branchSide('check', 'output.verdict == "achieved"'), 'yes');
  assert.equal(branchSide('check', 'output.verdict == "continue" || output.verdict == "blocked"'), 'no');
  assert.equal(branchSide('check', 'result == true'), null, 'a check never returns result');
  assert.equal(branchSide('condition', 'output.result == false'), 'no');
  assert.equal(edgeConditionPill(node('c', 'check'), 'verdict  ==  "achieved"'), 'Review');
});

test('version compare shows a restart-policy change', () => {
  const g = { nodes: [], edges: [] };
  assert.notEqual(formatWorkflowText(g, '', 'resume'), formatWorkflowText(g, '', 'fail'));
});

test('channel_notify without a channel says it posts to every enabled channel', () => {
  assert.match(nodeSideEffect(node('n', 'channel_notify', { message: 'hi' }))!.summary, /every enabled channel/);
  const write = nodeSideEffect(node('w', 'db_execute', { connection_id: 'c' }), [{ id: 'c', name: 'Shop', environment: 'dev' } as never])!;
  assert.deepEqual([write.badge, write.danger, write.summary], ['Writes DB', true, 'Writes to database “Shop”'], 'a Write SQL step is always an outward write');
});

test('the Workflows list keeps the Last run order inside each fold', () => {
  const { workflows, goals } = splitGoals([{ origin: undefined, id: 'new' }, { origin: 'goal', id: 'g' }, { origin: undefined, id: 'old' }]);
  assert.deepEqual([workflows.map((w) => w.id), goals.map((w) => w.id)], [['new', 'old'], ['g']]);
});
