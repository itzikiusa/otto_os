import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { loadErrorText } from '../src/lib/loadError.ts';

function fixture(overrides: Record<string, unknown> = {}) {
  const pageReads: string[] = [];
  const writes: { id: string; url?: string; title?: string }[] = [];
  const api = {
    listTabs: async (ws: string) => [{ id: `${ws}-existing`, url: `https://${ws}.test`, mode: 'reader' }],
    listAnnotations: async () => [],
    getPage: async (_ws: string, url: string) => { pageReads.push(url); return { url, title: url, markdown: '' }; },
    navigateTab: async (id: string, patch: Record<string, string>) => {
      writes.push({ id, ...patch }); return { id, url: 'https://created.test', ...patch };
    },
    ...overrides,
  };
  const { browser } = loadSource(new URL('../src/lib/stores/browser.svelte.ts', import.meta.url), {
    '../loadError': { loadErrorText }, '../api/browser': api, '../nativeBrowser': { nativeBrowserAvailable: false },
    './browserLive.svelte': { browserLive: {} }, '../lazyModule': { announceModule() {} }, '../id': { newId: () => 'id' }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_page: string, fallback: string) => fallback } },
  });
  return { browser, pageReads, writes };
}

for (const method of ['openTab', 'openLiveTab']) {
  for (const returnToOrigin of [false, true]) {
    test(`${method} completion cannot enter a ${returnToOrigin ? 'new visit to the original' : 'different'} workspace`, async () => {
      const created = deferred<unknown>();
      const { browser, pageReads } = fixture({ createTab: () => created.promise });
      await browser.loadTabs('A');
      const pending = browser[method]('https://created.test');
      await browser.loadTabs('B');
      if (returnToOrigin) await browser.loadTabs('A');
      const readsBeforeCompletion = pageReads.length;
      const selected = browser.activeId;
      created.resolve({ id: 'A-created', url: 'https://created.test', mode: 'reader' });
      await pending;
      assert.equal(browser.activeId, selected, 'a stale creation must not steal current selection');
      assert.equal(browser.tabs.some((tab: { id: string }) => tab.id === 'A-created'), false);
      assert.equal(pageReads.length, readsBeforeCompletion, 'stale creation must not fetch its URL into the current workspace');
    });
  }
}

test('an address opened while the first list of tabs is read is the one selected', async () => {
  const listed = deferred<unknown>(), created = deferred<unknown>();
  const { browser } = fixture({ listTabs: () => listed.promise, createTab: () => created.promise });
  const loading = browser.loadTabs('A');
  const pending = browser.openLiveTab('https://created.test');
  listed.resolve([]);
  await loading;
  created.resolve({ id: 'new', url: 'https://created.test', mode: 'reader' });
  await pending;
  assert.equal(browser.activeId, 'new');
});

test('reader navigation never persists a title obtained from another active tab', async () => {
  const a = deferred<unknown>();
  const { browser, writes } = fixture({
    getPage: (_ws: string, url: string) => url.includes('a-new') ? a.promise : Promise.resolve({ url, title: 'Title B' }),
  });
  await browser.loadTabs('A');
  browser.tabs.push({ id: 'B-tab', url: 'https://b.test', mode: 'reader' });
  const pending = browser.navigate('https://a-new.test');
  browser.select('B-tab');
  // Await a real B reader refresh, rather than assuming a number of microtasks
  // for select()'s fire-and-forget request and its Promise.all continuation.
  await browser.loadPage('https://b.test');
  assert.equal(browser.page.title, 'Title B');
  a.resolve({ url: 'https://a-new.test', title: 'Title A' });
  await pending;
  for (const write of writes.filter((write) => write.id === 'A-existing')) {
    assert.equal(write.title, 'Title A', 'A may never adopt B reader metadata');
  }
  assert.equal(browser.page.title, 'Title B');
});

test('older reader navigation completing last cannot replace a newer URL', async () => {
  const old = deferred<unknown>();
  const { browser, writes } = fixture({
    getPage: (_ws: string, url: string) => url.includes('old') ? old.promise : Promise.resolve({ url, title: 'New title' }),
  });
  await browser.loadTabs('A');
  const first = browser.navigate('https://old.test');
  await browser.navigate('https://new.test');
  old.resolve({ url: 'https://old.test', title: 'Old title' });
  await first;
  assert.equal(browser.activeTab.url, 'https://new.test');
  assert.equal(browser.page.title, 'New title');
  assert.equal(writes.at(-1)?.url, 'https://new.test', 'the superseded request must not persist last');
});

test('overlapping live navigations persist the newest URL even when the first write is slow', async () => {
  const firstWrite = deferred<void>();
  let savedUrl = '';
  const { browser } = fixture({ navigateTab: async (id: string, patch: { url: string; title: string }) => {
    if (patch.url === 'https://old.test') await firstWrite.promise;
    savedUrl = patch.url;
    return { id, mode: 'live', ...patch };
  } });
  await browser.loadTabs('A'); browser.tabs[0].mode = 'live';
  const old = browser.navigate('https://old.test');
  // Let the first transport start before submitting the next navigation.
  await Promise.resolve();
  const newer = browser.navigate('https://new.test');
  await Promise.resolve();
  firstWrite.resolve();
  await Promise.all([old, newer]);
  assert.equal(savedUrl, 'https://new.test', 'response ownership alone does not protect persisted state');
  assert.equal(browser.activeTab.url, 'https://new.test');
});

for (const outcome of ['success', 'failure']) {
  test(`closing the last active tab invalidates a late reader ${outcome} before close completes`, async () => {
    const page = deferred<unknown>();
    const closing = deferred<void>();
    const { browser, writes } = fixture({ getPage: () => page.promise, closeTab: () => closing.promise,
      listAnnotations: async () => [{ id: 'closed-mark' }] });
    await browser.loadTabs('A');
    const reading = browser.navigate('https://closed.test');
    const close = browser.closeTab(browser.activeId);
    if (outcome === 'success') page.resolve({ title: 'Closed content', markdown: 'Closed body' });
    else page.reject(new Error('Closed page failure'));
    await reading;
    const duringClose = { page: browser.page, error: browser.pageError, loading: browser.loadingPage, annotations: browser.annotations.length };
    closing.resolve(); await close;
    assert.equal(duringClose.page, null, 'invalidation must happen before the close HTTP response');
    assert.equal(duringClose.error, '');
    assert.equal(duringClose.loading, false);
    assert.equal(duringClose.annotations, 0);
    assert.equal(browser.activeId, null);
    assert.equal(browser.page, null);
    assert.equal(browser.pageError, '');
    assert.equal(browser.loadingPage, false);
    assert.equal(browser.annotations.length, 0);
    assert.equal(writes.length, 0, 'navigation must not patch the closing tab');
  });
}

test('closing a background tab leaves the active reader request valid', async () => {
  const page = deferred<unknown>();
  const { browser } = fixture({ getPage: () => page.promise, closeTab: async () => {},
    listAnnotations: async () => [{ id: 'active-mark' }] });
  await browser.loadTabs('A');
  browser.tabs.push({ id: 'background', url: 'https://background.test', mode: 'reader' });
  const reading = browser.navigate('https://active.test');
  await browser.closeTab('background');
  page.resolve({ title: 'Active content', markdown: 'Active body' }); await reading;
  assert.equal(browser.activeId, 'A-existing');
  assert.equal(browser.page.markdown, 'Active body');
  assert.equal(browser.annotations[0].id, 'active-mark');
  assert.equal(browser.loadingPage, false);
});

test('failed active close restores the previous readable content and selection', async () => {
  const { browser } = fixture({ closeTab: async () => { throw new Error('Close unavailable'); } });
  await browser.loadTabs('A');
  browser.page = { title: 'Original page', markdown: 'Keep this body' };
  browser.annotations = [{ id: 'original-mark' }];
  await assert.rejects(browser.closeTab('A-existing'), /Close unavailable/);
  assert.equal(browser.activeId, 'A-existing');
  assert.equal(browser.page.markdown, 'Keep this body');
  assert.equal(browser.annotations[0].id, 'original-mark');
  assert.equal(browser.tabs.length, 1);
});

test('opening a live tab in flight respects a newer tab selection', async () => {
  const created = deferred<unknown>();
  const { browser } = fixture({ createTab: () => created.promise });
  await browser.loadTabs('A');
  browser.tabs.push({ id: 'second', url: 'https://second.test', mode: 'reader' });
  const opening = browser.openLiveTab('https://created.test');
  browser.select('second');
  await browser.loadPage('https://second.test');
  created.resolve({ id: 'created', url: 'https://created.test', mode: 'reader' });
  await opening;
  assert.equal(browser.tabs.at(-1).mode, 'live');
  assert.equal(browser.activeId, 'second');
  assert.equal(browser.page.url, 'https://second.test');
});

test('a slow old reader load cannot overwrite a fresh reload in the tab cache', async () => {
  const slow = deferred<unknown>();
  const { browser } = fixture({
    getPage: (_ws: string, url: string, { fresh }: { fresh?: boolean }) =>
      fresh ? Promise.resolve({ url, title: 'Fresh' }) : slow.promise,
  });
  await browser.loadTabs('A');
  const url = browser.activeTab.url;
  await browser.loadPage(url, { fresh: true });
  slow.resolve({ url, title: 'Stale' });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(browser.page.title, 'Fresh');
  browser.deselect();
  browser.select('A-existing');
  assert.equal(browser.page.title, 'Fresh');
});

test('a stale tab list does not resurrect a closed tab or drop a newly opened one', async () => {
  const stale = deferred<any>();
  const before = [{id:'initial',url:'https://a.test',mode:'reader'}];
  const opened = {id:'other',url:'https://b.test',mode:'reader'};
  let lists = 0;
  const {browser} = fixture({listTabs: async () => ++lists === 1 ? before : stale.promise,
    closeTab: async () => {}, createTab:async () => opened});
  await browser.loadTabs('A');
  const refresh = browser.loadTabs('A');
  await browser.openTab(opened.url);
  await browser.closeTab('initial');
  stale.resolve(before);
  await refresh;
  assert.deepEqual(Array.from(browser.tabs,(t:any)=>t.id),['other']);
  assert.equal(browser.activeId,'other');
});

test('a tab refresh with a changed URL loads its new reader content', async () => {
  let url = 'https://a.test';
  const {browser} = fixture({listTabs:async () => [{id:'same',url,mode:'reader'}]});
  await browser.loadTabs('A');
  await browser.loadPage(url);
  url = 'https://b.test';
  await browser.loadTabs('A');
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(browser.activeTab.url,url);
  assert.equal(browser.page.url,url);
});

test('a mode-only browser event leaves live mode with the reader visible', async () => {
  const tab = {id:'same',url:'https://a.test',mode:'live'};
  const {browser} = fixture({listTabs:async () => [tab]});
  await browser.loadTabs('A');
  assert.equal(browser.page,null);
  browser.applyEvent({type:'browser_tab_updated',workspace_id:'A',tab:{...tab,mode:'reader'}});
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(browser.page?.url,tab.url);
  browser.applyEvent({type:'browser_tab_updated',workspace_id:'A',tab});
  assert.equal(browser.page,null);
});

test('live in-page navigation clears previous marks and summary, a title update keeps both', async () => {
  const tab = {id:'same',url:'https://a.test',mode:'live'};
  const {browser} = fixture({listTabs:async () => [tab],listAnnotations:async () => [{id:'mark'}],
    summarize:async () => ({summary:'First'})});
  await browser.loadTabs('A');
  await browser.runSummarize(tab.url);
  await browser.loadAnnotations(tab.url);
  browser.trackLiveNav(tab.id,tab.url,'Title');
  assert.equal(browser.summary,'First');
  assert.equal(browser.annotations.length,1);
  browser.trackLiveNav(tab.id,'https://b.test');
  assert.equal(browser.summary,'');
  assert.equal(browser.annotations.length,0);
});

test('an old native URL event does not navigate a tab that switched to reader', async () => {
  const {browser} = fixture();
  await browser.loadTabs('A');
  const before = browser.activeTab.url;
  browser.trackLiveNav(browser.activeId, 'https://late.test');
  assert.equal(browser.activeTab.url,before);
});

test('switching away and back while navigating refreshes the reselected reader', async () => {
  const page = deferred<unknown>();
  let once = true;
  const {browser} = fixture({getPage:async (_ws:string,url:string) => {
    if (url.includes('next') && once) { once = false; return page.promise; }
    return {url,title:url};
  }});
  await browser.loadTabs('A');
  await browser.loadPage('https://A.test');
  const pending = browser.navigate('https://next.test');
  browser.deselect();
  browser.select('A-existing');
  page.resolve({url:'https://next.test',title:'Next'});
  await pending;
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(browser.activeTab.url,'https://next.test');
  assert.equal(browser.page.url,browser.activeTab.url);
});

test('failed reader URL persistence restores the original page instead of showing another URL under its title', async () => {
  const {browser} = fixture({navigateTab:async () => {throw Error('offline');}});
  await browser.loadTabs('A');
  await browser.loadPage('https://A.test');
  await assert.rejects(browser.navigate('https://next.test'),/offline/);
  assert.equal(browser.activeTab.url,'https://A.test');
  assert.equal(browser.page.url,browser.activeTab.url);
});

test('explicit live navigation clears previous page marks even without a WS broadcast', async () => {
  const {browser} = fixture({navigateTab:async (id:string,patch:object) => ({id,mode:'live',...patch})});
  await browser.loadTabs('A');
  browser.tabs[0].mode = 'live';
  browser.select('A-existing');
  browser.applyEvent({type:'browser_annotation_added',workspace_id:'A',annotation:{id:'mark',url:browser.activeTab.url}});
  await browser.navigate('https://new.test');
  assert.equal(browser.annotations.length,0);
});

test('closing a background tab selected during DELETE invalidates its pending reader', async () => {
  const closing = deferred<void>(), reading = deferred<unknown>();
  const {browser} = fixture({closeTab: () => closing.promise, getPage: () => reading.promise});
  await browser.loadTabs('A');
  browser.tabs[0].mode = 'live';
  browser.tabs.push({id:'B',mode:'reader',url:'https://b.test'});
  const close = browser.closeTab('B');
  browser.select('B');
  closing.resolve();
  await close;
  reading.resolve({url:'https://b.test'});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(browser.activeId,'A-existing');
  assert.equal(browser.page,null);
  assert.equal(browser.loadingPage,false);
});

test('a reader navigation that fails to persist clears mismatched content while reloading uncached original', async () => {
  const slow = deferred<unknown>();
  const {browser} = fixture({getPage:async (_ws:string,url:string) => url.includes('next') ? {url} : slow.promise,
    navigateTab:async () => {throw Error('offline');}});
  await browser.loadTabs('A');
  await assert.rejects(browser.navigate('https://next.test'),/offline/);
  assert.equal(browser.page,null);
  assert.equal(browser.loadingPage,true);
  slow.resolve({url:'https://A.test'});
});

test('reader mode adopts the current in-page live URL, even when only the initial URL was persisted', async () => {
  const tab = {id:'tab',url:'https://start.test',mode:'live',title:'Start'};
  const {browser} = fixture({listTabs:async () => [tab],navigateTab:async (_:string, patch:object)=>({...tab,...patch})});
  await browser.loadTabs('A');
  browser.trackLiveNav(tab.id,'https://start.test/article','Article');
  await browser.setMode(tab.id,'reader');
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(browser.activeTab.url,'https://start.test/article');
  assert.equal(browser.page.url,browser.activeTab.url);
});

test('a reader fetch superseded by switching to live cannot navigate over a subsequent live link', async () => {
  const slow = deferred<any>();
  const tab = {id:'tab',url:'https://start.test',mode:'reader'};
  const {browser} = fixture({listTabs:async () => [tab],navigateTab:async (_:string,patch:object)=>Object.assign(tab,patch),
    getPage:async (_:string,url:string) => url.endsWith('/slow') ? slow.promise : {url}});
  await browser.loadTabs('A');
  const reading = browser.navigate('https://start.test/slow');
  await browser.setMode(tab.id,'live');
  browser.trackLiveNav(tab.id,'https://start.test/newer');
  slow.resolve({url:'https://start.test/slow'});
  await reading;
  assert.equal(browser.activeTab.url,'https://start.test/newer');
  assert.equal(browser.page,null);
});

test('a closed tab stays closed if its creation reply or WS echo arrives late', async () => {
  const created = deferred<any>();
  const tab = {id:'new',url:'https://new.test',mode:'reader'};
  const {browser} = fixture({createTab:()=>created.promise,closeTab:async ()=>{}});
  await browser.loadTabs('A');
  const pending = browser.openTab(tab.url);
  const echo = {type:'browser_tab_updated',workspace_id:'A',tab};
  browser.applyEvent(echo);
  await browser.closeTab(tab.id);
  created.resolve(tab);
  await pending;
  assert.equal(browser.activeId,'A-existing');
  browser.applyEvent(echo);
  assert.equal(browser.tabs.length,1);
});

test('fresh reader tab immediately detaches previous page marks and content', async () => {
  const slow = deferred<any>();
  const tab = {id:'new',url:'https://new.test',mode:'reader'};
  const {browser} = fixture({createTab:async ()=>tab,getPage:async (_:string,url:string)=>url===tab.url ? slow.promise : {url},
    listAnnotations:async (_:string,url:string)=>[{id:url,url}]});
  await browser.loadTabs('A');
  await browser.loadPage(browser.activeTab.url);
  const opening = browser.openTab(tab.url);
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(browser.activeId,tab.id);
  assert.equal(browser.annotations.length,0);
  assert.equal(browser.page,null);
  slow.resolve({url:tab.url});
  await opening;
});

test('refreshing the tab strip after New Tab preserves the blank selection', async () => {
  const {browser} = fixture();
  await browser.loadTabs('A');
  browser.deselect();
  await browser.loadTabs('A');
  assert.equal(browser.activeId,null);
});

test('a mode switch without an in-page navigation only patches the mode', async () => {
  const tab = {id:'tab',url:'https://start.test',mode:'live',title:'Start'};
  const {browser,writes} = fixture({listTabs:async () => [tab]});
  await browser.loadTabs('A');
  await browser.setMode(tab.id,'reader');
  assert.equal(writes[0].url,undefined);
});

test('a live redirect after a navigation broadcast survives the HTTP reply and tab refresh', async () => {
  const patch = deferred<any>();
  let saved = {id:'tab',url:'https://a.test',mode:'live'};
  const {browser} = fixture({listTabs:async()=>[{...saved}],navigateTab:()=>patch.promise});
  await browser.loadTabs('A');
  const changing = browser.navigate('https://b.test');
  saved = {...saved,url:'https://b.test'};
  browser.applyEvent({type:'browser_tab_updated',workspace_id:'A',tab:{...saved}});
  browser.trackLiveNav('tab','https://b.test/final','Final');
  patch.resolve({...saved});
  await changing;
  assert.equal(browser.activeTab.url,'https://b.test/final');
  await browser.loadTabs('A');
  assert.equal(browser.activeTab.url,'https://b.test/final');
  browser.applyEvent({type:'browser_tab_updated',workspace_id:'A',tab:{...saved,url:'https://c.test'}});
  assert.equal(browser.activeTab.url,'https://c.test');
});

test('selecting an opening live tab from its create broadcast drops reader content on mode completion', async () => {
  const patch = deferred<any>();
  const tab = {id:'new',url:'https://new.test',mode:'reader'};
  const {browser} = fixture({createTab:async()=>tab,navigateTab:()=>patch.promise});
  await browser.loadTabs('A');
  const opening = browser.openLiveTab(tab.url);
  browser.applyEvent({type:'browser_tab_updated',workspace_id:'A',tab});
  browser.select('new');
  await browser.loadPage(tab.url);
  patch.resolve({...tab,mode:'live'});
  await opening;
  assert.equal(browser.activeTab.mode,'live');
  assert.equal(browser.page,null);
});

test('explicit live navigation back to the original address overrides the local redirect', async () => {
  const tab = {id:'tab',url:'https://a.test',mode:'live'};
  const {browser} = fixture({listTabs:async()=>[tab],navigateTab:async()=>({...tab})});
  await browser.loadTabs('A');
  browser.trackLiveNav(tab.id,'https://b.test');
  await browser.navigate(tab.url);
  assert.equal(browser.activeTab.url,tab.url);
});
