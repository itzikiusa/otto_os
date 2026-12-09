import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';

// G-194: Push's tooltip lists what it sends. G-195: a rejected push names the
// commits a force push drops, and after Otto's own amend leads with force.

function flow(choose: (msg: string, o: { options: { label: string; kind: string }[] }) => void) {
  const ctx: Record<string, any> = { Error, plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`, confirmer: { choose: async (m: string, o: never) => (choose(m, o), { value: null }) } };
  const fns = ['pushFlow.ts', 'pullFlow.ts'].map((f) => {
    const ast = ts.createSourceFile(f, readFileSync(new URL(`../src/modules/git/${f}`, import.meta.url), 'utf8'), ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
    return ast.statements.filter(ts.isFunctionDeclaration).filter((n) => f === 'pushFlow.ts' || n.name?.text === 'commitLines').map((n) => n.getText(ast).replace(/^export\s+/, '')).join('\n');
  }).join('\n');
  runInNewContext(ts.transpileModule(fns, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx;
}
const c = (subject: string, author = 'Dana') => ({ sha: subject, author, subject });

test('the Push tooltip lists the commits it sends', () => {
  const o = { outgoing: [c('three'), c('two'), c('one')], outgoing_total: 3, removed: [], removed_total: 0 };
  assert.equal(flow(() => {}).outlookTitle('Push 3 commits to origin/x', o), 'Push 3 commits to origin/x\n• three\n• two\n• one');
  assert.match(flow(() => {}).outlookTitle('Push', { ...o, outgoing_total: 25 }), /…and 22 more$/);
});

test('a rejected push names what a force push removes', async () => {
  let msg = '';
  await flow((m) => (msg = m)).askRejectedPush('main', 'origin/main', true, 'a'.repeat(40), { removed: [c('theirs')], removedTotal: 1 });
  assert.match(msg, /Force push removes 1 commit from origin\/main:\n• theirs \(Dana\)/);
});

test('after an amend of a published commit, force with lease leads and Pull is secondary', async () => {
  const seen: { label: string; kind: string }[][] = [];
  const f = flow((_m, o) => seen.push(JSON.parse(JSON.stringify(o.options))));
  await f.askRejectedPush('main', 'origin/main', true, undefined, { rewrote: true });
  await f.askRejectedPush('main', 'origin/main', true);
  assert.deepEqual(seen[0].map((o) => [o.label, o.kind]), [['Force push with lease', 'danger'], ['Pull', 'normal']]);
  assert.deepEqual(seen[1].map((o) => [o.label, o.kind]), [['Pull', 'primary'], ['Force push with lease', 'danger']]);
});
