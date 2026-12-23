// Skills Evaluator and Skills Lab follow changes made in another window, by an
// agent or on disk (audit C 79, 80, 83, 84, 85) without a loading state, and
// never drop a draft.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { mergeNewestRuns } from '../src/modules/skills-eval/runsMerge.ts';
import { firstDuplicate } from '../src/modules/skills-eval/matrixForm.ts';
import { changedBodies, bodyKey } from '../src/modules/skills-lab/skillGroups.ts';
import { changedSpan } from '../src/modules/skills-lab/replaceDoc.ts';

const ev = (f: string) => new URL(`../src/modules/skills-eval/${f}.svelte`, import.meta.url);
const lab = (f: string) => new URL(`../src/modules/skills-lab/${f}.svelte`, import.meta.url);
const run = (id: string, day: number, extra = {}) => ({ id, created_at: `2026-12-${String(day).padStart(2, '0')}T00:00:00Z`, status: 'done', ...extra });
const ids = (rows: { id: string }[]) => rows.map((r) => r.id).join(' ');

test('merging the newest page keeps older pages and drops what is gone', () => {
  const before = [run('d', 9), run('c', 8), run('b', 3), run('a', 2)];
  const m = mergeNewestRuns(before, { items: [run('e', 10), run('d', 9), run('x', 5)], next_cursor: 'more' });
  assert.equal(ids(m.runs), 'e d x b a');
  assert.deepEqual(m.gone, ['c']);
  assert.equal(m.keptOlder, true);
  const named = mergeNewestRuns(before, { items: [run('d', 9), run('c', 8)], next_cursor: 'more' }, new Set(['a']));
  assert.equal(ids(named.runs), 'd c b');
  const all = mergeNewestRuns(before, { items: [run('d', 9)], next_cursor: null });
  assert.deepEqual(all.gone, ['c', 'b', 'a']);
});

function evaluator(list: () => unknown) {
  const told: string[] = [];
  const s = componentFunctions(ev('SkillsEvalPage'), ['loadList', 'onRunDeleted', 'onRunGone'], {
    ws: { currentId: 'A' }, runs: [run('b', 2), run('a', 1)], nextCursor: null, PAGE: 200, listGeneration: 0,
    loading: false, loadingMore: false, loadError: null, selectedId: 'b', mode: 'detail', formSkill: null, formDirty: false,
    formRequested: false, compareSel: new Set(), compareFull: {}, compareErrors: {}, deletedRuns: new Set(), mergeNewestRuns,
    skillsEvalApi: { listSummaries: async () => list() }, loadErrorText: String, toasts: { info: (t: string) => told.push(t) },
  });
  return { s, told };
}

test('a run started elsewhere joins the list and the open run stays open', async () => {
  const { s } = evaluator(() => {
    assert.equal(s.loading, false);
    return { items: [run('c', 3), run('b', 2), run('a', 1, { status: 'error' })], next_cursor: null };
  });
  await s.loadList('A', true);
  assert.equal(ids(s.runs), 'c b a');
  assert.equal(s.runs[2].status, 'error');
  assert.equal(s.selectedId, 'b');
});

test('the open run deleted elsewhere opens the next one and says so', async () => {
  const { s, told } = evaluator(() => ({ items: [run('a', 1)], next_cursor: null }));
  await s.loadList('A', true);
  assert.equal(s.selectedId, 'a');
  assert.equal(told.length, 1);
});

test('a failed background read keeps the runs and shows no error', async () => {
  const { s } = evaluator(() => { throw new Error('offline'); });
  await s.loadList('A', true);
  assert.equal(ids(s.runs), 'b a');
  assert.equal(s.loadError, null);
});

for (const [view, load, method, field] of [['GoldenTasksView', 'load', 'listGolden', 'tasks'], ['MatrixView', 'loadList', 'listMatrices', 'matrices']]) {
  test(`${view}: a quiet read shows no loading state and survives a failure`, async () => {
    let fail = false;
    const s = componentFunctions(ev(view), [load], {
      ws: { currentId: 'A' }, listGeneration: 0, loading: false, loadError: null, [field]: [{ id: 'old' }], showForm: false, selectedId: 'old',
      skillsEvalApi: { [method]: async () => { assert.equal(s.loading, false); if (fail) throw new Error('offline'); return [{ id: 'new' }, { id: 'old' }]; } },
      loadErrorText: String, selectMatrix() { assert.fail('the open matrix stays open'); },
    });
    await s[load]('A', true);
    assert.equal(ids(s[field]), 'new old');
    fail = true;
    await s[load]('A', true);
    assert.equal(ids(s[field]), 'new old');
    assert.equal(s.loadError, null);
  });
}

test('firstDuplicate names the first repeated value', () => {
  assert.equal(firstDuplicate(['a', 'b', 'a', 'b']), 'a');
  assert.equal(firstDuplicate(['a', 'b']), '');
});

const copy = (name: string, body_hash: string) => ({ provider: 'claude', name, category: '', description: '', body_hash });

test('only bodies whose file changed or left the disk are dropped', () => {
  assert.deepEqual(changedBodies([copy('a', '1'), copy('b', '1'), copy('c', '1')], [copy('a', '1'), copy('b', '2'), copy('d', '1')]),
    [bodyKey('claude', 'b'), bodyKey('claude', 'c')]);
});

function browser(listProvider: () => unknown) {
  return componentFunctions(lab('SkillsBrowser'), ['loadAll', 'syncLoadStatus', 'syncSkills'], {
    skillLabApi: { listProvider: async () => listProvider() }, recallSelection: () => null, ALL_SOURCES: ['library', 'bundled', 'provider'],
    SOURCE_ERR_LABEL: {}, sourceSeq: { library: 0, provider: 0, bundled: 0 }, loading: false, started: true, loadError: null, partialError: null,
    failedSources: [], sourceErrorMsg: {}, loadErrorText: String, library: [{ name: 'lib' }], bundled: [], providerSkills: [copy('a', '1'), copy('b', '1')],
    skillsLabState: { browser: {} }, changedBodies, inflight: new Set([bodyKey('claude', 'a')]),
    bodies: { [bodyKey('claude', 'a')]: 'old a', [bodyKey('claude', 'b')]: 'b' },
  });
}

test('a skill added and one edited on disk show; the edited body is read again', async () => {
  const s = browser(() => [copy('a', '2'), copy('b', '1'), copy('new', '1')]);
  await s.syncSkills(['provider']);
  assert.equal(s.providerSkills.length, 3);
  assert.deepEqual(Object.keys(s.bodies), [bodyKey('claude', 'b')]);
  assert.equal(s.inflight.size, 0);
});

test('an unchanged disk and a failed read change nothing on screen', async () => {
  const s = browser(() => [copy('a', '1'), copy('b', '1')]);
  const { providerSkills, bodies } = s;
  await s.syncSkills(['provider']);
  assert.equal(s.providerSkills, providerSkills);
  s.skillLabApi.listProvider = async () => { throw new Error('offline'); };
  await s.syncSkills(['provider']);
  assert.equal(s.providerSkills, providerSkills);
  assert.equal(s.bodies, bodies);
  assert.equal(s.partialError, null);
});

test('the open skill re-reads in place: old text until the new one is here, kept when the read fails', async () => {
  const read = deferred<any>();
  const s = componentFunctions(lab('SkillDetail'), ['reread', 'readCopy'], {
    group: { name: 'a' }, variant: { source: 'claude' }, gone: false, loading: false, loadGeneration: 4, loadError: null,
    body: 'old', files: [], onbody() {}, skillLabApi: { getProvider: () => read.promise },
  });
  const pending = s.reread();
  assert.equal(s.body, 'old');
  assert.equal(s.loading, false);
  read.resolve({ body: 'new', files: [{ path: 'SKILL.md' }] });
  await pending;
  assert.equal(s.body, 'new');
  assert.equal(s.loadGeneration, 4, 'an install or compare in flight is not cancelled');
  s.skillLabApi.getProvider = async () => { throw new Error('gone'); };
  await s.reread();
  assert.equal(s.body, 'new');
  assert.equal(s.loadError, null);
});

test('a re-read replaces only the changed span of an open document', () => {
  const from = 'line one\nline two\nline three';
  const to = 'line one\nline 2\nline three';
  const span = changedSpan(from, to);
  assert.equal(from.slice(0, span.from) + span.insert + from.slice(span.to), to);
  assert.ok(span.from >= 14 && span.to <= 17);
  assert.deepEqual(changedSpan('same', 'same'), { from: 4, to: 4, insert: '' });
  const grow = changedSpan('aa', 'aaa');
  assert.equal('aa'.slice(0, grow.from) + grow.insert + 'aa'.slice(grow.to), 'aaa');
});

test('an edited file keeps the typed text and only says the saved one changed', async () => {
  const s = componentFunctions(lab('SkillEditor'), ['reread', 'showNewer'], {
    name: 'a', source: 'library', currentFile: 'notes.md', loadGeneration: 1, loading: false, saving: false, conflict: null, binary: false,
    dirty: true, content: 'typed', original: 'base', originalHash: 'h', fileChanged: false, docKey: 0, codeEl: null,
    skillLabApi: { getFile: async () => ({ content: 'theirs', hash: 'h2', binary: false }) },
  });
  await s.reread();
  assert.equal(s.content, 'typed');
  assert.equal(s.fileChanged, true);
  s.dirty = false; s.content = 'base';
  await s.reread();
  assert.equal(s.content, 'theirs');
  assert.equal(s.originalHash, 'h2');
});

function reviews(get: () => unknown) {
  const told: string[] = [];
  const s = componentFunctions(lab('SkillReviewPanel'), ['openReview', 'loadList', 'resetFixer'], {
    wsId: 'A', selected: { id: 'r', workspace_id: 'A' }, reviews: [{ id: 'r' }], disposed: false, deleting: false, listLoading: false, listError: null,
    listGeneration: 1, detailGeneration: 1, selectionPending: null, refreshPending: null, detailLoadingId: null, detailError: null, detailErrorId: null,
    skillReviewApi: { get: async () => get(), list: async () => [] }, toasts: { info: (t: string) => told.push(t) }, toastError: assert.fail, loadErrorText: String,
  });
  return { s, told };
}

test('the open review deleted elsewhere closes; a passing failure does not close it', async () => {
  let status = 503;
  const { s, told } = reviews(() => { throw Object.assign(new Error('x'), { status }); });
  await s.openReview('r', true);
  assert.equal(s.selected?.id, 'r');
  status = 404;
  await s.openReview('r', true);
  assert.equal(s.selected, null);
  assert.equal(told.length, 1);
  await s.loadList(true);
  assert.equal(s.reviews.length, 0);
});

test('this window deleting its own review says nothing', async () => {
  const { s, told } = reviews(() => { throw Object.assign(new Error('x'), { status: 404 }); });
  s.deleting = true;
  await s.openReview('r', true);
  assert.equal(told.length, 0);
});

test('the activity panel re-reads quietly and keeps its rows on failure', async () => {
  let fail = false;
  const answer = (rows: unknown) => async () => { if (fail) throw new Error('offline'); return rows; };
  const s = componentFunctions(lab('SkillActivity'), ['load', 'loadEvals'], {
    loadSeq: 0, evalsSeq: 0, disposed: false, wsError: null, evalsError: null, evals: [{ id: 'e' }], reviews: [{ id: 'r' }], golden: [{ id: 'g' }],
    skillReviewApi: { list: answer([]) }, skillsEvalApi: { listGolden: answer([{ id: 'g' }, { id: 'g2' }]), listSummaries: answer({ items: [{ id: 'e' }, { id: 'e2' }] }) },
    loadErrorText: String,
  });
  const pending = Promise.all([s.load('A', true), s.loadEvals('A', 'x', true)]);
  assert.equal(s.reviews.length, 1, 'no blank while reading');
  await pending;
  assert.deepEqual([s.evals.length, s.reviews.length, s.golden.length], [2, 0, 2]);
  fail = true;
  await Promise.all([s.load('A', true), s.loadEvals('A', 'x', true)]);
  assert.deepEqual([s.evals.length, s.golden.length, s.wsError, s.evalsError], [2, 2, null, null]);
});
