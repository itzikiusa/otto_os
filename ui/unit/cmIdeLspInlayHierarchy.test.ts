import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EditorState, Text, type Transaction, type TransactionSpec } from '@codemirror/state';
import type { DecorationSet, EditorView, ViewPlugin, ViewUpdate } from '@codemirror/view';
import { createIdeSemanticExtensions } from '../src/lib/components/cm-ide-semantic.ts';
import { CodeVisionWidget, InlayHintWidget } from '../src/lib/components/cm-ide-semantic-widgets.ts';
import { createLspInlayExtension, lspServerHintsField, usageLenses, type RawCodeLens } from '../src/lib/components/cm-ide-lsp-inlay.ts';
import { expandEntries, type RawHierarchyItem } from '../src/lib/components/cm-ide-lsp-hierarchy.ts';
import { cloneIdePreferences, DEFAULT_IDE_PREFERENCES } from '../src/lib/components/cm-ide-prefs.ts';

type Inst = { decorations?: DecorationSet; update(u: ViewUpdate): void; destroy(): void; refresh?: () => Promise<void> };
type Plugin = ViewPlugin<Inst> & { create(v: EditorView): Inst };

const DOC = 'fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() { let total = add(1, 2); }\n';
const range = (l: number, c: number, l2 = l, c2 = c) => ({ start: { line: l, character: c }, end: { line: l2, character: c2 } });

function widgets(set: DecorationSet, len: number): unknown[] {
  const out: unknown[] = [];
  set.between(0, len, (_f, _t, d) => { if (d.spec.widget) out.push(d.spec.widget); });
  return out;
}

// Must #2: the server's hints and usage lenses replace the same-file guesses once it answers.
test('server inlay hints and usage lenses replace the heuristic hints and in-file counts', async () => {
  const g = globalThis as Record<string, unknown>;
  g.window = { addEventListener() {}, removeEventListener() {} };
  try {
    const prefs = cloneIdePreferences(DEFAULT_IDE_PREFERENCES);
    const sem = createIdeSemanticExtensions({ filePath: '/p/main.rs', getPreferences: () => prefs }) as unknown[];
    const semPlugin = sem[sem.length - 1] as Plugin;
    const calls: string[] = [];
    const inlay = createLspInlayExtension({
      documentUri: 'file:///p/main.rs',
      serverLang: 'rust',
      client: { ready: true, capabilities: { inlayHintProvider: true, codeLensProvider: { resolveProvider: true } } },
      isLive: () => true,
      notify: () => {},
      request: async (method, params) => {
        calls.push(method);
        if (method === 'textDocument/inlayHint') return [{ position: { line: 1, character: 28 }, label: 'a:', kind: 2 }, { position: { line: 1, character: 21 }, label: [{ value: ': ' }, { value: 'i32' }], kind: 1 }];
        if (method === 'textDocument/codeLens') return [{ range: range(0, 3, 0, 6), data: 1 }, { range: range(1, 3, 1, 7), command: { title: '▶ Run', command: 'rust-analyzer.runSingle' } }];
        if (method === 'codeLens/resolve') return { ...(params as RawCodeLens), command: { title: '1 reference', command: 'rust-analyzer.showReferences', arguments: ['file:///p/main.rs', { line: 0, character: 3 }, [{ uri: 'file:///p/main.rs', range: range(1, 24, 1, 27) }]] } };
        return null;
      },
    }) as unknown[];
    const inlayPlugin = inlay[1] as Plugin;
    let state = EditorState.create({ doc: DOC, extensions: [...sem, inlay] as never });
    const dispatched: TransactionSpec[] = [];
    const view = {
      get state() { return state; },
      get visibleRanges() { return [{ from: 0, to: state.doc.length }]; },
      dom: { isConnected: true },
      dispatch: (spec: TransactionSpec) => { dispatched.push(spec); },
    } as unknown as EditorView;
    const semInst = semPlugin.create(view);
    const before = widgets(semInst.decorations!, state.doc.length);
    assert.ok(before.some((w) => w instanceof InlayHintWidget), 'the heuristic guesses `a:` before the server answers');
    assert.ok(before.some((w) => w instanceof CodeVisionWidget), 'and counts uses in the file');

    const inlayInst = inlayPlugin.create(view);
    await inlayInst.refresh!();
    inlayInst.destroy();
    assert.deepEqual(calls, ['textDocument/inlayHint', 'textDocument/codeLens', 'codeLens/resolve']);
    assert.equal(dispatched.length, 2, 'inlay hints and code lenses dispatch independently');
    const startState = state;
    const trs: Transaction[] = [];
    for (const spec of dispatched) {
      const next = state.update(spec);
      trs.push(next);
      state = next.state;
    }
    const tr = trs[trs.length - 1];
    assert.deepEqual(state.field(lspServerHintsField).owned, { hints: true, lenses: true });
    const field = state.field(lspServerHintsField);
    const server = [...widgets(field.hints, state.doc.length), ...widgets(field.lenses, state.doc.length)] as Array<{ label?: string; lens?: { title: string; locations: unknown[] } }>;
    assert.deepEqual(server.filter((w) => w.label).map((w) => w.label).sort(), [': i32', 'a:']);
    assert.deepEqual(server.filter((w) => w.lens).map((w) => [w.lens!.title, w.lens!.locations.length]), [['1 reference', 1]], 'the run lens is left out');

    semInst.update({ view, state, startState, changes: tr.changes, transactions: trs, docChanged: false, selectionSet: false, viewportChanged: false } as unknown as ViewUpdate);
    const after = widgets(semInst.decorations!, state.doc.length);
    assert.ok(!after.some((w) => w instanceof InlayHintWidget), 'no heuristic hint once the server answers');
    assert.ok(!after.some((w) => w instanceof CodeVisionWidget), 'no in-file count once the server has usage lenses');
    semInst.destroy();
  } finally {
    delete g.window;
  }
});

// rust-analyzer answers no hints while it loads the workspace, then sends workspace/inlayHint/refresh.
test('a server refresh request asks for the hints again', async () => {
  const g = globalThis as Record<string, unknown>;
  g.window = { addEventListener() {}, removeEventListener() {} };
  try {
    const handlers = new Map<string, () => unknown>();
    let asked = 0;
    const inlay = createLspInlayExtension({
      documentUri: 'file:///p/main.rs',
      serverLang: 'rust',
      client: { ready: true, capabilities: { inlayHintProvider: true }, onRequest: (m, h) => handlers.set(m, h) },
      isLive: () => true,
      notify: () => {},
      request: async () => { asked++; return []; },
    }) as unknown[];
    const state = EditorState.create({ doc: DOC, extensions: inlay as never });
    const view = { state, visibleRanges: [{ from: 0, to: state.doc.length }], dom: { isConnected: true }, dispatch() {} } as unknown as EditorView;
    const inst = (inlay[1] as Plugin).create(view);
    await new Promise((r) => setTimeout(r, 220));
    assert.equal(asked, 1);
    assert.equal(handlers.get('workspace/inlayHint/refresh')?.(), null, 'the request is answered');
    await new Promise((r) => setTimeout(r, 120));
    assert.equal(asked, 2, 'asked again after the refresh request');
    inst.destroy();
  } finally {
    delete g.window;
  }
});

test('usage lenses keep references and implementations, with their locations', () => {
  const doc = Text.of(['class Foo {}', 'run()']);
  const got = usageLenses(doc, [
    { range: range(0, 6, 0, 9), command: { title: '2 implementations', command: 'java.show.implementations', arguments: ['u', {}, [{ uri: 'file:///a/B.java', range: range(3, 1) }, { uri: 'file:///a/C.java', range: range(4, 2) }]] } },
    { range: range(0, 6, 0, 9), command: { title: '0 references', command: '' } },
    { range: range(1, 0, 1, 3), command: { title: 'Run', command: 'gopls.run_tests' } },
    { range: range(1, 0, 1, 3) },
  ]);
  assert.deepEqual(got, [
    { line: 1, title: '2 implementations', symbol: 'Foo', locations: [{ path: '/a/B.java', line: 4, column: 2 }, { path: '/a/C.java', line: 5, column: 3 }] },
    { line: 1, title: '0 references', symbol: 'Foo', locations: [] },
  ]);
});

// Should #1: a caller opens at its call site; a callee and a type at their names.
test('hierarchy expand answers become entries', () => {
  const item = (name: string, line: number): RawHierarchyItem => ({ name, kind: 12, uri: `file:///p/${name}.go`, range: range(line, 0, line + 3, 1), selectionRange: range(line, 5, line, 5 + name.length) });
  assert.deepEqual(expandEntries('incoming', [{ from: item('caller', 9), fromRanges: [range(11, 4), range(12, 4)] }]).map((e) => [e.name, e.path, e.line, e.column, e.sites]), [['caller', '/p/caller.go', 12, 5, 2]]);
  assert.deepEqual(expandEntries('outgoing', [{ to: item('callee', 2), fromRanges: [range(7, 1)] }]).map((e) => [e.name, e.line, e.column, e.sites]), [['callee', 3, 6, 1]]);
  assert.deepEqual(expandEntries('subtypes', [item('Impl', 0)]).map((e) => [e.name, e.line]), [['Impl', 1]]);
  assert.deepEqual(expandEntries('supertypes', null), []);
});
