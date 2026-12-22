import * as treeRefresh from '../src/modules/vault/treeRefresh.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { deferred } from './sourceHarness.ts';
import { strictRequire, unused } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import * as backlinkPaging from '../src/modules/vault/backlinkPaging.ts';
import * as vaultNavigation from '../src/modules/vault/vaultNavigation.ts';

// Execute the actual store methods; the harness supplies only transport and
// browser globals. State proxies are immaterial to these transition tests.
class ApiError extends Error { status = 409; }
/** Toast warnings and localStorage writes the store made (reset per setup). */
const warned: string[] = [];
const stored: Array<[string, string]> = [];
const note = (path: string, raw = `disk-${path}`) => ({raw, meta: {path, hash: raw}, outgoing: []});
function setup(overrides: Record<string, unknown> = {}, ask = async () => false) {
  const api = {
    writeVaultNote: async (_ws: string, _id: number, body: {path: string; content: string}) => note(body.path, body.content).meta,
    assetPath: (_ws: string, _id: number, path: string) => path,
    vaultNote: async (_ws: string, _id: number, p: string) => note(p),
    vaultStatus: async () => ({scan_state: 'idle', last_scan_at: 'new', notes: 1, links: 0, unresolved: 0}),
    vaultDir: async () => ({entries: []}), vaultTags: async () => [], vaultBacklinks: async () => [],
    ...overrides,
  };
  warned.length = 0; stored.length = 0;
  const source = readFileSync(new URL('../src/modules/vault/vault.svelte.ts', import.meta.url), 'utf8');
  const $state = Object.assign((v: unknown) => v, { raw: (v: unknown) => v });
  const authedResponse = overrides.authedResponse ?? (async () => new Response('file contents'));
  function sibling(name: string) {
    const source = readFileSync(new URL(`../src/modules/vault/${name}.ts`, import.meta.url), 'utf8');
    const ctx = { exports: {} as Record<string, unknown>, $state, URL, require: strictRequire([['/api/client', {ApiError, authedResponse}]]) };
    runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
    return ctx.exports;
  }
  const context = {
    exports: {} as Record<string, any>, $state,
    require: strictRequire([
      ['/vaultConflict', sibling('vaultConflict')],
      ['/passages.svelte', sibling('passages.svelte')],
      ['/treeRefresh', treeRefresh],
      ['/backlinkPaging', backlinkPaging],
      ['/vaultNavigation', vaultNavigation],
      ['/api/vault', api],
      ['/vaultFileRead', sibling('vaultFileRead')],
      ['/api/client', {ApiError}],
      ['/api/types', unused('/api/types')],
      ['/workspace.svelte', {ws: {current: {id: 'ws'}}}],
      ['/toast.svelte', {toasts: {error() {}, success() {}, push() {}, warn(t: string) { warned.push(t); }}}],
      ['/storage', {lsGet: () => null, lsSet(k: string, v: string) { stored.push([k, v]); }, lsRemove() {}}],
      ['/loadError', loadError],
      ['/confirm.svelte', {confirmer: {ask}}],
      ['/poll', unused('/poll')],
    ]),
    localStorage: {setItem() {}, getItem() {return null;}}, setTimeout, clearTimeout, setInterval, clearInterval, URL,
  };
  runInNewContext(ts.transpileModule(source, {compilerOptions: {module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022}}).outputText, context);
  const v = context.exports.vault;
  v.current = {id: 1}; v.note = note('a.md'); v.notePath = 'a.md'; v.draft = 'local edit'; v.dirty = true;
  v.tabs = [{kind: 'note', path: 'a.md'}]; v.activeTab = 0;
  return v;
}

test('tag refresh failure keeps the last good tags available', async () => {
  const v = setup({ vaultTags: async () => { throw new Error('Index unavailable'); } });
  v.tags = [{ tag: 'release', count: 4 }];
  await v.loadTags();
  assert.equal(v.tags.length, 1);
  assert.equal(v.tags[0].tag, 'release');
});

test('switcher transport failure remains distinguishable from an empty lookup', async () => {
  const v = setup({ vaultSwitcher: async () => { throw new Error('Index unavailable'); } });
  await assert.rejects(v.switcherQuery('Existing note'), /Index unavailable/);
});

test('backlink refresh failure retains current note links and exposes retry state', async () => {
  let fail = true;
  const v = setup({vaultBacklinks: async () => {
    if (fail) throw new Error('Index unavailable');
    return [];
  }});
  v.backlinks = [{path: 'source.md', kind: 'wiki', context: 'known source'}];
  await v.reloadBacklinks();
  assert.equal(v.backlinks.length, 1);
  assert.match(v.backlinksError, /Index unavailable/);
  assert.equal(v.backlinksLoading, false);
  fail = false;
  await v.reloadBacklinks();
  assert.equal(v.backlinks.length, 0, 'successful empty response is distinct from failure');
  assert.equal(v.backlinksError, '');
});

test('backlink pending and stale failure stay with the current note request', async () => {
  const old = deferred<unknown>();
  const current = deferred<unknown>();
  let calls = 0;
  const v = setup({vaultBacklinks: () => ++calls === 1 ? old.promise : current.promise});
  const first = v.reloadBacklinks();
  assert.equal(v.backlinksLoading, true);
  v.notePath = 'b.md';
  const second = v.reloadBacklinks();
  old.reject(new Error('Old A error'));
  await first;
  assert.equal(v.backlinksLoading, true, 'old finally cannot settle B');
  assert.equal(v.backlinksError, '');
  current.resolve([{path: 'b-source.md', kind: 'wiki', context: ''}]);
  await second;
  assert.equal(v.backlinksLoading, false);
  assert.equal(v.backlinks[0].path, 'b-source.md');
});

test('switching notes clears old backlinks before the new read and never restores old errors', async () => {
  const next = deferred<unknown>();
  const v = setup({vaultBacklinks: () => next.promise});
  v.dirty = false;
  v.backlinks = [{path: 'a-source.md', kind: 'wiki', context: ''}];
  v.backlinksError = 'A failed';
  await v.open('b.md');
  assert.equal(v.backlinks.length, 0);
  assert.equal(v.backlinksError, '');
  assert.equal(v.backlinksLoading, true);
  next.resolve([]);
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(v.backlinksLoading, false);
});

test('backlinks load a page at a time and a refresh starts again from the first page', async () => {
  let revision = 'first';
  const offsets: number[] = [];
  const rows = () => Array.from({length:226}, (_, i) => ({path:`source-${String(i).padStart(3, '0')}.md`, kind:'wiki', title:`Source ${i}`, context:`${revision}-${i}`}));
  const v = setup({vaultStatus: async () => ({generation:revision,scan_state:'idle',last_scan_at:revision,notes:1,links:226,attachments:0}),
    vaultBacklinks: async (_ws: string, _id: number, _path: string, offset = 0) => {
    offsets.push(offset);
    return {backlinks: rows().slice(offset, offset + 100), total: 226, offset, limit: 100};
  }});
  await v.reloadBacklinks();
  assert.equal(v.backlinks.length, 100); assert.equal(v.backlinksTotal, 226);
  assert.equal(await v.loadMoreBacklinks(), true); assert.equal(await v.loadMoreBacklinks(), true);
  assert.equal(v.backlinks.length, 226);
  assert.equal(v.backlinks[225].context, 'first-225');
  v.dirty = false;
  v.status = {generation:revision,scan_state:'idle',last_scan_at:revision,notes:1,links:226,attachments:0};
  revision = 'edited';
  await v.refreshStatus();
  // The external-generation path intentionally schedules the backlink reload.
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(v.backlinks.length, 100, 'a refresh drops pages loaded under the old generation');
  assert.equal(v.backlinks[0].context, 'edited-0');
  await v.loadMoreBacklinks();
  assert.equal(v.backlinks.length, 200); assert.equal(v.backlinks[125].context, 'edited-125');
  assert.deepEqual(offsets, [0,100,200,0,100]);
});

test('a pre-paging bare-array reply is the whole list', async () => {
  const v = setup({vaultBacklinks: async () => [{path: 'a.md', kind: 'wiki', title: 'A', context: ''}]});
  await v.reloadBacklinks();
  assert.equal(v.backlinks.length, 1); assert.equal(v.backlinksTotal, 1);
});

test('failed save retains draft, conflict and current tab on navigation', async () => {
  const v = setup({writeVaultNote: async () => {throw new ApiError('conflict: note changed on disk (hash x)');}});
  await v.open('b.md');
  assert.equal(v.notePath, 'a.md'); assert.equal(v.draft, 'local edit');
  assert.equal(v.conflict, true); assert.equal(v.tabs[0].path, 'a.md');
});

test('last dirty tab stays open when saving fails', async () => {
  const v = setup({writeVaultNote: async () => {throw new Error('offline');}});
  await v.closeTab(0);
  assert.equal(v.notePath, 'a.md'); assert.equal(v.tabs.length, 1); assert.equal(v.dirty, true);
});

test('scan completion refreshes a clean open note even when counts are unchanged', async () => {
  const v = setup(); v.dirty = false;
  v.status = {scan_state: 'idle', last_scan_at: 'old', notes: 1, links: 0, unresolved: 0};
  v.note = note('a.md', 'old content');
  await v.refreshStatus();
  assert.equal(v.note.raw, 'disk-a.md');
});

test('scan completion preserves local draft and flags the external change', async () => {
  const v = setup(); v.status = {scan_state: 'idle', last_scan_at: 'old', notes: 1, links: 0, unresolved: 0};
  v.note = note('a.md', 'old content');
  await v.refreshStatus();
  assert.equal(v.draft, 'local edit'); assert.equal(v.conflict, true);
});

test('navigation awaits the in-flight save and drains edits typed during it', async () => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => {release = resolve;});
  const writes: string[] = [];
  const v = setup({writeVaultNote: async (_ws: string, _id: number, body: {path: string; content: string}) => {
    writes.push(body.content);
    if (writes.length === 1) await gate;
    return note(body.path, body.content).meta;
  }});
  const saving = v.saveNow();
  v.draft = 'latest local edit'; v.dirty = true;
  const navigating = v.open('b.md');
  assert.equal(v.notePath, 'a.md');
  release(); await Promise.all([saving, navigating]);
  assert.deepEqual(writes, ['local edit', 'latest local edit']);
  assert.equal(v.notePath, 'b.md');
});

test('vault switching retains a dirty note if the save fails', async () => {
  const v = setup({writeVaultNote: async () => {throw new Error('offline');}});
  v.vaults = [{id: 1}, {id: 2}];
  await v.select(2);
  assert.equal(v.current.id, 1); assert.equal(v.draft, 'local edit');
});

test('refresh only requests visible branches and invalidates collapsed children', async () => {
  const calls: string[] = [];
  const entry = {kind: 'dir', path: 'closed', name: 'closed', children: 1};
  const v = setup({vaultDir: async (_ws: string, _id: number, path: string) => {
    calls.push(path);
    return {entries: path === '' ? [entry] : []};
  }});
  v.roots = [{entry, depth: 0, open: false, loaded: true, loading: false, children: []}];
  await v.refreshTree();
  assert.deepEqual(calls, [''], 'collapsed subtree must not cause a directory request');
  assert.equal(v.roots[0].loaded, false, 'reopening requires fresh children');
});

test('collapse during a refresh is preserved when pending directory results arrive', async () => {
  let release!: () => void;
  let started!: () => void;
  const gate = new Promise<void>(r => {release = r;});
  const pending = new Promise<void>(r => {started = r;});
  const entry = {kind: 'dir', path: 'folder', name: 'folder', children: 1};
  const v = setup({vaultDir: async (_ws: string, _id: number, path: string) => {
    if (path === 'folder') {started(); await gate;}
    return {entries: path === '' ? [entry] : []};
  }});
  v.roots = [{entry, depth: 0, open: true, loaded: true, loading: false, children: []}];
  const refresh = v.refreshTree();
  await pending;
  v.collapseAll();
  release(); await refresh;
  assert.equal(v.roots[0].open, false, 'stale refresh must not reopen a collapsed branch');
});

test('reopening a still-loading branch ignores the older directory response', async () => {
  const releases: ((value: unknown) => void)[] = [];
  const entry = {kind: 'dir', path: 'folder', name: 'folder', children: 1};
  const v = setup({vaultDir: () => new Promise(resolve => releases.push(resolve))});
  v.roots = [{entry, depth: 0, open: false, loaded: false, loading: false, children: []}];
  const node = v.roots[0];
  const first = v.toggleDir(node);
  await v.toggleDir(node);
  const latest = v.toggleDir(node);
  releases[1]({entries: [{kind: 'note', path: 'folder/new.md', name: 'new.md'}]});
  await latest;
  releases[0]({entries: [{kind: 'note', path: 'folder/old.md', name: 'old.md'}]});
  await first;
  assert.equal(v.roots[0].children[0].entry.path, 'folder/new.md');
});

/** Let the store's promise chains settle without advancing the (mocked) clock. */
const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

test('transient busy 409 keeps the draft, raises no conflict banner and retries', async (t) => {
  // Mocked clock (enabled BEFORE setup so the store's sandbox gets the fake
  // setTimeout): the retry fires exactly at its 500 ms backoff, not "somewhere
  // inside a 700 ms wall-clock wait" that a loaded runner can miss.
  t.mock.timers.enable({apis: ['setTimeout']});
  let calls = 0;
  const v = setup({writeVaultNote: async (_ws: string, _id: number, body: {path: string; content: string}) => {
    calls += 1;
    if (calls === 1) throw new ApiError('conflict: Vault indexing is busy; retry the operation');
    return note(body.path, body.content).meta;
  }});
  assert.equal(await v.saveNow(), false);
  assert.equal(v.conflict, false); assert.equal(v.draft, 'local edit'); assert.equal(v.dirty, true);
  t.mock.timers.tick(499); await settle();
  assert.equal(calls, 1, 'no retry before the 500 ms backoff');
  t.mock.timers.tick(1); await settle();
  assert.equal(calls, 2); assert.equal(v.dirty, false); assert.equal(v.conflict, false);
});

test('an equal status poll keeps the status object (graph effects key off it)', async () => {
  const s = {id: 1, generation: '7', scan_state: 'idle', last_scan_at: 'x', notes: 1, links: 0, unresolved: 0, tags: 0, attachments: 0};
  const v = setup({vaultStatus: async () => ({...s})});
  v.dirty = false; v.status = s;
  await v.refreshStatus();
  assert.equal(v.status, s, 'identical fields must not replace the object');
});

test('own save skips the backlinks reload and the note re-read when links are unchanged', async () => {
  let backlinks = 0, reads = 0;
  const v = setup({
    vaultBacklinks: async () => {backlinks += 1; return [];},
    vaultNote: async (_ws: string, _id: number, p: string) => {reads += 1; return note(p);},
  });
  v.status = {generation: '1', scan_state: 'idle', last_scan_at: 'x', notes: 1, links: 0, unresolved: 0};
  assert.equal(await v.saveNow(), true);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(backlinks, 0, 'saving X cannot change X\'s incoming links');
  assert.equal(reads, 0, 'the PUT already returned the meta');
});

test('own save re-reads the note once when its link set changed', async () => {
  let reads = 0;
  const v = setup({vaultNote: async (_ws: string, _id: number, p: string) => {reads += 1; return note(p);}});
  v.draft = 'now links [[b]]';
  assert.equal(await v.saveNow(), true);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(reads, 1);
});

test('S18-20: a poll read issued before an autosave never reverts the editor after it', async () => {
  const slow = deferred<unknown>();
  let reads = 0;
  const v = setup({vaultNote: (_ws: string, _id: number, p: string) => (++reads === 1 ? slow.promise : Promise.resolve(note(p, 'saved text')))});
  v.dirty = false; v.draft = 'saved text'; v.note = note('a.md', 'pre-save text');
  const polling = v.refreshOpenNote(); // GET issued while the buffer is clean
  v.draft = 'saved text'; v.dirty = true;
  assert.equal(await v.saveNow(), true); // the autosave lands first
  slow.resolve(note('a.md', 'pre-save text')); await polling; // then the stale GET
  assert.equal(v.draft, 'saved text', 'editor kept the saved text');
  assert.equal(v.conflict, false);
});

test('S18-21: navigation blocked by a conflict says why', async () => {
  const v = setup(); v.conflict = true;
  await v.open('b.md');
  assert.equal(v.notePath, 'a.md');
  assert.equal(warned.length, 1);
  assert.match(warned[0], /Resolve the conflict on a\.md/);
});

test('S18-22: agent-staged text is never written as a recovery draft', async (t) => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const v = setup(); v.dirty = false; v.draft = v.note.raw;
  // Positive control: under this clock a user's edit IS flushed once the 400 ms
  // draft debounce elapses — so the negative check below cannot pass merely
  // because the debounce had not fired yet.
  v.onDraftChange('user typed');
  t.mock.timers.tick(400);
  assert.ok(stored.some(([, val]) => val.includes('user typed')), `debounced flush never ran: ${JSON.stringify(stored)}`);
  // Back to a clean buffer (staging requires one), then stage an agent proposal.
  v.onDraftChange(v.note.raw);
  t.mock.timers.tick(400);
  const before = stored.length;
  v.holdAutosave = true;
  v.onDraftChange('agent proposal');
  t.mock.timers.tick(400);
  assert.equal(stored.length, before, `a held draft wrote to storage: ${JSON.stringify(stored.slice(before))}`);
  assert.ok(!stored.some(([, val]) => val.includes('agent proposal')), JSON.stringify(stored));
  v.holdAutosave = false;
});

test('completed OKF toggle never selects its old vault over the current one', async () => {
  const pending = deferred<unknown>();
  const v = setup({patchVault: () => pending.promise});
  v.vaults = [{id: 1, okf: false}, {id: 2, okf: false}];
  const toggling = v.toggleOkf();
  v.current = v.vaults[1];
  pending.resolve({id: 1, okf: true});
  await toggling;
  assert.equal(v.current.id, 2);
  assert.equal(v.vaults[0].okf, true, 'the global library still reflects the completed mutation');
});

test('rename response cannot rename another vault tabs at the same path', async () => {
  const pending = deferred<unknown>();
  const started = deferred<void>();
  const v = setup({renameVaultPath: () => { started.resolve(); return pending.promise; }});
  v.dirty = false;
  const renaming = v.rename('a.md', 'renamed.md');
  await started.promise;
  v.current = {id: 2};
  pending.resolve({links_updated: 0});
  await renaming;
  assert.equal(v.tabs[0].path, 'a.md');
  assert.equal(v.notePath, 'a.md');
});

test('create note response cannot navigate the newly selected vault', async () => {
  const pending = deferred<unknown>();
  const v = setup({writeVaultNote: () => pending.promise});
  v.dirty = false;
  const creating = v.createNote('new.md', 'new text');
  v.current = {id: 2};
  pending.resolve(note('new.md').meta);
  await creating;
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.tabs[0].path, 'a.md');
});

test('search distinguishes a full page from a truncated list and clears the overflow flag', async () => {
  const v = setup({
    vaultSearch: async (_ws: string, _id: number, {query, limit}: {query: string; limit: number}) =>
      Array.from({length: Math.min(Number(query), limit)}, (_, i) => ({path: `${i}.md`})),
  });
  for (const count of [49, 50, 51, 50, 150, 0]) {
    v.searchQuery = count ? String(count) : '';
    await v.runSearch();
    assert.equal(v.searchHits.length, Math.min(count, 50));
    assert.equal(v.searchHasMore, count > 50);
  }
});

test('clearing search invalidates an earlier pending response and busy state', async () => {
  const pending = deferred<unknown>();
  const v = setup({vaultSearch: () => pending.promise});
  v.searchQuery = 'old';
  const searching = v.runSearch();
  v.searchQuery = '';
  await v.runSearch();
  pending.resolve([{path: 'old.md'}]);
  await searching;
  assert.equal(v.searchHits.length, 0);
  assert.equal(v.searchedQuery, '');
  assert.equal(v.searching, false);
});

test('rename remaps Back/Forward history and Recent paths without pushing deleted path (#60)', async () => {
  const v = setup({ renameVaultPath: async () => ({ links_updated: 1 }) });
  v.dirty = false;
  v.notePath = 'dir/old.md';
  v.tabs = [{ kind: 'note', path: 'dir/old.md' }];
  v.backStack = ['intro.md', 'dir/sub/child.md'];
  v.forwardStack = ['dir/old.md', 'end.md'];
  v.recentPaths = ['dir/old.md', 'dir/sub/child.md', 'intro.md'];

  await v.rename('dir', 'moved');
  assert.equal(v.notePath, 'moved/old.md');
  assert.deepEqual(v.backStack, ['intro.md', 'moved/sub/child.md'], 'backStack remapped without pushing deleted path');
  assert.deepEqual(v.forwardStack, ['moved/old.md', 'end.md'], 'forwardStack remapped and preserved');
  assert.deepEqual(v.recentPaths, ['moved/old.md', 'moved/sub/child.md', 'intro.md'], 'recentPaths remapped');
});

test('trash skips removed paths in both directions and persists only surviving recents', async () => {
  const v = setup({ deleteVaultNote: async (_ws: string, _id: number, path: string) => {
    if (path === 'keep.md') throw new Error('Unable to move');
  } });
  v.dirty = false;
  v.backStack = ['intro.md', 'dir/page.md', 'intro.md', 'a.md', 'old.md'];
  v.forwardStack = ['dir2/other.md', 'dir/sub/child.md'];
  v.recentPaths = ['old.md', 'dir/sub/child.md', 'keep.md', 'dir2/other.md'];

  await v.trash('old.md');
  assert.deepEqual(v.recentPaths, ['dir/sub/child.md', 'keep.md', 'dir2/other.md']);
  await v.trashMany(['dir', 'keep.md']);
  assert.deepEqual([...v.backStack], ['intro.md']);
  assert.deepEqual([...v.forwardStack], ['dir2/other.md']);
  assert.deepEqual(v.recentPaths, ['keep.md', 'dir2/other.md']);
  assert.equal(stored.filter(([key]) => key === 'otto_vault_recents:1').at(-1)?.[1], JSON.stringify(v.recentPaths));
  await v.navigateBack();
  assert.equal(v.notePath, 'intro.md');
});

test('trashing the active tab skips the newly selected note in Back and Forward', async () => {
  const v = setup({ deleteVaultNote: async () => {} });
  v.dirty = false;
  await v.open('b.md', { newTab: true });
  await v.open('a.md');
  await v.navigateBack();
  assert.equal(v.notePath, 'b.md');
  await v.trash('b.md');
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.canGoBack, false);
  assert.equal(v.canGoForward, false);
});

test('a slow disk reload cannot discard edits typed after confirming', async () => {
  const disk = deferred<unknown>(), read = deferred<void>();
  const v = setup({vaultNote: () => { read.resolve(); return disk.promise; }}, async () => true);
  v.conflict = true;
  const pending = v.conflictReload();
  await read.promise;
  v.onDraftChange('newer edit');
  disk.resolve(note('a.md', 'external'));
  await pending;
  v.flushDraft();
  assert.equal(v.draft, 'newer edit');
  assert.equal(v.conflict, true);
  assert.equal(v.dirty, true);
  assert.equal(JSON.parse(stored.at(-1)![1]).content, 'newer edit');
});

test('a slow disk reload cannot replace the result of Keep my edits', async () => {
  const disk = deferred<unknown>(), read = deferred<void>();
  const v = setup({vaultNote: () => { read.resolve(); return disk.promise; }}, async () => true);
  v.conflict = true;
  const pending = v.conflictReload();
  await read.promise;
  await v.conflictOverwrite();
  disk.resolve(note('a.md', 'external'));
  await pending;
  assert.equal(v.draft, 'local edit');
  assert.equal(v.note.raw, 'local edit');
  assert.equal(v.dirty, false);
});

test('a confirmed conflict reload still replaces the unchanged draft and clears recovery', async () => {
  const v = setup({}, async () => true);
  v.conflict = true;
  await v.conflictReload();
  assert.equal(v.draft, 'disk-a.md');
  assert.equal(v.conflict, false);
  assert.equal(v.dirty, false);
  assert.deepEqual(stored.at(-1), ['otto_vault_draft:1:a.md', 'null']);
});

test('saving body edits before closing still asks about unapplied properties', async (t) => {
  let prompts = 0;
  const v = setup({}, async () => { prompts++; return false; });
  vaultNavigation.setPropertyDraft(1, 'a.md', {base: v.draft, initialValues: {}, values: {title: 'Unapplied'}});
  t.after(() => vaultNavigation.clearPropertyDraft(1, 'a.md'));
  await v.closeTab(0);
  assert.equal(v.dirty, false);
  assert.equal(prompts, 1);
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.tabs.length, 1);
  assert.equal(vaultNavigation.hasDirtyPropertyDraft(1, 'a.md'), true);
});

test('a delayed read of a note in a removed folder cannot put it back in Recent or tabs', async () => {
  const disk = deferred<unknown>(), read = deferred<void>();
  const v = setup({vaultNote: () => { read.resolve(); return disk.promise; }, deleteVaultNote: async () => {}});
  v.dirty = false;
  const pending = v.open('dir/b.md');
  await read.promise;
  await v.trash('dir');
  disk.resolve(note('dir/b.md'));
  await pending;
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.tabs[0].path, 'a.md');
  assert.equal(v.recentPaths.includes('dir/b.md'), false);
});

test('unregistering the selected vault inside the list cache window selects a surviving vault', async () => {
  const v = setup({listVaults: async () => [{id: 2}], deleteVault: async () => {}});
  v.vaults = [{id: 1}, {id: 2}]; v.roots = [{}]; v.dirty = false;
  v.lastLoadedWs = 'ws'; v.lastLoadedAt = Date.now();
  await v.unregister(1);
  assert.equal(v.current.id, 2);
  assert.equal(v.notePath, null);
});

test('a late vault list cannot overwrite the latest selection or load error', async () => {
  const stale = deferred<unknown>();
  let calls = 0;
  const v = setup({listVaults: () => ++calls === 1 ? stale.promise : Promise.resolve([{id: 2}])});
  v.dirty = false;
  const pending = v.load(true);
  await v.load(true);
  stale.resolve([{id: 1}]);
  await pending;
  assert.equal(v.current.id, 2);
  assert.equal(v.vaults[0].id, 2);
});

test('a note read that loses to a file tab cannot take back the editor', async () => {
  const disk = deferred<unknown>(), read = deferred<void>();
  const v = setup({vaultNote: () => { read.resolve(); return disk.promise; }});
  v.tabs.push({kind: 'note', path: 'b.md'}, {kind: 'file', path: 'file.txt'});
  v.dirty = false;
  const pending = v.activateTab(1);
  await read.promise;
  await v.activateTab(2);
  disk.resolve(note('b.md'));
  await pending;
  assert.equal(v.activeTab, 2);
  assert.equal(v.centerMode, 'file');
  assert.equal(v.filePath, 'file.txt');
});

test('a slow file tab read cannot select its tab after a newer note opens', async () => {
  const file = deferred<Response>(), read = deferred<void>();
  const v = setup({authedResponse: () => { read.resolve(); return file.promise; }});
  v.tabs.push({kind: 'file', path: 'file.txt'});
  v.dirty = false;
  const pending = v.activateTab(1);
  await read.promise;
  await v.open('b.md', {newTab: true});
  file.resolve(new Response('old contents'));
  await pending;
  assert.equal(v.tabs[v.activeTab].path, 'b.md');
  assert.equal(v.notePath, 'b.md');
});

for (const close of ['closeTab', 'closeOtherTabs', 'closeTabsToRight']) {
  test(close + ' retains the open tab when its replacement fails to load', async () => {
    const v = setup({vaultNote: async () => {throw new Error('offline');}});
    v.tabs.unshift({kind: 'note', path: 'b.md'});
    v.dirty = false; v.activeTab = 1;
    await v[close](close === 'closeTab' ? 1 : 0);
    assert.equal(v.noteOpenError.path, 'b.md');
    assert.equal(v.notePath, 'a.md');
    assert.equal(v.tabs[v.activeTab]?.path, 'a.md');
  });
}

test('a closed background tab cannot complete an earlier activation', async () => {
  const disk = deferred<unknown>(), read = deferred<void>();
  const v = setup({vaultNote: () => {read.resolve(); return disk.promise;}});
  v.tabs.push({kind: 'note', path: 'b.md'});
  v.dirty = false;
  const pending = v.activateTab(1);
  await read.promise;
  await v.closeTab(1);
  disk.resolve(note('b.md'));
  await pending;
  assert.equal(v.tabs.length, 1);
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.activeTab, 0);
});

test('a reopened file keeps its fresh text when an older request for that path arrives last', async () => {
  const file = deferred<Response>(), read = deferred<void>();
  let calls = 0;
  const v = setup({authedResponse: () => {
    if (++calls > 1) return Promise.resolve(new Response('latest'));
    read.resolve();
    return file.promise;
  }});
  v.dirty = false;
  const pending = v.openFile('readme.txt');
  await read.promise;
  await v.open('b.md');
  await v.openFile('readme.txt');
  file.resolve(new Response('stale'));
  await pending;
  assert.equal(v.fileText, 'latest');
});

test('successful close activates the surviving tab and persists its new index', async () => {
  const v = setup();
  await v.open('b.md', {newTab: true});
  await v.open('c.md', {newTab: true});
  await v.closeTab(1);
  assert.equal(v.activeTab, 1);
  assert.equal(v.tabs[v.activeTab].path, 'c.md');
  await v.closeTabsToRight(0);
  assert.equal(v.notePath, 'a.md');
  assert.equal(v.activeTab, 0);
  assert.equal(v.tabs.length, 1);
  const saved = JSON.parse(stored.filter(([k]) => k === 'otto_vault_tabs:1').at(-1)![1]);
  assert.deepEqual(saved.tabs, [{kind: 'note', path: 'a.md'}]);
  assert.equal(saved.active, 0);
});

test('a note read delayed across a folder move cannot reopen an obsolete path', async () => {
  const read = deferred<unknown>();
  const v = setup({renameVaultPath: async () => ({links_updated: 0}), vaultNote: () => read.promise});
  v.dirty = false;
  const opening = v.open('old/b.md');
  await Promise.resolve();
  await v.rename('old','moved');
  read.resolve(note('old/b.md')); await opening;
  assert.notEqual(v.notePath,'old/b.md');
  assert.equal(v.tabs.some((t:any) => t.path === 'old/b.md'),false);
});

test('renaming a background note keeps the active file and its tab', async () => {
  const v = setup({renameVaultPath: async () => ({links_updated: 0})});
  v.dirty = false; v.centerMode = 'note';
  await v.openFile('readme.txt');
  await v.rename('a.md','b.md');
  assert.equal(v.centerMode, 'file');
  assert.equal(v.tabs[v.activeTab].path, 'readme.txt');
  assert.equal(v.filePath,'readme.txt');
  assert.notEqual(v.notePath,'a.md');
});

test('a failed read after a successful rename never sends edits to the old path', async () => {
  const writes: string[] = [];
  const v = setup({renameVaultPath: async () => ({links_updated: 0}), vaultNote: async () => { throw new Error('offline'); },
    writeVaultNote: async (_: string, _id:number, body:{path:string}) => { writes.push(body.path); return note(body.path).meta; },
  });
  v.dirty = false; v.centerMode = 'note';
  await v.rename('a.md','b.md');
  assert.equal(v.noteOpenError.path,'b.md');
  assert.equal(v.notePath,'b.md');
  v.onDraftChange('more edits'); await v.saveNow();
  assert.deepEqual(writes,['b.md']);
});

// -- an open file that changes on disk (live updates, B/V1) -------------------
/** A daemon file: its text, the ETag that names it, and what was asked of it. */
function servedFile(text: string) {
  const f = {
    text, tag: '"1"', reads: 0, down: false,
    status: { generation: 'g1', scan_state: 'idle', last_scan_at: 'x', notes: 1, links: 0, attachments: 1 },
    set(next: string) { f.text = next; f.tag = `"${Number(f.tag.slice(1, -1)) + 1}"`; f.bump(); },
    bump() { f.status = { ...f.status, generation: f.status.generation + '+' }; },
    authedResponse: async () => {
      f.reads += 1;
      if (f.down) throw new Error('offline');
      return new Response(f.text, { headers: { etag: f.tag } });
    },
    vaultStatus: async () => f.status,
  };
  return f;
}
async function openServed(f: ReturnType<typeof servedFile>, path = 'page.json') {
  const v = setup({ authedResponse: f.authedResponse, vaultStatus: f.vaultStatus });
  v.dirty = false;
  await v.refreshStatus();
  await v.openFile(path);
  return v;
}

test('an open file follows the disk without a loading state', async () => {
  const f = servedFile('one');
  const v = await openServed(f);
  assert.equal(v.fileText, 'one');
  f.set('two');
  await v.refreshStatus();
  let loading = false;
  const refresh = v.refreshOpenFile();
  loading ||= v.fileLoading; assert.equal(v.fileText, 'one', 'the old text stays up until the new one is here');
  await refresh;
  assert.equal(loading, false);
  assert.equal(v.fileText, 'two');
  assert.equal(v.fileSize, 3);
});

test('an open HTML page or PDF stays as it is when it changes; the new version waits for the reader', async () => {
  const f = servedFile('one');
  const v = await openServed(f, 'page.html');
  const refresh = async () => { await v.refreshStatus(); await v.refreshOpenFile(); };
  assert.equal(v.fileUpdate, null);
  f.set('two'); await refresh();
  assert.equal(v.fileText, 'one', 'new text would reload the frame and lose the place in it');
  assert.equal(v.fileUpdate.text, 'two');
  f.bump(); await refresh();
  assert.equal(v.fileUpdate.text, 'two', 'nothing new: it keeps waiting');
  f.set('three'); await refresh();
  v.showFileUpdate();
  assert.deepEqual([v.fileText, v.fileSize, v.fileUpdate], ['three', 5, null]);
  f.bump(); await refresh();
  assert.equal(v.fileUpdate, null, 'the version just shown is not news');
  f.set('four'); await refresh();
  f.text = 'three'; f.tag = '"3"'; f.bump(); await refresh();
  assert.equal(v.fileUpdate, null, 'changed back: nothing to reload');
  f.set('five'); await refresh();
  await v.openFile('other.html');
  assert.equal(v.fileUpdate, null);
});

test('a waiting PDF is released when a newer one replaces it or the file is closed', async () => {
  const made: string[] = [], revoked: string[] = [];
  const real = { create: URL.createObjectURL, revoke: URL.revokeObjectURL };
  URL.createObjectURL = () => { made.push(`blob:${made.length + 1}`); return made.at(-1)!; };
  URL.revokeObjectURL = (u: string) => { revoked.push(u); };
  try {
    const f = servedFile('one');
    const v = await openServed(f, 'doc.pdf');
    const refresh = async () => { await v.refreshStatus(); await v.refreshOpenFile(); };
    f.set('two'); await refresh();
    assert.equal(v.fileBlobUrl, 'blob:1');
    f.set('three'); await refresh();
    assert.deepEqual(revoked, ['blob:2']);
    v.showFileUpdate();
    assert.equal(v.fileBlobUrl, 'blob:3');
    assert.deepEqual(revoked, ['blob:2', 'blob:1']);
    f.set('four'); await refresh();
    await v.openFile('other.json');
    assert.deepEqual(revoked.slice(2).sort(), ['blob:3', 'blob:4']);
  } finally { URL.createObjectURL = real.create; URL.revokeObjectURL = real.revoke; }
});

test('a vault change elsewhere reads the open file once and keeps the same text', async () => {
  const f = servedFile('one');
  const v = await openServed(f);
  await v.refreshOpenFile();
  assert.equal(f.reads, 1, 'nothing moved: no read');
  f.bump();
  await v.refreshStatus();
  await v.refreshOpenFile(); await v.refreshOpenFile();
  assert.equal(f.reads, 2);
  assert.equal(v.fileText, 'one');
});

test('a failed background read keeps the file and the next tick catches up', async () => {
  const f = servedFile('one');
  const v = await openServed(f);
  f.set('two'); f.down = true;
  await v.refreshStatus(); await v.refreshOpenFile();
  assert.equal(v.fileText, 'one'); assert.equal(v.fileError, '');
  f.down = false;
  await v.refreshStatus(); await v.refreshOpenFile();
  assert.equal(v.fileText, 'two');
});

test('a background read that loses to another file changes nothing', async () => {
  const f = servedFile('one');
  const v = await openServed(f);
  const slow = deferred<Response>();
  f.set('two'); await v.refreshStatus();
  const real = f.authedResponse;
  let first = true;
  const v2 = setup({ authedResponse: () => { if (first) { first = false; return real(); } return slow.promise; }, vaultStatus: f.vaultStatus });
  v2.dirty = false;
  await v2.refreshStatus(); await v2.openFile('a.html');
  f.bump(); await v2.refreshStatus();
  const late = v2.refreshOpenFile();
  await v2.open('b.md');
  slow.resolve(new Response('late', { headers: { etag: '"9"' } }));
  await late;
  assert.equal(v2.filePath, null);
  assert.equal(v2.fileText, null);
});
