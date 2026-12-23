// The Questions tab as it really starts: its whole script, with the real
// `editedRow`. Extracted functions can't show an init that throws.
import assert from 'node:assert/strict';
import test from 'node:test';
import { flush, initComponent, reactive, settle } from './componentInit.ts';

const row = (id: string, text: string, answer: string | null = null) =>
  ({ id, text, rationale: null, category: 'scope', answer, status: 'open' });

function open(rows = [row('q1', 'Weekly?'), row('q2', 'Per brand?')]) {
  const syncers = new Set<() => unknown>();
  let dirty: () => boolean = () => false;
  const product = Object.assign(reactive({ selectedId: 's1' as string | null, questions: rows, loadingQuestions: false, detail: null }), {
    captureSelection: () => () => true,
    loadQuestions: async () => {},
    onSync: (fn: () => unknown) => { syncers.add(fn); return () => { syncers.delete(fn); }; },
    registerDraftLeave: (_leave: unknown, d: () => boolean) => { dirty = d; return () => {}; },
  });
  const tab = initComponent('modules/product/QuestionsTab.svelte', {
    imports: { 'lib/stores/product.svelte': { product }, 'lib/router.svelte': { router: { guard: () => () => {} } } },
    real: ['lib/heldRow', 'lib/quietRead', 'lib/heldRow.svelte', 'modules/product/questionsHelpers'],
    expose: ['edited', 'answered', 'filtered', 'editingId', 'editText', 'answeringId', 'answerText', 'startEdit', 'startAnswer'],
  });
  return { ...tab, product, syncers, dirty: () => dirty() };
}

test('the Questions tab starts and lists the questions', () => {
  const { c, syncers, destroy } = open();
  assert.deepEqual(c.filtered.map((q: { id: string }) => q.id), ['q1', 'q2']);
  assert.equal(syncers.size, 1, 'follows changes made elsewhere');
  destroy();
  assert.equal(syncers.size, 0);
});

test('a question added elsewhere joins the list', () => {
  const { c, product, destroy } = open();
  product.questions = [...product.questions, row('q3', 'New?')];
  flush();
  assert.deepEqual(c.filtered.map((q: { id: string }) => q.id), ['q1', 'q2', 'q3']);
  destroy();
});

test('an open edit keeps its typed text when its question changes or goes elsewhere', async () => {
  const { c, product, dirty, destroy } = open();
  await c.startEdit(product.questions[0]);
  await settle();
  c.editText = 'Mine';
  flush();
  assert.equal(dirty(), true);
  product.questions = [row('q1', 'Theirs'), row('q2', 'Per brand?')];
  flush();
  assert.equal(c.edited.change, 'changed');
  assert.equal(c.editText, 'Mine');
  product.questions = [row('q2', 'Per brand?')];
  flush();
  assert.equal(c.edited.change, 'deleted');
  assert.deepEqual(c.filtered.map((q: { id: string }) => q.id), ['q1', 'q2'], 'the row under the form stays');
  assert.equal(c.editingId, 'q1');
  destroy();
});

test('an open answer with nothing typed follows the newer answer', async () => {
  const { c, product, destroy } = open();
  await c.startAnswer(product.questions[0]);
  await settle();
  product.questions = [row('q1', 'Weekly?', 'Yes'), row('q2', 'Per brand?')];
  flush();
  assert.equal(c.answerText, 'Yes');
  assert.equal(c.answered.change, null);
  destroy();
});
