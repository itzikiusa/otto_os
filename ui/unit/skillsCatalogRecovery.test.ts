import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const url = (name: string) => new URL(`../src/modules/skills-lab/${name}.svelte`, import.meta.url);

test('a successful library write alone cannot certify that every provider now matches', async () => {
  const calls: string[] = [];
  let updated = false;
  let reload = 0;
  const s = componentFunctions(url('SyncProvidersModal'), ['syncAll'], {
    name: 'sample', providers: ['codex', 'claude', 'agy'], syncing: false, loading: false, disposed: false, seq: 1,
    libraryBody: 'new', libraryHash: 'hash', loadError: null,
    sourceLabel: String, plural: String, onsynced() { reload++; }, onclose() {}, noteKeptCopies() {}, toastError: assert.fail,
    toasts: { success() { calls.push('success'); }, info(...parts: string[]) { calls.push(parts.join(' ')); } },
    skillLabApi: {
      putFile: async () => ({}),
      getProvider: async (provider: string) => {
        if (!updated && provider === 'agy') throw new Error('unreadable');
        return { body: !updated && provider === 'claude' ? 'personal' : 'new' };
      },
    },
  });
  await s.syncAll();
  assert.match(calls[0], /claude/);
  assert.match(calls[0], /agy/);
  assert.doesNotMatch(calls[0], /codex/);
  updated = true;
  await s.syncAll();
  assert.equal(calls[1], 'success');
  assert.equal(reload, 2);
});

function browser() {
  return componentFunctions(url('SkillsBrowser'), ['loadAll', 'syncLoadStatus', 'retryLoad'], {
    skillLabApi: {}, recallSelection: () => null, ALL_SOURCES: ['library', 'provider', 'bundled'], SOURCE_ERR_LABEL: {},
    loadSeq: 0, sourceSeq: { library: 0, provider: 0, bundled: 0 }, loading: true, retrying: false,
    loadError: null, partialError: null, failedSources: [], sourceErrorMsg: {}, loadErrorText: String,
    library: [], bundled: [], providerSkills: [], skillsLabState: { browser: {} },
  });
}

test('retrying one failed catalogue source keeps pending results from the others', async () => {
  const s = browser();
  const providers = deferred<any[]>();
  let first = true;
  s.skillLabApi.listBundled = async () => [];
  s.skillLabApi.listLibrary = async () => {
    if (first) throw new Error('offline');
    return [{ name: 'lib' }];
  };
  s.skillLabApi.listProvider = () => providers.promise;
  const load = s.loadAll();
  await new Promise<void>(resolve => setImmediate(resolve));
  first = false;
  assert.deepEqual([...s.failedSources], ['library']);
  await s.retryLoad();
  providers.resolve([{ name: 'provider' }]);
  await load;
  assert.equal(s.providerSkills[0]?.name, 'provider');
  assert.equal(s.library[0].name, 'lib');
});

function detail() {
  return componentFunctions(url('SkillDetail'), ['load', 'readCopy', 'copyToLibrary', 'compare'], {
    group: { name: 'new', reference: 'library', category: 'development' }, variant: { source: 'codex' },
    selectionKey: 'codex:new', busy: false, disposed: false, loading: false, loadGeneration: 0,
    loadError: null, hasLibrary: false, files: [{ path: 'previous.md' }], body: 'earlier skill',
    bodyOf: () => 'cached', onbody() {}, onchanged() {}, toasts: { success() {} }, toastError: assert.fail,
    sourceLabel: String, loadErrorText: String, skillLabApi: {}, comparing: null, bundledBody: null, comparisonRead: null, compareError: null, tab: 'overview',
  });
}

test('switching skills clears the editable document and files before the new read completes', async () => {
  const s = detail();
  const pending = deferred<any>();
  s.skillLabApi.getProvider = () => pending.promise;
  const opening = s.load('new', 'codex');
  assert.equal(s.body, '');
  assert.equal(s.files.length, 0);
  pending.resolve({ body: 'current', files: [] });
  await opening;
  assert.equal(s.body, 'current');
});

test('copy to library only uses a successfully loaded copy and never an older drift cache', async () => {
  const s = detail();
  const saved: string[] = [];
  s.skillLabApi.create = async (input: any) => saved.push(input.body);
  s.loading = true;
  await s.copyToLibrary();
  s.loading = false;
  s.loadError = 'failed';
  await s.copyToLibrary();
  s.loadError = null;
  s.body = 'displayed';
  await s.copyToLibrary();
  assert.deepEqual(saved, ['displayed']);
});

test('opening a comparison after an external edit reads both provider copies again', async () => {
  const s = detail();
  s.group.reference = 'claude';
  const seen: string[] = [];
  s.onbody = (_src: string, body: string) => seen.push(body);
  s.skillLabApi.getProvider = async (src: string) => ({ body: src + ' latest' });
  await s.compare('codex');
  assert.deepEqual(seen, ['codex latest', 'claude latest']);
});

function newSkill() {
  const state = componentFunctions(url('NewSkillModal'), ['create', 'blankBody', 'bundledBody', 'pickBundled', 'scalar'], {
    valid: true, busy: false, touched: false, error: null, name: 'new', description: 'One\ncategory: not-mine',
    category: 'chosen', template: 'bundled', fromBundled: 'original', oncreated() {}, loadErrorText: String,
    bundled: [{ name: 'first', description: 'First', category: 'one' }, { name: 'second', description: 'Second', category: 'two' }],
    skillLabApi: {}, disposed: false,
  });
  state.skillLabApi.create = async (v: any) => { state.saved = v; return v; };
  return state;
}

test('blank skills keep multiline descriptions from overriding the actual category', async () => {
  const s = newSkill();
  s.template = 'blank';
  await s.create();
  const header = s.saved.body.split('---')[1];
  assert.equal(header.match(/^category:/gm)?.length, 1);
  assert.match(header, /One category: not-mine/);
  assert.match(s.saved.body, /When to use\n\nOne\ncategory: not-mine/);
});

test('bundled skills without names get the new name in frontmatter and leave code examples intact', async () => {
  const s = newSkill();
  const example = 'Example\nname: sample';
  s.skillLabApi.getBundled = async () => ({ body: '---\ndescription: base\ncategory: dev\n---\n' + example });
  s.description = 'Literal $& and $$';
  await s.create();
  const [_, header, body] = s.saved.body.split('---');
  assert.match(header, /name: new/);
  assert.ok(header.includes(s.description));
  assert.equal(body.trim(), example);
});

test('changing bundled template follows generated fields and preserves explicit user edits', () => {
  const s = newSkill();
  s.name = s.description = s.fromBundled = '';
  s.category = 'development';
  s.pickBundled('first');
  s.category = 'custom';
  s.pickBundled('second');
  assert.deepEqual([s.name, s.description, s.category], ['second-custom', 'Second', 'custom']);
});

test('a pending bundled read cannot combine two template selections or create after closing the sheet', async () => {
  const s = newSkill();
  const pending = deferred<any>();
  s.skillLabApi.getBundled = () => pending.promise;
  const creating = s.create();
  s.disposed = true;
  s.name = 'other';
  pending.resolve({ body: '---\nname: original\n---\n' });
  await creating;
  assert.equal(s.saved, undefined);
});

test('creating a skill clears a hiding filter before selecting its editor', async () => {
  const s = componentFunctions(url('SkillsBrowser'), ['created', 'clearFilters'], {
    newOpen: true, shown: [], loadAll: async () => {}, groups: [{ name: 'skill' }], query: 'other', source: 'bundled',
    category: 'old', driftedOnly: true, tab: 'overview', confirmLeave: async () => true, select() {}, toasts: { success() {} },
  });
  await s.created({ name: 'skill' });
  assert.deepEqual([s.query, s.category, s.source, s.driftedOnly, s.tab], ['', null, 'all', false, 'edit']);
});

test('reopening a comparison for the same provider discards the first pending read', async () => {
  const s = detail();
  const first = deferred<any>();
  const seen: string[] = [];
  s.bodyOf = () => undefined;
  s.onbody = (_src: string, body: string) => seen.push(body);
  s.skillLabApi.getProvider = () => first.promise;
  const initial = s.compare('codex');
  await s.compare('codex');
  s.skillLabApi.getProvider = async () => ({ body: 'new' });
  await s.compare('codex');
  first.resolve({ body: 'old' });
  await initial;
  assert.deepEqual(seen, ['new']);
});

test('cold reload keeps a remembered library selection while the bundled catalogue arrives first', async () => {
  const s = browser();
  const library = deferred<any[]>();
  s.recallSelection = () => 'current';
  s.skillLabApi.listBundled = async () => [{ name: 'other' }];
  s.skillLabApi.listProvider = async () => [];
  s.skillLabApi.listLibrary = () => library.promise;
  const load = s.loadAll();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(s.loading, true, 'the fallback selection must still be blocked');
  assert.ok(!s.skillsLabState.browser.loaded);
  library.resolve([{ name: 'current' }]);
  await load;
  assert.equal(s.loading, false);
  assert.equal(s.skillsLabState.browser.loaded, true);
  assert.equal(s.library[0].name, 'current');
});

for (const action of ['changed', 'deleted']) test(`a slow ${action} catalogue refresh keeps the new skill's editor`, async () => {
  const reload = deferred<void>();
  const s = componentFunctions(url('SkillsBrowser'), [action], {
    loadAll: () => reload.promise, selName: 'first', selSource: 'bundled', editorDirty: false, phoneDetail: true, disposed: false,
  });
  const pending = s[action]({ name: 'first', source: 'library' });
  s.selName = 'second';
  s.selSource = 'library';
  s.editorDirty = true;
  reload.resolve();
  await pending;
  assert.equal(s.selName, 'second');
  assert.equal(s.phoneDetail, true);
});

test('changing the active skill copy during comparison retires the read and the open diff', async () => {
  const s = detail();
  const old = deferred<any>();
  s.skillLabApi.getProvider = (src: string) => src === 'codex' ? old.promise : Promise.resolve({ body: 'next', files: [] });
  const reading = s.compare('codex');
  s.selectionKey = 'claude:new';
  await s.load('new', 'claude');
  old.resolve({ body: 'old' });
  await reading;
  assert.equal(s.comparisonRead, null);
  assert.equal(s.comparing, null);
});
