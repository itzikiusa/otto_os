import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import { loadErrorText } from '../src/lib/loadError.ts';

function fixture(api: Record<string, unknown>) {
  const { browser } = loadSource(new URL('../src/lib/stores/browser.svelte.ts', import.meta.url), {
    '../loadError': { loadErrorText }, '../api/browser': api, '../nativeBrowser': { nativeBrowserAvailable: false },
    './browserLive.svelte': { browserLive: {} }, '../lazyModule': { announceModule() {} }, '../id': { newId: () => 'id' }, './pagePrefs.svelte': { pagePrefs: { defaultView: (_page: string, fallback: string) => fallback } },
  });
  browser.wsId = 'ws';
  browser.tabs = [{ id: 'A', url: 'https://a.test' }, { id: 'B', url: 'https://b.test' }];
  browser.activeId = 'A';
  return browser;
}

test('late annotation read cannot replace another active tab marks', async () => {
  const a = deferred<unknown>();
  const browser = fixture({ listAnnotations: (_ws: string, url: string) => url.includes('a.test') ? a.promise : Promise.resolve([{ id: 'B-mark' }]) });
  const pending = browser.loadAnnotations('https://a.test');
  browser.activeId = 'B'; await browser.loadAnnotations('https://b.test');
  a.resolve([{ id: 'A-mark' }]); await pending;
  assert.equal(browser.annotations[0].id, 'B-mark');
});

test('creating a mark then switching tabs does not append to the new page', async () => {
  const a = deferred<unknown>();
  const browser = fixture({ createAnnotation: () => a.promise });
  const pending = browser.createAnnotation({ url: 'https://a.test', selector: 'p', text: 'A', excerpt: '' });
  browser.activeId = 'B'; browser.annotations = [{ id: 'B-mark' }];
  a.resolve({ id: 'A-mark' }); await pending;
  assert.equal(browser.annotations.length, 1);
  assert.equal(browser.annotations[0].id, 'B-mark');
});

test('navigating from A to B clears stale A marks when B listAnnotations fails, but preserves A marks when reloading A', async () => {
  let failAnnotations = false;
  const browser = fixture({
    getPage: async (_ws: string, url: string) => ({ url, title: url, markdown: '', fetched_at: '' }),
    listAnnotations: async (_ws: string, url: string) => {
      if (failAnnotations) throw new Error('marks backend unavailable');
      return [{ id: `mark-${url}`, url }];
    },
  });

  // Load page A successfully with its mark.
  await browser.loadPage('https://a.test');
  assert.equal(browser.annotations.length, 1);
  assert.equal(browser.annotations[0].id, 'mark-https://a.test');
  assert.equal(browser.annotationsError, '');

  // Reloading the SAME page A when listAnnotations fails retains A's cached marks and surfaces the error.
  failAnnotations = true;
  await browser.loadPage('https://a.test', { fresh: true });
  assert.equal(browser.annotations.length, 1);
  assert.equal(browser.annotations[0].id, 'mark-https://a.test');
  assert.ok(browser.annotationsError.length > 0);

  // Navigating to a DIFFERENT page B when listAnnotations fails must clear A's stale marks and surface the error.
  await browser.loadPage('https://b.test');
  assert.equal(browser.page?.url, 'https://b.test');
  assert.equal(browser.annotations.length, 0);
  assert.ok(browser.annotationsError.length > 0);
});

for (const loader of ['loadPage','loadAnnotations']) {
  test(loader + ' merges mark additions, edits and removals made after the list snapshot', async () => {
    const list = deferred<unknown>();
    const url = 'https://a.test';
    const browser = fixture({
      getPage:async () => ({url}),
      listAnnotations:() => list.promise,
      updateAnnotation:async (id:string,comment:string) => ({id,url,comment}),
      deleteAnnotation:async () => {},
      createAnnotation:async () => ({id:'new',url}),
    });
    const old = [{id:'edit',url,comment:'old'},{id:'remove',url}];
    browser.annotations = old;
    browser.annotationsOwner = {wsId:'ws',url};
    const pending = browser[loader](url);
    await browser.updateAnnotationComment('edit','newer');
    await browser.deleteAnnotation('remove');
    await browser.createAnnotation({url,selector:'p',excerpt:'',text:'new'});
    list.resolve([...old,{id:'remote',url}]); await pending;
    assert.deepEqual(Array.from(browser.annotations,(mark:any) => mark.id).sort(),['edit','new','remote']);
    assert.equal(browser.annotations.find((mark:any) => mark.id === 'edit').comment,'newer');
  });
}
