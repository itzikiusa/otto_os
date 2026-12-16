/// <reference lib="dom" />
// Cluster workspace single-key shortcuts (a11y P3): scoped to focus inside the
// workspace (or nowhere), and the letters can be switched off.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SINGLE_KEYS, inWorkspace } from '../src/modules/kubernetes/workspaceKeys.ts';

import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { componentFunctions } from './componentFunctions.ts';

class FakeNode {
  parent: FakeNode | null;
  constructor(parent: FakeNode | null = null) {
    this.parent = parent;
  }
}
(globalThis as { Node?: unknown }).Node ??= FakeNode;
const root = Object.assign(new FakeNode(), { contains(n: FakeNode) { for (let c: FakeNode | null = n; c; c = c.parent) if (c === root) return true; return false; } });
const doc = { body: new FakeNode(), documentElement: new FakeNode() } as unknown as Document;

test('keys count only inside the workspace, or with focus on nothing', () => {
  const NodeCtor = (globalThis as unknown as { Node: typeof FakeNode }).Node;
  const inside = new NodeCtor(root as unknown as FakeNode);
  const elsewhere = new NodeCtor(null);
  const r = root as unknown as Element;
  assert.equal(inWorkspace(inside as unknown as EventTarget, r, doc), true);
  assert.equal(inWorkspace((doc as unknown as { body: EventTarget }).body, r, doc), true, 'body focus (nothing focused) still works');
  assert.equal(inWorkspace(elsewhere as unknown as EventTarget, r, doc), false, 'sidebar / another pane');
  assert.equal(inWorkspace(inside as unknown as EventTarget, undefined, doc), false, 'unmounted workspace');
});

test('the opt-out covers the letters but not Enter / Escape', () => {
  for (const k of ['l', 's', 'd', 'y', 'j', 'k', 'r', 'n', '/', '?']) assert.ok(SINGLE_KEYS.has(k), k);
  assert.ok(!SINGLE_KEYS.has('Enter'));
  assert.ok(!SINGLE_KEYS.has('Escape'));
});

const workspace = new URL('../src/modules/kubernetes/ClusterWorkspace.svelte', import.meta.url);

// Exercise the window listener using the keyboard fields it reads. The component registers it inside an effect.
function dispatchKey(key: string, state: Record<string, unknown>, target: object | null = null) {
  const script = readFileSync(workspace, 'utf8').split('</script>')[0].split('<script lang="ts">')[1];
  const file = ts.createSourceFile('workspace.ts', script, ts.ScriptTarget.Latest, true);
  const effect = file.statements.find((s) => ts.isExpressionStatement(s) && s.getText(file).includes("addEventListener('keydown'"));
  assert.ok(effect);
  const js = ts.transpileModule(effect.getText(file), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
  runInNewContext(js, {
    $effect: (f: () => void) => f(), window: { addEventListener: (_: string, f: (event: object) => void) => f({ key, target, preventDefault() {} }) },
    keyContext: {}, ui: {}, ctxMenu: {}, inWorkspace: () => true, wspEl: {}, singleKeys: true,
    isTyping: () => false, inspecting: false, kind: 'pods', can: () => true, ...state,
  });
}

test('workspace shortcuts navigate in displayed sort order and default to its first row', () => {
  const a = { name: 'app' }, b = { name: 'worker' };
  const table = componentFunctions(new URL('../src/modules/kubernetes/ResourceTable.svelte', import.meta.url), ['orderedRows'], { sortedRows: [b, a] });
  const opened: string[] = [];
  const k8s = { filteredRows: [a, b], selected: null as object | null, selectedRow: null as object | null };
  const state = { resourceTable: table, k8s, openRow: (r: typeof a) => opened.push(r.name) };
  dispatchKey('l', state);
  k8s.selected = k8s.selectedRow = b;
  dispatchKey('j', state);
  assert.deepEqual(opened, ['worker', 'app']);
});

test('Enter on a focused resource row leaves opening to the table handler', () => {
  let opens = 0;
  dispatchKey('Enter', { resourceTable: null, k8s: { filteredRows: [{ name: 'first' }] }, openRow: () => opens++ },
    { closest: (s: string) => s.includes('[role="option"]') });
  assert.equal(opens, 0);
});

test('single-click navigation retires a pending Shell shortcut before lazy terminal mount', () => {
  const c = componentFunctions(workspace, ['selectRow'], { autoExec: true, inspecting: false, inspected: null, k8s: { select() {} } });
  c.selectRow({ namespace: 'app', name: 'other' });
  assert.equal(c.autoExec, false);
});
