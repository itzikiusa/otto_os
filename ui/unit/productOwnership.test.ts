import { componentFunctions } from './componentFunctions.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture(api: Record<string, unknown>) {
  const ws = { currentId: 'ws' };
  const { product } = loadSource(new URL('../src/lib/stores/product.svelte.ts', import.meta.url), {
    '../api/client': { api }, '../loadError': { loadErrorText: String },
    './workspace.svelte': { ws }, '../lazyModule': { announceModule() {} }, '../labels': { NO_WORKSPACE: 'Select a workspace first' },
  });
  product.selectedId = 'A';
  product.detail = detail('A');
  return { product, ws };
}
const detail = (id: string) => ({ story: { id, title: id }, source: { body_md: id } });

test('workspace-only loads never read the reactive story selection', async () => {
  const { product } = fixture({ get: async () => [] });
  let reads = 0;
  Object.defineProperty(product, 'selectedId', { get: () => { ++reads; return 'A'; } });
  await product.loadStories();
  assert.equal(reads, 0, 'workspace effects must not subscribe to selection through ownership capture');
});

test('late draft mutation cannot replace a newly selected story', async () => {
  const a = deferred<unknown>();
  const { product } = fixture({ patch: () => a.promise, get: async () => detail('B') });
  const saving = product.updateDraft({ body_md: 'edited A' });
  await product.select('B');
  a.resolve(detail('A')); await saving;
  assert.equal(product.detail.story.id, 'B');
  assert.equal(product.detail.source.body_md, 'B');
});

test('late collection response and loading completion belong to their selection', async () => {
  const a = deferred<unknown>(), b = deferred<unknown>();
  const { product } = fixture({ get: (url: string) => url.endsWith('/notes') ? (url.includes('/A/') ? a.promise : b.promise) : Promise.resolve(detail('B')) });
  const first = product.loadNotes();
  await product.select('B');
  const second = product.loadNotes();
  a.resolve([{ id: 'A-note' }]); await first;
  assert.equal(product.notes.length, 0);
  assert.equal(product.loadingNotes, true);
  b.resolve([{ id: 'B-note' }]); await second;
  assert.equal(product.notes[0].id, 'B-note');
});

test('late workspace list response cannot replace the current workspace', async () => {
  const first = deferred<unknown>();
  const { product, ws } = fixture({ get: (url: string) => url.includes('/ws/') ? first.promise : Promise.resolve([{ id: 'new' }]) });
  const pending = product.loadStories(); ws.currentId = 'new-ws';
  await product.loadStories(); first.resolve([{ id: 'old' }]); await pending;
  assert.equal(product.stories[0].id, 'new');
});

test('dirty Product story, tab and view transitions respect Keep editing', async () => {
  const { product } = fixture({ get: async () => detail('B') });
  let allow = false;
  product.registerDraftLeave(async () => allow);
  await product.select('B'); await product.changeTab('notes'); await product.changeView('learnings');
  assert.equal(product.selectedId, 'A'); assert.equal(product.tab, 'overview'); assert.equal(product.view, 'stories');
  allow = true; await product.select('B'); await product.changeTab('notes');
  assert.equal(product.selectedId, 'B'); assert.equal(product.tab, 'notes');
});

test('A to B to A cannot revive a request from the earlier A lifetime', async () => {
  const first = deferred<unknown>();
  const { product } = fixture({ patch: () => first.promise, get: async (url: string) => detail(url.endsWith('/A') ? 'A' : 'B') });
  const pending = product.updateDraft({body_md:'old request'});
  await product.select('B'); await product.select('A');
  first.resolve({story:{id:'A'},source:{body_md:'old request'}}); await pending;
  assert.equal(product.detail.source.body_md, 'A');
});

test('S18-01: a Jira title/description write for A never patches B after a switch', async () => {
  const { product } = fixture({ get: async () => detail('B') });
  product.stories = [{ id: 'A', title: 'A' }, { id: 'B', title: 'B' }];
  await product.select('B');
  // A's save resolved after the switch: the caller passes A's id.
  product.patchLocalTitle('A', 'A renamed');
  product.patchLocalBody('A', 'A body');
  assert.equal(product.detail.story.title, 'B', 'B header keeps its title');
  assert.equal(product.detail.source.body_md, 'B', 'B body keeps its text');
  assert.equal(product.stories.find((s: { id: string }) => s.id === 'A').title, 'A renamed', 'A row still updated');
  product.patchLocalBody('B', 'B edited');
  assert.equal(product.detail.source.body_md, 'B edited');
});

test('S18-03: captureSelection goes stale on A → B → A (a re-open is a new owner)', async () => {
  const { product } = fixture({ get: async (url: string) => detail(url.includes('/A') ? 'A' : 'B') });
  const owned = product.captureSelection();
  assert.equal(owned(), true);
  await product.select('B');
  assert.equal(owned(), false);
  await product.select('A');
  assert.equal(owned(), false, 'the confirm opened for the first A must not publish into the re-opened A');
});


function notesTab(product: any, confirm = async () => true) {
  return componentFunctions(new URL('../src/modules/product/NotesTab.svelte', import.meta.url),
    ['load', 'openAdd', 'closeAdd', 'addNote', 'startEdit', 'deleteNote', 'approveNoteLeave'], {
      product, loadError: null, loadErrorText: String, addOpen: false, addWorking: false,
      addOwner: null, newBody: '', newSection: '', editingId: null, editBody: '', editInitial: '',
      savingId: null, deletingId: null, toasts: { success() {} }, toastError: (_: string, e: unknown) => { throw e; },
      confirmer: { ask: confirm },
    });
}

test('an Add note form opened for story A cannot post the text to story B', async () => {
  const posts: string[] = [];
  const { product } = fixture({get: async () => detail('B'), post: async (path: string) => { posts.push(path); return {}; }});
  const tab = notesTab(product);
  tab.openAdd(); tab.newBody = 'A only';
  await product.select('B');
  await tab.addNote();
  assert.deepEqual(posts, []);
  tab.openAdd(); tab.newBody = 'B only';
  await tab.addNote();
  assert.deepEqual(posts, ['/product/stories/B/notes']);
});

test('a delayed add cannot close the new note form of a later story', async () => {
  const added = deferred<unknown>();
  const { product } = fixture({get: async () => detail('B'), post: () => added.promise});
  const tab = notesTab(product);
  tab.openAdd(); tab.newBody = 'A only';
  const pending = tab.addNote();
  await product.select('B');
  tab.openAdd(); tab.newBody = 'B only';
  added.resolve({id: 'A-note'});
  await pending;
  assert.equal(tab.addOpen, true);
  assert.equal(tab.newBody, 'B only');
});

test('a late failure loading notes cannot replace a successful new story load', async () => {
  const old = deferred<unknown>();
  const { product } = fixture({get: (path: string) => path.endsWith('/A/notes') ? old.promise :
    Promise.resolve(path.endsWith('/B/notes') ? [] : detail('B'))});
  const tab = notesTab(product);
  const pending = tab.load();
  await product.select('B'); await tab.load();
  old.reject(new Error('A unavailable')); await pending;
  assert.equal(tab.loadError, null);
});

test('a delete confirmation for an old story is invalidated after a story switch', async () => {
  const confirm = deferred<boolean>(), deleted: string[] = [];
  const { product } = fixture({get: async () => detail('B'), del: async (url: string) => deleted.push(url)});
  const tab = notesTab(product, () => confirm.promise);
  const pending = tab.deleteNote({id: 'old-note', body: 'old'});
  await product.select('B'); confirm.resolve(true);
  await pending;
  assert.deepEqual(deleted, []);
});

test('Keep editing protects unsaved Product notes when changing tabs or stories', async () => {
  const { product } = fixture({get: async () => detail('B')});
  product.tab = 'notes';
  let discard = false;
  const tab = notesTab(product, async () => discard);
  product.registerDraftLeave(tab.approveNoteLeave);
  await tab.startEdit({id: 'original', body: 'saved'});
  tab.editBody = 'draft';
  await product.changeTab('analysis');
  await product.select('B');
  assert.equal(product.tab, 'notes');
  assert.equal(product.selectedId, 'A');
  assert.equal(tab.editBody, 'draft');
  discard = true;
  await product.select('B');
  assert.equal(product.selectedId, 'B');
});

test('Keep editing protects a new note and explicit discard closes it', async () => {
  const { product } = fixture({});
  let discard = false;
  const tab = notesTab(product, async () => discard);
  product.registerDraftLeave(tab.approveNoteLeave);
  tab.openAdd(); tab.newBody = 'unsaved';
  assert.equal(await product.mayLeaveDraft(), false);
  assert.equal(tab.addOpen, true);
  assert.equal(tab.newBody, 'unsaved');
  discard = true;
  assert.equal(await product.mayLeaveDraft(), true);
  assert.equal(tab.addOpen, false);
});

test('a current delete confirmation targets the selected note', async () => {
  const deleted: string[] = [];
  const { product } = fixture({del: async (url: string) => deleted.push(url)});
  const tab = notesTab(product);
  await tab.deleteNote({id: 'abc', body: 'delete this'});
  assert.deepEqual(deleted, ['/product/notes/abc']);
});

for (const [collection, noun] of [['notes','Note'], ['questions','Question']]) {
  test(`late ${collection} refresh merges successful writes and deletes with unseen rows`, async () => {
    const first = deferred<unknown>();
    const { product } = fixture({
      get: () => first.promise, post: async () => ({id:'added'}), patch: async () => ({id:'edited', text:'new'}), del: async () => {},
    });
    product[collection] = [{id:'edited', text:'old'}, {id:'removed'}];
    const pending = product['load'+noun+'s']();
    await product['add'+noun]({});
    await product['update'+noun]('edited', {});
    await product['delete'+noun]('removed');
    first.resolve([{id:'edited',text:'old'}, {id:'removed'}, {id:'unseen'}]);
    await pending;
    assert.deepEqual(Array.from(product[collection], (r:any) => r.id), ['edited','unseen','added']);
    assert.equal(product[collection][0].text,'new');
  });

  test(`a new row already in the ${collection} response cannot duplicate a Svelte key`, async () => {
    const created = deferred<unknown>();
    const { product } = fixture({get:async () => [{id:'new'}],post:()=>created.promise});
    const saving = product['add'+noun]({});
    await product['load'+noun+'s']();
    created.resolve({id:'new'}); await saving;
    assert.equal(product[collection].length,1);
  });
}

test('deleting an epic detaches its child in the list and detail, even across an older list refresh', async () => {
  const list = deferred<unknown>();
  const { product } = fixture({get:()=>list.promise,del:async()=>{}});
  product.detail.story.parent_id = 'epic';
  const before = [{id:'epic'}, {id:'A',parent_id:'epic'}];
  product.stories = before;
  const loading = product.loadStories();
  await product.deleteStory('epic');
  list.resolve(before); await loading;
  assert.equal(product.stories.length,1);
  assert.equal(product.stories[0].parent_id,null);
  assert.equal(product.detail.story.parent_id,null);
});

test('a slower story deletion cannot navigate away from a newer selection or discard its active tab', async () => {
  const gate = deferred<void>(), sent = deferred<void>();
  const { product } = fixture({del:()=>{sent.resolve(); return gate.promise;},get:async()=>detail('C')});
  product.stories = [{id:'A'}, {id:'B'}, {id:'C'}];
  const opened:string[] = [];
  const page = componentFunctions(new URL('../src/modules/product/ProductPage.svelte',import.meta.url),['deleteStory'], {
    product, confirmer:{ask:async()=>true}, visibleOrder:()=>product.stories, nextStoryAfterDelete:()=>product.stories[1],
    openStory:(id:string)=>opened.push(id), rememberSelection(){}, toastError:(_:string,e:unknown)=>{throw e;},
  });
  const deleting = page.deleteStory(product.stories[0]); await sent.promise;
  await product.select('C'); product.tab = 'questions';
  gate.resolve(); await deleting;
  assert.equal(product.tab,'questions'); assert.deepEqual(opened,[]);
});

test('a stale detail reload cannot roll back a saved draft body', async () => {
  const first = deferred<unknown>();
  const { product } = fixture({get:()=>first.promise, patch:async()=>({...detail('A'),source:{body_md:'new'}})});
  const loading = product.loadDetail();
  await product.updateDraft({body_md:'new'});
  first.resolve(detail('A')); await loading;
  assert.equal(product.detail.source.body_md,'new');
  assert.equal(product.loadingDetail,false);
});

for (const [action, stored] of [['createDraft', 'draft'], ['createEpic', 'epic'], ['addChild', 'child']]) {
  test(`late ${action} respects Keep editing on a newer story`, async () => {
    const gate = deferred<unknown>(), sent = deferred<void>();
    const { product } = fixture({post: () => {sent.resolve(); return gate.promise;}, get: async () => detail('B'),
      patch: async () => detail(stored).story});
    const page = componentFunctions(new URL('../src/modules/product/ProductPage.svelte',import.meta.url),[action], {
      product, mobileSection:'list', draftCreating:false, collapsedEpics:{}, confirmer:{promptText:async ()=>'name'},
      toastError:(_:string,e:unknown)=>{throw e;},
    });
    const pending = page[action]({id:'A'},'doc'); await sent.promise;
    await product.select('B'); product.tab = 'notes';
    product.registerDraftLeave(async () => false);
    gate.resolve(detail(stored)); await pending;
    assert.equal(product.tab,'notes'); assert.equal(product.selectedId,'B');
    assert.equal(product.stories[0].id, stored);
  });
}

test('draft and child creation use confirmed detail even when the next GET would fail', async () => {
  for (const action of ['createDraft','createChild']) {
    const {product} = fixture({post:async()=>detail('created'),get:async()=>{throw Error('offline');}});
    await product[action]('A',{});
    assert.equal(product.selectedId,'created'); assert.equal(product.detail.source.body_md,'created');
  }
});

test('a delayed history load neither drops nor duplicates a newly started analysis', async () => {
  for (const included of [true,false]) {
    const gate = deferred<unknown>(), posted = deferred<unknown>();
    const {product} = fixture({get:()=>gate.promise,post:()=>posted.promise});
    const read = product.loadAnalyses(), write = product.analyze({});
    if (included) {gate.resolve([{id:'new'}]); await read;}
    posted.resolve({id:'new'}); await write;
    if (!included) {gate.resolve([]); await read;}
    assert.deepEqual(Array.from(product.analyses,(x:any)=>x.id),['new']);
  }
});

test('learning refresh preserves accepted, added and deleted rows without duplicate keys', async () => {
  const gate = deferred<unknown>();
  const {product} = fixture({get:()=>gate.promise,del:async()=>{},post:async (url:string)=>
      url.endsWith('/accept') ? {id:'a',active:true} : {id:'b'}});
  product.learnings = [{id:'a',active:false},{id:'remove'}];
  const read = product.loadLearnings();
  await product.addLearning({}); await product.acceptLearning('a'); await product.deleteLearning('remove');
  gate.resolve([{id:'a',active:false},{id:'remove'}]); await read;
  assert.deepEqual(Array.from(product.learnings,(x:any)=>x.id),['b','a']);
  assert.equal(product.learnings[1].active,true);
  await product.addLearning({}); assert.equal(product.learnings.length,2);
});

test('learning edits can clear optional text and cannot silently ignore an empty title', async () => {
  const patches:any[] = [];
  const {product} = fixture({patch:async (_url:string,req:unknown)=>{patches.push(req);return {id:'l'};}});
  const draft = {editBody:' ',editTags:'',editTitle:'Name',editKind:'avoid',editRefs:'[]'};
  const page = componentFunctions(new URL('../src/modules/product/LearningsView.svelte',import.meta.url),['saveEdit'],{
    product,draft,checkLearningRefs:()=>({rows:[]}),revealSaved(){},toasts:{success(){}},cancelEdit(){},
  });
  await page.saveEdit('l');
  assert.equal(patches[0].tags,''); assert.equal(patches[0].body,'');
  draft.editTitle = ' '; await page.saveEdit('l'); assert.equal(patches.length,1);
});
