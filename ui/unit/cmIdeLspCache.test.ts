import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EditorState, type TransactionSpec } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import {
  createLspInlayExtension,
  lspServerHintsField,
  type RawInlayHint,
} from '../src/lib/components/cm-ide-lsp-inlay.ts';

type PluginLike = { create: (v: EditorView) => { refresh: () => Promise<void>; destroy: () => void } };

test('inlay hints hydrate synchronously on Frame 0 when reopening an unchanged tab on the same LSP client', async () => {
  const g = globalThis as Record<string, unknown>;
  g.window = { addEventListener() {}, removeEventListener() {} };
  try {
    const doc = 'package main\nfunc main() {\n\tresponse, err := call()\n\t_ = response\n\t_ = err\n}\n';
    const client = { ready: true, capabilities: { inlayHintProvider: true } };
    let rpcCount = 0;

    // First open: cache miss, fetches hints from gopls once.
    const ext1 = createLspInlayExtension({
      documentUri: 'file:///tmp/tab-switch-test.go',
      serverLang: 'go',
      client,
      isLive: () => true,
      request: async () => {
        rpcCount += 1;
        return [
          { position: { line: 2, character: 9 }, label: 'interface{}', kind: 1 },
          { position: { line: 2, character: 14 }, label: 'error', kind: 1 },
        ] satisfies RawInlayHint[];
      },
      notify: () => {},
    }) as unknown[];

    let state1 = EditorState.create({ doc, extensions: ext1 as never });
    assert.equal(state1.field(lspServerHintsField).owned.hints, false);
    const view1 = {
      get state() { return state1; },
      get visibleRanges() { return [{ from: 0, to: state1.doc.length }]; },
      dom: { isConnected: true },
      dispatch: (spec: TransactionSpec) => { state1 = state1.update(spec).state; },
    } as unknown as EditorView;
    const inst1 = (ext1[1] as PluginLike).create(view1);
    await inst1.refresh();
    inst1.destroy();
    assert.equal(rpcCount, 1);

    // Second open (tab switch back to same file on same pooled client):
    // Frame 0 EditorState ALREADY has inlay hints hydrated synchronously, with 0 extra RPCs!
    const ext2 = createLspInlayExtension({
      documentUri: 'file:///tmp/tab-switch-test.go',
      serverLang: 'go',
      client,
      isLive: () => true,
      request: async () => { rpcCount += 1; return []; },
      notify: () => {},
    }) as unknown[];
    const state2 = EditorState.create({ doc, extensions: ext2 as never });
    const field2 = state2.field(lspServerHintsField);
    assert.equal(field2.owned.hints, true, 'hints must be hydrated synchronously on Frame 0');
    const labels: string[] = [];
    field2.hints.between(0, doc.length, (_f, _t, v) => {
      const w = v.spec.widget as { label?: string } | undefined;
      if (w?.label) labels.push(w.label);
    });
    assert.deepEqual(labels, ['interface{}', 'error']);
    assert.equal(rpcCount, 1, 'no extra RPC needed on unchanged tab switch');
  } finally {
    delete g.window;
  }
});
