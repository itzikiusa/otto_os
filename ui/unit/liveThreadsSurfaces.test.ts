// The Threads panels that follow the outside world, run with real reactivity:
// what is shown is not lost by a tab switch, a failed read or a file being
// written, and an HTML or PDF page is never pulled from under its reader.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mountScript } from './componentScript.ts';
import { componentFunctions } from './componentFunctions.ts';
import { svelteClient } from './runesHarness.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { previewKindForPath, filePreviewKind } from '../src/lib/components/filePreviewKind.ts';

const src = (p: string) => new URL(`../src/${p}`, import.meta.url);
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
const signal = () => new AbortController().signal;
type Poll = { run: (s: AbortSignal) => Promise<unknown>; opts: { ms: number; immediate?: boolean }; stopped: boolean };
/** The page poller, ticked by hand. */
function polling() {
  const polls: Poll[] = [];
  return {
    polls,
    live: () => polls.filter((p) => !p.stopped).at(-1)!,
    imports: {
      '../../lib/pageActive.svelte': { usePageActive: () => () => true },
      '../../lib/pagePoll.svelte': {
        pagePollWhileVisible: (run: Poll['run'], opts: Poll['opts']) => {
          const p: Poll = { run, opts, stopped: false };
          polls.push(p);
          return { stop: () => { p.stopped = true; } };
        },
      },
    },
  };
}

// ---- the pull request tab ----------------------------------------------------

const repo = { id: 'r1', provider: 'github', git_account_id: 'acc', name: 'Harbor' };
const open = { number: 7, title: 'Fix', state: 'open', source_branch: 'feat', target_branch: 'main', author: 'a', url: 'u', updated_at: 't', comments: [] };

async function prSurface() {
  const c = await svelteClient();
  const cached = c.state<Record<string, unknown> | null>(open);
  const gets: string[] = [];
  const lists: string[] = [];
  let answer: Record<string, unknown> = open;
  const page = polling();
  const ui = await mountScript(src('modules/threads/ThreadPrSurface.svelte'), {
    expose: ['pr', 'detail', 'loading', 'lookupLoading'],
    props: { repo, branch: 'feat', threadId: 't1', visible: true, oncontext: () => {} },
    imports: {
      ...page.imports,
      '../../lib/api/client': { api: { get: async (p: string) => { gets.push(p); return answer; } }, isAbortError: () => false },
      '../../lib/api/git': { gitApi: { prs: { list: async (id: string) => { lists.push(id); return { items: [], has_more: false }; } } } },
      '../../lib/loadError': { loadErrorText: String },
      './runtime/composerContext': { reviewCommentContext: () => ({}) },
      '../../lib/external': { openExternal: () => {} },
      '../../lib/router.svelte': { router: { go: () => {} } },
      '../../lib/stores/now.svelte': { rel: String },
      '../../lib/stores/branchPrs.svelte': { branchPrs: {
        prFor: () => c.get(cached), needsAccount: () => false, forget: () => {}, refresh: async () => {},
        put: (_r: unknown, _b: unknown, pr: { state: string }) => c.set(cached, pr.state === 'open' ? pr : null),
      } },
      './prRefresh': { FORGE_POLL_MS: 120_000 },
      './threadsHelpers': { forgeLabel: () => 'GitHub' },
    },
  });
  await settle();
  return { ...ui, gets, lists, page, answer: (a: Record<string, unknown>) => { answer = a; } };
}

test('switching to another tab and back keeps a merged pull request, without asking again', async () => {
  const s = await prSurface();
  assert.deepEqual(s.gets, ['/repos/r1/prs/7']);
  s.answer({ ...open, state: 'merged', comments: [{ id: 'c1' }] });
  await s.page.live().run(signal());
  await settle();
  const shown = s.probe();
  assert.equal(shown.pr.state, 'merged');
  assert.equal(shown.detail.comments.length, 1);
  const [asked, listed] = [s.gets.length, s.lists.length];
  s.setProps({ visible: false });
  await settle();
  s.setProps({ visible: true });
  // The repository list was read again meanwhile: the same repository, a new object.
  s.setProps({ repo: { ...repo } });
  const back = s.probe();
  assert.equal(back.pr?.state, 'merged');
  assert.equal(back.detail, shown.detail, 'the conversations on screen, not a new read');
  assert.equal(back.loading || back.lookupLoading, false);
  await settle();
  assert.deepEqual([s.gets.length, s.lists.length], [asked, listed]);
  // Another branch is another question.
  s.setProps({ branch: 'other' });
  assert.equal(s.probe().pr, null);
  s.stop();
});

test('the pull request tab asks at once when it comes back after a long time, and a new repository object does not restart the wait', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const s = await prSurface();
  assert.equal(s.page.live().opts.immediate, false);
  s.setProps({ repo: { ...repo } });
  assert.equal(s.page.polls.length, 1);
  s.setProps({ visible: false });
  assert.equal(s.page.polls[0].stopped, true);
  t.mock.timers.tick(30_000);
  s.setProps({ visible: true });
  assert.equal(s.page.live().opts.immediate, false, 'read half a minute ago');
  s.setProps({ visible: false });
  t.mock.timers.tick(120_000);
  s.setProps({ visible: true });
  assert.equal(s.page.live().opts.immediate, true);
  s.stop();
});

// ---- the pull request list ---------------------------------------------------

const pr = (number: number) => ({ number, title: `PR ${number}` });
const { rereadPages, MAX_REREAD_PAGES } = loadSource(src('modules/threads/prRefresh.ts'), {});
const numbers = (r: { items: { number: number }[] }) => [...r.items].map((p) => p.number);

test('a long list re-reads its first pages only and keeps the rest', async () => {
  const pages = MAX_REREAD_PAGES + 2;
  const shown = Array.from({ length: pages * 2 }, (_, i) => pr(100 - i)); // two to a page
  const forge = [pr(101), ...shown.filter((p) => p.number !== 99)]; // one opened, one merged
  const asked: number[] = [];
  const r = await rereadPages(async (n: number) => { asked.push(n); return { items: forge.slice((n - 1) * 2, n * 2), has_more: true }; },
    { items: shown, page: pages, has_more: false }, signal());
  assert.equal(asked.length, MAX_REREAD_PAGES);
  assert.deepEqual(numbers(r), forge.map((p) => p.number), 'the new one is in, the merged one is out, none is lost');
  assert.deepEqual([r.page, r.has_more], [pages, false], '"Load more" goes on from where it was');
});

test('leaving the list stops the reads between two pages', async () => {
  const ctl = new AbortController();
  const asked: number[] = [];
  const r = await rereadPages(async (n: number) => { asked.push(n); ctl.abort(); return { items: [pr(n)], has_more: true }; },
    { items: [pr(1), pr(2), pr(3)], page: 3, has_more: true }, ctl.signal);
  assert.deepEqual(asked, [1]);
  assert.equal(r, null);
});

test('the list hands its signal to the forge, and the same repository read again does not reload it', async () => {
  const page = polling();
  const calls: { page: number; signal?: AbortSignal }[] = [];
  const ui = await mountScript(src('modules/threads/ThreadPullRequests.svelte'), {
    expose: ['items', 'loading'],
    props: { repo },
    imports: {
      ...page.imports,
      '../../lib/eachKeys': {}, '../../lib/intlCache': { getCollator: () => new Intl.Collator() },
      '../../lib/api/client': { api: { get: async () => [] } },
      '../../lib/api/git': { gitApi: { prs: { list: async (_id: string, _state: string, n: number, _per: number, s?: AbortSignal) => {
        calls.push({ page: n, signal: s });
        return { items: [pr(calls.length)], has_more: false };
      } } } },
      '../../lib/contextmenu.svelte': {}, '../../lib/external': {}, '../../lib/loadError': { loadErrorText: String },
      '../../lib/router.svelte': {}, '../../lib/stores/now.svelte': {},
      './prRefresh': { FORGE_POLL_MS: 120_000, rereadPages }, './threadsHelpers': { forgeLabel: () => 'GitHub' },
    },
  });
  await settle();
  assert.deepEqual(numbers(ui.probe()), [1]);
  ui.setProps({ repo: { ...repo } });
  await settle();
  assert.equal(calls.length, 1);
  const ctl = new AbortController();
  await page.live().run(ctl.signal);
  assert.equal(calls[1].signal, ctl.signal);
  assert.deepEqual(numbers(ui.probe()), [2]);
  ctl.abort();
  await page.live().run(ctl.signal);
  assert.deepEqual(numbers(ui.probe()), [2], 'an answer after leaving is not used');
  ui.stop();
});

// ---- an open file --------------------------------------------------------------

async function fileTab(name: string, read: { content: string; version: string }) {
  const c = await svelteClient();
  const tab = { path: `/w/${name}`, pinned: true };
  const other = { path: '/w/other.txt', pinned: true };
  const state = c.state({ tabs: [tab, other], activeFilePath: tab.path });
  const page = polling();
  const disk = { ...read, stat: null as Error | null, raw: null as Error | null };
  const asked: string[] = [];
  const g = globalThis as any;
  const doc = g.document;
  const data = () => ({ path: tab.path, content: disk.content, version: disk.version, language: null, truncated: false });
  const ui = await mountScript(src('modules/threads/ThreadFileTabs.svelte'), {
    expose: ['fileRead', 'media', 'changed', 'showChanged', 'rawMediaSrc', 'fileError'],
    props: { rootPath: '/w', wsKey: 'k', visible: true, oncontext: () => true },
    imports: {
      ...page.imports,
      '../../lib/announce.svelte': {}, '../../lib/clipboard': {}, '../../lib/contextmenu.svelte': {},
      '../../lib/api/client': {
        api: { get: async (p: string) => {
          asked.push(p.split('?')[0]);
          if (p.startsWith('/fs/stat')) { if (disk.stat) throw disk.stat; return { version: disk.version }; }
          return data();
        } },
        authedBlobUrl: async (p: string) => { asked.push(p); if (disk.raw) throw disk.raw; return 'blob:x'; },
        isAbortError: () => false,
      },
      '../../lib/lazy-component.svelte': { lazyComponent: () => ({}) },
      '../../lib/loadError': { loadErrorText: String }, '../../lib/router.svelte': {},
      '../../lib/stores/codeWrap.svelte': {}, '../../lib/stores/auth.svelte': {}, '../../lib/toast.svelte': {},
      './fileReading': { fileTabLabels: (tabs: { path: string }[]) => tabs.map((t) => t.path) },
      './runtime/composerContext': {},
      './threadsHelpers': { previewKindForPath, baseName: String, relToRoot: String },
      './threadsStore.svelte': { threads: { inspectorVisible: true, inspectorCompact: false, fileState: () => c.get(state) } },
    },
  });
  await settle();
  g.document = { getSelection: () => null };
  return {
    ...ui, disk, asked, page,
    write: (content: string, version: string) => { disk.content = content; disk.version = version; },
    tick: async () => { await page.live().run(signal()); await settle(); },
    toSource: () => { c.set(state, { tabs: [{ ...tab, source: true }, other], activeFilePath: tab.path } as never); c.flushSync(); },
    stop: () => { ui.stop(); g.document = doc; },
  };
}

test('an open text file follows the disk in the same reader, and keeps what was read when it cannot be asked', async () => {
  const f = await fileTab('notes.txt', { content: 'one', version: 'v1' });
  const first = f.probe().fileRead;
  assert.equal(first.data.content, 'one');
  f.asked.length = 0;
  await f.tick();
  assert.deepEqual(f.asked, ['/fs/stat'], 'unchanged: not read again');
  f.write('two', 'v2');
  await f.tick();
  assert.equal(f.probe().fileRead.data.content, 'two');
  assert.equal(f.probe().fileRead.reader, first.reader, 'scroll and selection live in the reader');
  assert.ok(!f.probe().changed);
  f.disk.stat = new Error('gone');
  await assert.rejects(f.page.live().run(signal()));
  assert.equal(f.probe().fileRead.data.content, 'two');
  assert.equal(f.probe().fileError, null);
  f.stop();
});

test('an open HTML preview stays as it is and offers to reload', async () => {
  const f = await fileTab('mock.html', { content: '<p>one', version: 'v1' });
  const first = f.probe().fileRead;
  // Written again with the same content: nothing to say.
  f.write('<p>one', 'v2');
  await f.tick();
  assert.equal(f.probe().changed, false);
  f.asked.length = 0;
  await f.tick();
  assert.deepEqual(f.asked, ['/fs/stat'], 'that version is known now');
  f.write('<p>two', 'v3');
  await f.tick();
  assert.equal(f.probe().fileRead.data.content, '<p>one', 'the page is not pulled away');
  assert.equal(f.probe().changed, true);
  f.asked.length = 0;
  await f.tick();
  assert.deepEqual(f.asked, ['/fs/stat'], 'one read for one change');
  f.write('<p>three', 'v4');
  await f.tick();
  f.probe().showChanged();
  assert.equal(f.probe().fileRead.data.content, '<p>three', 'the newest, on the click');
  assert.equal(f.probe().fileRead.reader, first.reader);
  assert.equal(f.probe().changed, false);
  f.stop();
});

test('an open PDF stays as it is and offers to reload', async () => {
  const f = await fileTab('paper.pdf', { content: '', version: 'v1' });
  await f.tick();
  const { media } = f.probe();
  assert.equal(media.version, 'v1');
  f.write('', 'v2');
  await f.tick();
  assert.equal(f.probe().media.revision, media.revision);
  assert.equal(f.probe().changed, true);
  f.write('', 'v1');
  await f.tick();
  assert.equal(f.probe().changed, false, 'put back as it was: nothing to reload');
  f.write('', 'v2');
  await f.tick();
  assert.equal(f.probe().changed, true);
  f.disk.stat = new Error('busy');
  await assert.rejects(f.page.live().run(signal()));
  assert.equal(f.probe().changed, true, 'a check that failed takes nothing back');
  f.disk.stat = null;
  f.probe().showChanged();
  assert.notEqual(f.probe().media.revision, media.revision);
  assert.equal(f.probe().changed, false);
  await f.probe().rawMediaSrc('/w/paper.pdf');
  assert.match(f.asked.at(-1)!, /v=v2/);
  f.stop();
});

test('an image that could not be fetched again is tried at the next look', async () => {
  const f = await fileTab('shot.png', { content: '', version: 'v1' });
  await f.tick();
  await f.probe().rawMediaSrc('/w/shot.png');
  f.write('', 'v2');
  await f.tick();
  const { revision } = f.probe().media;
  assert.ok(!f.probe().changed, 'an image is replaced in place');
  f.disk.raw = new Error('busy');
  await assert.rejects(f.probe().rawMediaSrc('/w/shot.png'));
  assert.equal(await f.page.live().run(signal()), false, 'false makes the poller wait longer');
  const again = f.probe().media.revision;
  assert.notEqual(again, revision, 'the preview fetches once more');
  await assert.rejects(f.probe().rawMediaSrc('/w/shot.png'));
  await f.tick();
  assert.notEqual(f.probe().media.revision, again);
  assert.equal(f.probe().media.revision.length, again.length, 'the mark does not grow with every try');
  f.disk.raw = null;
  await f.probe().rawMediaSrc('/w/shot.png');
  const done = f.probe().media.revision;
  await f.tick();
  assert.equal(f.probe().media.revision, done);
  assert.notEqual(await f.page.live().run(signal()), false);
  f.stop();
});

test('an HTML file read as source follows the disk', async () => {
  const f = await fileTab('mock.html', { content: '<p>one', version: 'v1' });
  f.toSource();
  await settle();
  f.write('<p>two', 'v2');
  await f.tick();
  assert.equal(f.probe().fileRead.data.content, '<p>two');
  assert.ok(!f.probe().changed);
  f.stop();
});

test('new bytes replace an image without a loading state, and a failed fetch keeps the old ones', async (t) => {
  const revoked: string[] = [];
  t.mock.method(URL, 'revokeObjectURL', (u: string) => { revoked.push(u); });
  const gets: ReturnType<typeof deferred<string>>[] = [];
  const ui = await mountScript(src('lib/components/FilePreview.svelte'), {
    expose: ['media'],
    props: { path: '/w/a.png', kind: undefined, text: '', root: null, mediaRevision: 'v1', mediaUrl: () => { const d = deferred<string>(); gets.push(d); return d.promise; }, mediaUnavailable: '', onOpenLink: null, headingOrdinal: null, htmlControls: false },
    imports: {
      './filePreviewKind': { filePreviewKind, PREVIEW_LARGE_JSON_CHARS: 1 }, '../loadError': { loadErrorText: String },
      '../render/previewText': {},
    },
  });
  assert.equal(ui.probe().media.loading, true);
  await settle();
  gets[0].resolve('blob:1');
  await settle();
  assert.equal(ui.probe().media.url, 'blob:1');
  ui.setProps({ mediaRevision: 'v2' });
  await settle();
  assert.deepEqual({ ...ui.probe().media }, { url: 'blob:1', error: null, loading: false });
  gets[1].reject(new Error('busy'));
  await settle();
  assert.deepEqual({ ...ui.probe().media }, { url: 'blob:1', error: null, loading: false });
  assert.deepEqual(revoked, []);
  ui.setProps({ mediaRevision: 'v2+' });
  await settle();
  gets[2].resolve('blob:2');
  await settle();
  assert.equal(ui.probe().media.url, 'blob:2');
  assert.deepEqual(revoked, ['blob:1']);
  ui.stop();
});

test('the same file in a new props object is not fetched again', async (t) => {
  t.mock.method(URL, 'revokeObjectURL', () => {});
  let fetched = 0;
  const props = { path: '/w/a.png', kind: undefined, text: '', root: null, mediaRevision: 'v1', mediaUrl: async () => `blob:${++fetched}`, mediaUnavailable: '', onOpenLink: null, headingOrdinal: null, htmlControls: false };
  const ui = await mountScript(src('lib/components/FilePreview.svelte'), {
    expose: ['media'], props,
    imports: {
      './filePreviewKind': { filePreviewKind, PREVIEW_LARGE_JSON_CHARS: 1 }, '../loadError': { loadErrorText: String },
      '../render/previewText': {},
    },
  });
  await settle();
  ui.setProps({ ...props }); // the inspector switched tabs and back
  await settle();
  assert.equal(fetched, 1);
  assert.equal(ui.probe().media.url, 'blob:1');
  ui.setProps({ mediaRevision: 'v2' });
  await settle();
  assert.equal(fetched, 2);
  ui.stop();
});

// ---- the Share dialog ------------------------------------------------------------

test('a share made elsewhere while the dialog loads is in the list', async () => {
  const gets: { reply: ReturnType<typeof deferred<any>>; signal: AbortSignal }[] = [];
  const s = componentFunctions(src('modules/agents/ShareModal.svelte'), ['loadShares'], {
    sessionId: 's', shares: [], sharesLoading: false, sharesError: null, revokedIds: new Set<string>(), mintedShareId: null,
    destroyed: false, sharesAbort: null, AbortController, loadErrorText: String, removeShare: () => {},
    api: { get: (_p: string, signal: AbortSignal) => { const reply = deferred<any>(); gets.push({ reply, signal }); return reply.promise; } },
  });
  const first = s.loadShares();
  void s.loadShares();
  assert.equal(gets.length, 1, 'a second plain load still waits for the first');
  const cue = s.loadShares(true);
  assert.equal(gets.length, 2);
  assert.equal(gets[0].signal.aborted, true, 'the read that began too early is given up');
  assert.equal(s.sharesLoading, true);
  gets[0].reply.resolve({ shares: [] });
  await first;
  assert.equal(s.sharesLoading, true, 'still loading: the list is not here yet');
  gets[1].reply.resolve({ shares: [{ id: 'phone' }] });
  await cue;
  assert.deepEqual([...s.shares].map((x: { id: string }) => x.id), ['phone']);
  assert.equal(s.sharesLoading, false);
  // The same, failing: the dialog says so instead of loading for ever.
  s.shares = [];
  void s.loadShares();
  const failing = s.loadShares(true);
  gets[3].reply.reject(new Error('down'));
  await failing;
  assert.match(s.sharesError, /down/);
  assert.equal(s.sharesLoading, false);
});
