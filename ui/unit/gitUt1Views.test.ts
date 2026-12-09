import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import { deferred } from './sourceHarness.ts';
import { latestOnly } from '../src/lib/latest.ts';

// Batch UT1 — logic inside Git components, run from their own source.

function methods(file: string, names: string[]) {
  const script = readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8').split('<script lang="ts">')[1].split('</script>')[0];
  const ast = ts.createSourceFile('component.ts', script, ts.ScriptTarget.Latest, true);
  return ast.statements.filter((n) => ts.isFunctionDeclaration(n) && names.includes(n.name?.text ?? ''))
    .map((n) => script.slice(n.getStart(ast), n.end).replace(/^export /, '')).join('\n');
}
function compile(body: string, bindings: Record<string, unknown>) {
  const js = ts.transpileModule(body, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None } }).outputText;
  return new Function(...Object.keys(bindings), js)(...Object.values(bindings));
}
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };

test('G-070: a late merge-status reply does not raise the banner after the merge ended', async () => {
  const replies: ReturnType<typeof deferred<any>>[] = [];
  const view = compile(`let merging = false, mergeOp = null, opKey = '', conflictSeed = { files: [], source: null };
    const conflictedPaths = ['a.txt'], status = null, repo = { id: 'R' };
    const mergeGen = latestOnly();
    ${methods('modules/git/RepoView.svelte', ['readMergeState'])}
    return { readMergeState, get merging() { return merging; }, setOp(v) { opKey = v; } };`, {
    latestOnly,
    git: { getMergeStatus: () => { const d = deferred<any>(); replies.push(d); return d.promise; } },
  });
  view.setOp('merge');
  view.readMergeState('R', 'a.txt'); // conflicted
  view.setOp('');
  view.readMergeState('R', ''); // clean: the merge ended
  assert.equal(view.merging, false);
  replies[0].resolve({ merging: true, op: 'merge', conflicted_files: ['a.txt'], source: 'feature' });
  await flush();
  assert.equal(view.merging, false, 'the reply from before the merge ended is dropped');
});
