import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const question = (id: string, status = 'open') => ({ id, text: id, rationale: 'why', status, category: 'data' });
function fixture(api: Record<string, unknown> = {}) {
  const { product } = loadSource(new URL('../src/lib/stores/product.svelte.ts', import.meta.url), {
    '../api/client': { api }, '../loadError': { loadErrorText: String },
    './workspace.svelte': { ws: { currentId: 'ws' } }, '../lazyModule': { announceModule() {} }, '../labels': {},
  });
  product.selectedId = 'A';
  product.questions = [question('a'), question('b'), question('c','answered'), question('d','discarded')];
  const messages: string[] = [], reviews: string[] = [];
  const log = (m: string) => { messages.push(m); };
  const state = componentFunctions(new URL('../src/modules/product/QuestionsTab.svelte', import.meta.url), [
    'load','toggleSelectAll','startEdit','startAnswer','saveEdit','saveAnswer','cancelEdit','cancelAnswer','saveQuestion',
    'postSelected','deleteQ','approveQuestionLeave','questionDirty','fillEdit','openAdd','closeAdd','addQuestion',
  ], {
    product, story: {source_kind: 'jira', title: 'Question', source_key: 'P-1'}, isJira: true, postTarget: 'P-1',
    selectedIds: new Set(), visible: [], postingIds: false, loadError: null, loadErrorText: String,
    editingId: null, answeringId: null, editInitial: '', answerInitial: '', editText: '', answerText: '',
    editCategory: '', editRationale: '', addOwner: null, addOpen: false, addWorking: false,
    newText: '', newRationale: '', newCategory: 'scope', savingId: null, deletingId: null,
    edited: { rebase() {} }, answered: { rebase() {} },
    publishReview: { ask: async (req: { what: string }) => { reviews.push(req.what); return true; } },
    confirmer: {ask: async () => false}, plural: (n:number, noun:string) => n + ' ' + noun + (n === 1 ? '' : 's'),
    toasts: {success: log, warn: log, info: log}, toastError: log,
  });
  return { product, state, messages, reviews };
}

test('select all changes only visible checkboxes, even with an equally sized hidden selection', () => {
  const { state } = fixture();
  state.selectedIds = new Set(['a']); state.filtered = state.visible = [question('b')];
  state.toggleSelectAll();
  assert.deepEqual([...state.selectedIds], ['a','b']);
  state.toggleSelectAll();
  assert.deepEqual([...state.selectedIds], ['a']);
});

test('question posting reviews eligible rows in send order and reports the server count', async () => {
  const sent: string[] = [];
  const { state, reviews, messages } = fixture({
    post: async (_url: string, {ids}: {ids: string[]}) => { sent.push(...ids); return {posted:[{id:'a'}]}; },
    get: async () => [],
  });
  state.selectedIds = new Set(['b','c','d','a']);
  await state.postSelected();
  assert.deepEqual(reviews, ['• a\n• b']);
  assert.deepEqual(sent, ['a','b']);
  assert.match(messages[0], /Posted 1/);
});

test('post success followed by failed refresh does not invite duplicate submission', async () => {
  const { state, messages } = fixture({
    post: async () => ({posted:[{id:'a'}]}), get: async () => { throw new Error('offline'); },
  });
  state.selectedIds = new Set(['a']);
  await state.postSelected();
  assert.equal(state.selectedIds.size, 0);
  assert.match(messages[0], /Posted 1/);
  assert.match(state.loadError, /offline/);
});

test('editing a question can clear the rationale without blanking the question', async () => {
  const calls: any[] = [];
  const { state } = fixture({patch: async (_url:string, req:unknown) => { calls.push(req); return question('a'); }});
  await state.startEdit(question('a'));
  state.editRationale = '';
  await state.saveEdit();
  assert.equal(calls[0].rationale, '');
  await state.startEdit(question('a'));
  state.editText = ' ';
  await state.saveEdit();
  assert.equal(calls.length, 1);
});

test('an empty answer cannot mark a question answered', async () => {
  let calls = 0;
  const { state } = fixture({patch: async () => { ++calls; return question('a'); }});
  await state.startAnswer(question('a'));
  state.answerText = ' ';
  await state.saveAnswer();
  assert.equal(calls, 0);
  assert.equal(state.answeringId, 'a');
});

test('a late question save cannot close another editor or lose a newer edit', async () => {
  const patch = deferred<unknown>();
  const { state } = fixture({patch: () => patch.promise});
  await state.startEdit(question('a'));
  const saving = state.saveEdit();
  state.editText = 'typed later';
  patch.resolve(question('a')); await saving;
  assert.equal(state.editingId, 'a');
  assert.equal(state.editText, 'typed later');
});

test('switching question or story preserves typed answers until discard is confirmed', async () => {
  const { product, state } = fixture();
  await state.startAnswer(question('a'));
  state.answerText = 'new draft';
  await state.startAnswer(question('b'));
  assert.equal(state.answeringId, 'a');
  product.registerDraftLeave(state.approveQuestionLeave);
  assert.equal(await product.mayLeaveDraft(), false);
  state.confirmer.ask = async () => true;
  assert.equal(await product.mayLeaveDraft(), true);
  assert.equal(state.answeringId, null);
});

test('question deletion consent belongs to the original story', async () => {
  const confirm = deferred<boolean>(); let calls = 0;
  const { state, product } = fixture({del: async () => ++calls});
  state.confirmer.ask = () => confirm.promise;
  const deleting = state.deleteQ(question('a'));
  product.selectedId = 'B';
  confirm.resolve(true); await deleting;
  assert.equal(calls, 0);
});

test('failed question loads do not replace the error for another selection', async () => {
  const gate = deferred<unknown>();
  const { state, product } = fixture({get: (url:string) => url.includes('/A/') ? gate.promise : Promise.resolve([])});
  const first = state.load(); product.selectedId = 'B';
  await state.load(); gate.reject(new Error('offline A')); await first;
  assert.equal(state.loadError, null);
});

test('changing the selected question text during review requires fresh consent', async () => {
  const gate = deferred<boolean>();
  let posts = 0;
  const { state, product } = fixture({post: async () => {++posts; return {posted:[]};}});
  state.selectedIds = new Set(['a']);
  state.publishReview.ask = () => gate.promise;
  const posting = state.postSelected();
  product.questions = [{...question('a'),text:'changed'}];
  gate.resolve(true); await posting;
  assert.equal(posts,0);
  assert.deepEqual([...state.selectedIds],['a']);
});

test('local drafts and settled questions have no posting target', async () => {
  const {state,reviews} = fixture();
  state.selectedIds = new Set(['c','d']);
  await state.postSelected();
  state.story = {source_kind:'draft'}; state.isJira = false;
  state.selectedIds = new Set(['a']); await state.postSelected();
  assert.deepEqual(reviews,[]);
});
