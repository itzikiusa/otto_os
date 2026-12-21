import assert from 'node:assert/strict';
import { mock, test } from 'node:test';
import { answerLspApplyEdit, lspActionGroup, lspActionsFrom, refactorChordMatches, runRefactorChord, setLspApplyEditSink, type RawAction } from '../src/lib/components/cm-ide-lsp-actions.ts';
import { applyTextEditsToString, changedLines, diskWriteNote } from '../src/modules/ide/shell/ideTextEdits.ts';
import type { IdeCodeAction } from '../src/modules/ide/store/ideTypes.ts';
import { loadSource } from './sourceHarness.ts';

const URI = 'file:///p/main.go';
const at = (line: number, character: number) => ({ start: { line, character }, end: { line, character } });

// Must #1: every code-action kind, not only quickfix (answers as gopls, rust-analyzer, jdtls and tsserver send them).
test('server refactors and source actions become actions: resolved edits, client-side jdtls edits, root-only commands', async () => {
  const calls: Array<[string, unknown]> = [];
  const rpc = {
    request: async (method: string, params: unknown) => {
      calls.push([method, params]);
      if (method === 'codeAction/resolve') return { ...(params as object), edit: { documentChanges: [{ textDocument: { uri: URI, version: 1 }, edits: [{ range: at(10, 0), newText: 'func newFunction() {}\n' }] }] } };
      return null;
    },
  };
  const raw: RawAction[] = [
    { title: 'Extract function', kind: 'refactor.extract.function', data: { uri: URI } },
    { title: 'Add test for main', kind: 'source.addTest', command: { title: 'Add test', command: 'gopls.add_test', arguments: [{ uri: URI }] } },
    { title: 'Browse documentation for package main', kind: 'source.doc', command: { title: 'doc', command: 'gopls.doc' } },
    { title: 'Extract to type alias', kind: 'refactor.extract.type', disabled: { reason: 'Selection is not a valid type node' } },
    { title: 'Add import', kind: 'quickfix', edit: { changes: { [URI]: [{ range: at(1, 0), newText: 'import "fmt"\n' }] } } },
    { title: 'Generate `new`', kind: '', data: 7 },
    { title: 'Organize imports', kind: 'source.organizeImports', edit: { changes: { [URI]: [{ range: at(2, 0), newText: '' }] } } },
    { title: 'Extract method', command: 'java.apply.workspaceEdit', arguments: [{ changes: { [URI]: [{ range: at(3, 0), newText: 'x' }] } }] } as unknown as RawAction,
  ];

  const user = lspActionsFrom(raw, rpc, { canResolve: true, commands: false });
  assert.deepEqual(user.map((a) => [a.title, a.group]), [
    ['Extract function', 'refactor'], ['Generate `new`', 'refactor'], ['Organize imports', 'source'], ['Extract method', 'refactor'],
  ], 'no quick fix (asked apart), no disabled or browse-only action, and no command for a non-root caller');

  const extract = user[0];
  assert.equal(calls.length, 0, 'nothing is resolved before it is wanted');
  const [e1, e2] = await Promise.all([extract.edits!(), extract.edits!()]);
  assert.equal(calls.filter(([m]) => m === 'codeAction/resolve').length, 1, 'resolved once, however often the preview asks');
  assert.deepEqual(e1, [{ path: '/p/main.go', start_line: 11, start_col: 1, end_line: 11, end_col: 1, new_text: 'func newFunction() {}\n' }]);
  assert.equal(e2, e1);
  assert.equal((await user[3].edits!())[0].new_text, 'x', 'jdtls\'s client-side java.apply.workspaceEdit carries the edit');

  const root = lspActionsFrom(raw, rpc, { canResolve: true, commands: true });
  const addTest = root.find((a) => a.title === 'Add test for main');
  assert.ok(addTest?.execute && !addTest.edits, 'a command-only action runs on the server, for root');
  assert.equal(addTest.group, 'source');
  await addTest.execute();
  assert.deepEqual(calls.at(-1), ['workspace/executeCommand', { command: 'gopls.add_test', arguments: [{ uri: URI }] }]);

  assert.equal(lspActionsFrom(raw, rpc, { canResolve: false, commands: false }).some((a) => a.title === 'Extract function'), false, 'a server without codeAction/resolve gets no edit-less action');
  assert.equal(lspActionGroup('quickfix.import'), 'fix');
  assert.equal(lspActionGroup('refactor.rewrite.fillStruct'), 'refactor');
  assert.equal(lspActionGroup('quickassist'), 'refactor');
});

test('a server-sent workspace/applyEdit goes to the IDE sink under the running command\'s title', async () => {
  const seen: Array<[string, number]> = [];
  let decision = true;
  setLspApplyEditSink(async (title, edits) => { seen.push([title, edits.length]); return decision; });
  const edit = { changes: { [URI]: [{ range: at(0, 0), newText: 'a' }], 'file:///p/Helper.ts': [{ range: at(0, 0), newText: 'export class Helper {}\n' }] } };
  let answer: unknown = null;
  // tsserver's "Move to a new file": executeCommand, and the edit arrives while it runs.
  const rpc = { request: async (method: string) => { if (method === 'workspace/executeCommand') answer = await answerLspApplyEdit({ edit }); return null; } };
  const [move] = lspActionsFrom([{ title: 'Move to a new file', kind: 'refactor.move.newFile', command: { title: 'Move', command: '_typescript.applyRefactoring' } }], rpc, { canResolve: true, commands: true });
  await move.execute!();
  assert.deepEqual(seen, [['Move to a new file', 2]]);
  assert.deepEqual(answer, { applied: true });
  decision = false;
  assert.deepEqual(await answerLspApplyEdit({ edit, label: 'Cancelled' }), { applied: false, failureReason: 'Not applied' }, 'a cancelled preview is reported as not applied');
  setLspApplyEditSink(null);
  assert.equal((await answerLspApplyEdit({ edit })).applied, false, 'no IDE mounted: nothing applies');
});

test('edits at one position apply in their given order, and the preview shows the changed block', () => {
  // gopls "Add test" fills a new file with three inserts at 0:0.
  const ins = (t: string) => ({ path: '/p/main_test.go', start_line: 1, start_col: 1, end_line: 1, end_col: 1, new_text: t });
  const out = applyTextEditsToString('', [ins('package main\n'), ins('\nimport "testing"\n'), ins('\nfunc Test_main(t *testing.T) {}\n')]);
  assert.equal(out, 'package main\n\nimport "testing"\n\nfunc Test_main(t *testing.T) {}\n');

  const before = 'func main() {\n\ta := 1\n\tfmt.Println(a)\n}\n';
  const after = 'func main() {\n\ta := newFunction()\n\tfmt.Println(a)\n}\n\nfunc newFunction() int {\n\treturn 1\n}\n';
  assert.deepEqual(changedLines(before, after).slice(0, 3), [
    { line: 2, before: '\ta := 1', after: '\ta := newFunction()' },
    { line: 5, before: '', after: '' },
    { line: 6, before: '', after: 'func newFunction() int {' },
  ]);
  assert.equal(changedLines(before, after).some((l) => l.before === '\tfmt.Println(a)' || l.after === '\tfmt.Println(a)'), false, 'unchanged context lines are not emitted as removals/insertions');
  assert.deepEqual(changedLines('', 'package main\n'), [{ line: 1, before: '', after: 'package main' }]);
});

test('a command whose preview stays open past the client\'s 10 s default still finishes', async () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    // The JSON-RPC client rejects at its timeout (10 s unless the call names one); the server
    // answers executeCommand only once the person closes its applyEdit preview, 30 s later.
    const rpc = {
      request: (_method: string, _params: unknown, timeout = 10_000) => new Promise((resolve, reject) => {
        setTimeout(() => reject(new Error('Request timed out')), timeout);
        setTimeout(() => resolve(null), 30_000);
      }),
    };
    const [move] = lspActionsFrom([{ title: 'Move to a new file', kind: 'refactor.move.newFile', command: { title: 'Move', command: '_typescript.applyRefactoring' } }], rpc, { canResolve: true, commands: true });
    const done = move.execute!();
    mock.timers.tick(30_000);
    await done;
  } finally {
    mock.timers.reset();
  }
});

test('a Problems row\'s Quick fixes menu lists the fixes, not the refactors ⌥⏎ adds', () => {
  const [extract] = lspActionsFrom([{ title: 'Extract function', kind: 'refactor.extract.function', edit: { changes: {} } }], { request: async () => null }, { canResolve: true, commands: false });
  const fetched: IdeCodeAction[] = [
    { id: 'lsp-3-0', title: 'Add import "fmt"', kind: 'quickfix', edits: [] },
    { id: 'lsp-r-3-0', title: 'Extract function', kind: extract.kind, lsp: extract },
    { id: 'qf-0', title: 'Prefix with _', edits: [] },
  ];
  const { quickFixActionsOnly } = loadSource(new URL('../src/modules/ide/store/ideTypes.ts', import.meta.url), {
    '../../../lib/api/client': { getToken: () => '', laneFetch: async () => new Response('{}') },
    '../../../lib/components/langForPath': { LANG_KEYS: [], langKeyFor: () => null, sniffLangKey: () => null },
  });
  assert.deepEqual(quickFixActionsOnly(fetched).map((a: IdeCodeAction) => a.title), ['Add import "fmt"', 'Prefix with _']);
});

test('⌥⌘V / ⌥⌘C / ⌥⌘M / ⌥⌘N stand for the server action of that kind', () => {
  const edit = { changes: {} };
  const acts = lspActionsFrom([
    // gopls / jdtls / tsserver name the kind; rust-analyzer files every extraction under refactor.extract.
    { title: 'Extract variable', kind: 'refactor.extract.variable', edit },
    { title: 'Extract to constant in enclosing scope', kind: 'refactor.extract.constant', edit },
    { title: 'Extract method', kind: 'refactor.extract.method', edit },
    { title: 'Extract into function', kind: 'refactor.extract', edit },
    { title: 'Extract into variable', kind: 'refactor.extract', edit },
    { title: 'Inline call to f', kind: 'refactor.inline.call', edit },
    { title: 'Organize imports', kind: 'source.organizeImports', edit },
  ], { request: async () => null }, { canResolve: true, commands: false });
  const titles = (c: Parameters<typeof refactorChordMatches>[0]) => refactorChordMatches(c, acts).map((a) => a.title);
  assert.deepEqual(titles('variable'), ['Extract variable', 'Extract into variable']);
  assert.deepEqual(titles('constant'), ['Extract to constant in enclosing scope']);
  assert.deepEqual(titles('function'), ['Extract method', 'Extract into function']);
  assert.deepEqual(titles('inline'), ['Inline call to f']);
  assert.deepEqual(refactorChordMatches('variable', acts.filter((a) => a.group === 'source')), [], 'nothing of that kind');

  // On the fetched rows: one match runs; several, or none of that kind, list ⌥⏎'s Refactor rows; no server, nothing.
  const rows = acts.map((lsp, i) => ({ id: `lsp-r-1-${i}`, lsp })) as Array<{ id: string; lsp?: (typeof acts)[number] }>;
  const seen: string[] = [];
  const chord = (c: Parameters<typeof refactorChordMatches>[0], fetched: typeof rows) => runRefactorChord(c, fetched, (a) => seen.push(`run ${a.lsp?.title}`), () => seen.push('list'));
  chord('constant', rows);
  chord('variable', rows);
  chord('variable', rows.filter((r) => r.lsp?.group === 'source'));
  chord('inline', [{ id: 'qf-0' }]);
  assert.deepEqual(seen, ['run Extract to constant in enclosing scope', 'list', 'list']);
});

test('the preview says which files go straight to disk, which are new, and that ⌘Z leaves them', () => {
  assert.equal(diskWriteNote(['/p/src/Other.java'], ['/p/src/Helper.ts'], true), 'Written to disk: Other.java (Local History keeps the previous version). Created: Helper.ts. ⌘Z undoes only the open tabs.');
  assert.equal(diskWriteNote(['/p/a.go', '/p/b.go'], [], false), 'Written to disk: a.go, b.go. ⌘Z undoes only the open tabs.', 'no Local History (off, or SSH): it claims none');
  assert.equal(diskWriteNote([], [], true), undefined, 'only open tabs: nothing to say');
});

test('a language-server end column past line end clamps before the newline', () => {
  const edit = { path: 'a', start_line: 1, end_line: 1, start_col: 2, end_col: 999, new_text: '' };
  assert.equal(applyTextEditsToString('abc\ndef', [edit]), 'a\ndef');
  assert.equal(applyTextEditsToString('abc\ndef', [{ ...edit, end_line: 2, end_col: 1 }]), 'adef');
});
