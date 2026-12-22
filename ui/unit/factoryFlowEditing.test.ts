// What the Flows page saves: a check still being typed, a shortcut, numbers
// in range. And the New work item draft that survives a reload.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { shortcutProblem, normalizeShortcut, isCombo } from '../src/lib/flowShortcuts.ts';
import { configProblem, fieldProblem, FIELDS, rangeWords, sameValue } from '../src/modules/factory/flowFields.ts';
import { checkFormPending, checkFormProblem, draftOf, withCheck } from '../src/modules/factory/setup/checkDraft.ts';
import { alreadyIn, emptyForm, packForm, unpackForm, wideSearch } from '../src/modules/factory/setup/newItemModel.ts';
import { planFromPreview } from '../src/modules/factory/setup/runPlan.ts';

const field = (k: string) => FIELDS.find((f) => f.key === k)!;
const check = (title: string, command: string | null = 'npm test') => ({ title, detail: '', kind: 'command', priority: 'medium', command, how: '', expect: '', metric: null, requests: [], method: null }) as never;

test('a half-typed check is unsaved, and goes in with the rest once it is whole', () => {
  assert.equal(checkFormPending({ at: null, d: draftOf(null) }, []), false, 'an open form nobody typed in');
  const half = { at: null, d: { ...draftOf(null), command: 'npm test' } };
  assert.equal(checkFormPending(half, []), true);
  assert.ok(checkFormProblem(half), 'without a title it says what is missing');
  const whole = { at: null, d: { ...half.d, title: ' Tests pass ' } };
  assert.equal(checkFormProblem(whole), null);
  const list = withCheck([check('A')], whole);
  assert.deepEqual(list.map((c) => [c.title, c.command]), [['A', 'npm test'], ['Tests pass', 'npm test']]);
  // Editing one: untouched is nothing, changed replaces it where it stands.
  assert.equal(checkFormPending({ at: 0, d: draftOf(list[0]) }, list), false);
  const edited = { at: 0, d: { ...draftOf(list[0]), title: 'B' } };
  assert.equal(checkFormPending(edited, list), true);
  assert.deepEqual(withCheck(list, edited).map((c) => c.title), ['B', 'Tests pass']);
});

test('a shortcut: its form, Otto’s own words, and one flow each', () => {
  const flows = [{ id: 'a', name: 'Bug Hunt', shortcut: '/bugfix' }, { id: 'b', name: 'Mine', shortcut: 'alt+shift+f' }];
  assert.equal(normalizeShortcut(' Feat '), '/feat');
  assert.equal(normalizeShortcut('/'), '');
  assert.equal(isCombo('alt+shift+f'), true);
  assert.equal(shortcutProblem('', flows, null), null);
  assert.equal(shortcutProblem('/mine', flows, null), null);
  assert.match(shortcutProblem('/a b!', flows, null)!, /letters, digits/);
  assert.match(shortcutProblem(`/${'x'.repeat(25)}`, flows, null)!, /24/);
  assert.match(shortcutProblem('/clear', flows, null)!, /Otto’s own/);
  assert.match(shortcutProblem('BugFix', flows, null)!, /“Bug Hunt”/);
  assert.equal(shortcutProblem('/bugfix', flows, flows[0]), null, 'its own');
  assert.equal(shortcutProblem('alt+shift+f', flows, flows[1]), null, 'a combo saved earlier does not block saving');
  assert.ok(shortcutProblem('alt+shift+g', flows, flows[1]));
});

test('a number outside its range is said, never changed', () => {
  const agents = field('max_parallel_agents');
  assert.equal(rangeWords(agents), '1 to 32');
  assert.equal(fieldProblem(agents, 32), null);
  for (const bad of [0, 33, 2.5, NaN, null]) assert.ok(fieldProblem(agents, bad), String(bad));
  assert.match(fieldProblem(agents, 99)!, /1 to 32/);
  assert.equal(fieldProblem(field('run_budget_secs'), null), null, 'empty is a value of its own');
  assert.equal(fieldProblem(field('run_budget_secs'), 100_000 * 60), null, 'the range is in minutes');
  assert.match(fieldProblem(field('max_total_tokens'), 5)!, /at least 1,000 tokens/);
  assert.equal(sameValue(NaN, NaN), true);
  const c = { steps: [{ key: 'plan', title: 'Plan', enabled: true, budget_secs: 0 }], review_lenses: [], max_parallel_agents: 3 };
  assert.equal(configProblem(c as never), null);
  assert.match(configProblem({ ...c, max_parallel_agents: 40 } as never)!, /^Parallel agents: /);
  assert.match(configProblem({ ...c, steps: [{ ...c.steps[0], budget_secs: NaN }] } as never)!, /^Time of “Plan”/);
});

test('the draft survives a reload without its secrets and files, and says so', () => {
  assert.equal(packForm(emptyForm()), null);
  assert.equal(packForm({ ...emptyForm(), repo: { id: 'r', name: 'a', path: '/a', here: true } }), null, 'the repository is remembered on its own');
  const raw = packForm({
    ...emptyForm(), request: 'Fix it', kind: 'bug', depth: 'deep', links: ['https://x.test/1'], repo: { id: null, name: 'a', path: '/a', here: false },
    attachments: [{ mime: 'image/png', data_base64: 'QUJD', name: 'a.png' }] as never,
    config: { max_worktrees: 6, min_gain_pct: NaN, security: { targets: [{ password: 'hunter2' }] }, checks: [{ title: 'API', requests: [{ name: 'x', url: 'u', headers: { Authorization: 'Bearer abc' } }] }] } as never,
  })!;
  for (const secret of ['hunter2', 'Bearer', 'QUJD']) assert.ok(!raw.includes(secret), secret);
  const { form, lost } = unpackForm(raw)!;
  assert.deepEqual([form.request, form.kind, form.depth, form.links, form.repo?.path], ['Fix it', 'bug', 'deep', ['https://x.test/1'], '/a']);
  assert.deepEqual(form.config, { max_worktrees: 6 });
  assert.deepEqual(lost, ['1 file', 'the security set-up', 'the checks you changed']);
  assert.equal(unpackForm('nonsense'), null);
  assert.deepEqual(unpackForm('{"kind":"x","skills":3}')!.form, emptyForm());
});

test('Use example fits the flow, and is known to be applied', () => {
  const full = wideSearch(false, true);
  assert.deepEqual([full.patch.speedup_target, full.patch.max_worktrees], [10, 6]);
  assert.match(full.words, /5 search passes, 100 candidates, 10× speedup/);
  const reads = wideSearch(true, false);
  assert.equal('max_worktrees' in reads.patch || 'speedup_target' in reads.patch, false);
  assert.equal(alreadyIn({ ...reads.patch, max_worktrees: 1 }, reads.patch), true);
  assert.equal(alreadyIn({}, reads.patch), false);
});

test('too few worktrees offer the number that lets every agent build', () => {
  const plan = (limits: object, read_only = false) => planFromPreview({
    config: { depth: 'standard', read_only }, steps: [], team: [], warnings: [],
    limits: { parallel_agents: 6, effective_parallel_agents: 4, worktrees: 3, review_fix_iterations: 0, verify_fix_rounds: 1, run_budget_secs: 0, run_budget_tokens: 0, max_total_tokens: null, reasons: [], ...limits },
  } as never).limits[0].raiseWorktrees;
  assert.equal(plan({}), 4, 'no more than can work at once');
  assert.equal(plan({ worktrees: 4 }), undefined);
  assert.equal(plan({ worktrees: 0 }), undefined, 'outside Git there are none');
  assert.equal(plan({}, true), undefined, 'a flow that only reads needs none');
});
