// Editor authoring helpers: validation problems that name their step in
// plain words (editor/problemText.ts) and arrow-key travel between cards
// (editor/canvasViewport.ts `neighbourNode`).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { plainKeys, problemText } from '../src/modules/workflows/editor/problemText.ts';
import { neighbourNode } from '../src/modules/workflows/editor/canvasViewport.ts';
import { autoLayout } from '../src/modules/workflows/editor/autoLayout.ts';
import type { WorkflowGraph } from '../src/lib/api/types';

const n = (id: string, name = id, kind = 'agent_prompt') => ({ id, kind, name, x: 0, y: 0, params: {} });
const graph: WorkflowGraph = {
  nodes: [n('t', 'Start', 'manual_trigger'), n('a', 'Write tests'), n('b', 'Review'), n('c', 'Report'), n('z', 'Orphan')],
  edges: [{ id: 'e1', source: 't', target: 'a' }, { id: 'e2', source: 'a', target: 'b' }, { id: 'e3', source: 'a', target: 'c' }],
};

test('a problem names its step, once', () => {
  assert.equal(problemText({ node_id: 'a', edge_id: null, message: 'Write tests: set timeout_s before running.' }, graph), '“Write tests”: set a time limit before running.');
  assert.equal(problemText({ node_id: 'b', edge_id: null, message: 'continue_from names a step that does not exist: \'x\'.' }, graph),
    '“Review”: “Continue the conversation of” names a step that does not exist: \'x\'.');
});

test('a connection problem names both ends; a workflow problem stays as is', () => {
  assert.equal(problemText({ node_id: null, edge_id: 'e2', message: 'Invalid branch expression: x' }, graph), 'Connection “Write tests” → “Review”: Invalid branch expression: x');
  assert.equal(problemText({ node_id: null, edge_id: null, message: 'The workflow needs a Start step.' }, graph), 'The workflow needs a Start step.');
  assert.equal(plainKeys('Provide repo_id and story_id'), 'Provide a repository and a story');
});

test('arrow keys travel between cards by rows', () => {
  const l = autoLayout(graph);
  assert.equal(neighbourNode(l, 't', 'ArrowDown'), 'a');
  assert.equal(neighbourNode(l, 'a', 'ArrowUp'), 't');
  assert.equal(neighbourNode(l, 't', 'ArrowUp'), null);
  const [left, right] = l.layers[2];
  assert.equal(neighbourNode(l, left, 'ArrowRight'), right);
  assert.equal(neighbourNode(l, right, 'ArrowLeft'), left);
  assert.equal(neighbourNode(l, left, 'ArrowLeft'), null);
  assert.equal(neighbourNode(l, left, 'ArrowDown'), 'z', 'the Not connected row is last');
  assert.equal(neighbourNode(l, 'missing', 'ArrowDown'), null);
});
