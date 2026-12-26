// The window's native pages: one listener for all views, no page loaded twice,
// what a page reports lands on its own tab, and idle pages sleep and wake.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { TypedLogins } from '../src/lib/webAddress.ts';
import * as siteModule from '../src/modules/browser/native/siteMemory.ts';

const RECT = { x: 0, y: 0, width: 100, height: 100 };
type Call = [string, ...unknown[]];

function setup(answers: Record<string, unknown> = {}) {
  const calls: Call[] = [];
  let emit: (id: string, e: Record<string, unknown>) => void = () => { throw new Error('nobody listens'); };
  let listeners = 0;
  const rec = (name: string) => async (...args: unknown[]) => {
    calls.push([name, ...args]);
    const a = answers[name];
    if (a instanceof Error) throw a;
    return typeof a === 'function' ? (a as (...x: unknown[]) => unknown)(...args) : a;
  };
  const nativeBrowser = {
    onPage: async (cb: typeof emit) => { listeners++; emit = cb; return () => { listeners--; }; },
    openTab: rec('openTab'), attach: rec('attach'), navigate: rec('navigate'), openFile: rec('openFile'),
    act: rec('act'), hide: rec('hide'), close: rec('close'), download: rec('download'),
  };
  const nav: unknown[][] = [];
  const opened: unknown[][] = [];
  const closed: string[] = [];
  const adopted: Record<string, unknown>[] = [];
  const visited: unknown[][] = [];
  const toasts: string[] = [];
  const toast = (...a: unknown[]) => { toasts.push(a.filter((x) => typeof x === 'string').join(' | ')); };
  const memory = new Map<string, number>();
  const icons = new Map<string, string>();
  const logins = new TypedLogins();
  const { pageState: shared } = loadSource(new URL('../src/modules/browser/native/pageState.svelte.ts', import.meta.url), {});
  const { nativePages } = loadSource(new URL('../src/modules/browser/native/pages.svelte.ts', import.meta.url), {
    '../../../lib/nativeBrowser': { nativeBrowser, nativeBrowserAvailable: true },
    '../../../lib/stores/browser.svelte': { browser: {
      workspaceId: 'w1', logins,
      trackLiveNav: (...a: unknown[]) => nav.push(a),
      closeTab: async (id: string) => { closed.push(id); },
      openPrivateTab: (url: string, o: unknown) => opened.push(['private', url, o]),
      openLiveTab: async (url: string, o: unknown) => { opened.push(['live', url, o]); },
      adoptTab: (t: Record<string, unknown>) => adopted.push(t),
    } },
    '../../../lib/toast.svelte': { toasts: { info: toast, warn: toast, error: toast, push: toast, success: toast } },
    '../liveWebviews': loadSource(new URL('../src/modules/browser/liveWebviews.ts', import.meta.url), {}),
    './pageState.svelte': { pageState: shared },
    '../visits': { visits: { at: (...a: unknown[]) => visited.push(a), forget() {} } },
    './siteMemory': { nextZoom: siteModule.nextZoom, siteMemory: {
      zoom: (u: string) => memory.get(u) ?? 1, setZoom: (u: string, f: number) => memory.set(u, f),
      icon: (u: string) => icons.get(u), setIcon: (u: string, i: string) => icons.set(u, i),
    } },
      '../../../lib/poll': { pollWhileVisible: () => ({ stop() {}, now() {} }) },
  });
  const tab = (id: string, url: string, more = {}) => ({ id, url, title: '', mode: 'live', workspace_id: 'w1', created_at: '', ...more });
  const names = (n: string) => calls.filter((c) => c[0] === n);
  return { pages: nativePages, shared, calls, names, emit: (id: string, e: Record<string, unknown>) => emit(id, e), listeners: () => listeners,
    nav, opened, closed, adopted, logins, visited, toasts, memory, icons, tab };
}
const state = (url: string, more = {}) => ({ kind: 'state', url, title: 'T', loading: false, progress: 1, back: false, forward: false, security: 'secure', ...more });

test('the tab strip and the address bar read what a page reports without its driver', async () => {
  const s = setup();
  assert.equal(s.shared.driver, s.pages, 'the driver is there as soon as its code is');
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', state('https://a.example/', { title: 'A' }));
  s.emit('a', { kind: 'download', id: 'd1', state: 'active', name: 'f.zip', received: 1, total: 2 });
  assert.equal(s.shared.get('a').title, 'A');
  assert.equal(s.shared.downloads.length, 1);
  s.pages.close('a');
  assert.equal(s.shared.get('a'), undefined);
});

test('a page that is already loaded is only placed again, never loaded again', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.pages.hide('a');
  await s.pages.show(s.tab('a', 'https://a.example/'), RECT);
  assert.equal(s.names('openTab').length, 1);
  assert.equal(s.names('attach').length, 1);
  // The person followed a link: the tab's address moved with the page.
  s.emit('a', state('https://a.example/next'));
  await s.pages.show(s.tab('a', 'https://a.example/next'), RECT);
  assert.equal(s.names('openTab').length, 1, 'following a link must not reload the page');
  // A new address from the address bar does load.
  await s.pages.show(s.tab('a', 'https://b.example'), RECT);
  assert.deepEqual(s.names('openTab')[1].slice(1, 3), ['a', 'https://b.example']);
});

test('a web view that is gone is opened again', async () => {
  const s = setup({ attach: new Error('gone') });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  assert.equal(s.names('openTab').length, 2);
});

test('one listener serves every view, and a page event changes its own tab only', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.show(s.tab('b', 'https://b.example'), RECT);
  assert.equal(s.listeners(), 1);
  s.emit('a', state('https://a.example/', { title: 'A' }));
  assert.equal(s.pages.get('a').title, 'A');
  assert.equal(s.pages.get('b').title, '');
  s.emit('someone-else', { kind: 'open', url: 'https://x.example' });
  assert.deepEqual(s.opened, [], 'another host’s tab is not ours to answer');
});

test('a link to a new tab opens exactly one, private from private', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.show(s.tab('p', 'https://p.example', { local: true, private: true }), RECT);
  s.emit('a', { kind: 'open', url: 'https://n.example', background: true });
  s.emit('p', { kind: 'open', url: 'https://q.example' });
  assert.equal(JSON.stringify(s.opened), JSON.stringify([['live', 'https://n.example', { background: true }], ['private', 'https://q.example', { background: false }]]));
});

test('a tab the page opened keeps its opener: it is attached, never loaded', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  // Even if the shell named the address asked for, nothing is there yet.
  s.emit('a', { kind: 'adopted', tab: 'popup-1', url: 'https://login.example', from: 'a.example' });
  assert.equal(s.adopted[0].id, 'popup-1');
  assert.equal(s.adopted[0].url, 'about:blank');
  assert.deepEqual([s.pages.get('popup-1').url, s.pages.get('popup-1').from], ['about:blank', 'a.example']);
  await s.pages.show(s.tab('popup-1', 'about:blank', { local: true }), RECT);
  assert.equal(s.names('openTab').length, 1, 'only the opener was ever opened');
  // Its own address bar moves it without a fresh web view, too.
  await s.pages.show(s.tab('popup-1', 'https://other.example', { local: true }), RECT);
  assert.equal(s.names('openTab').length, 1);
  assert.deepEqual(s.names('navigate')[0].slice(1), ['popup-1', 'https://other.example']);
});

test('what was asked for and brought no page leaves the tab where it was', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', { kind: 'committed', url: 'https://a.example' });
  s.emit('a', state('https://a.example'));
  // The person types an address that turns out to be a download.
  await s.pages.show(s.tab('a', 'https://bank.example/file.zip'), RECT);
  s.emit('a', state('https://a.example', { loading: true }));
  assert.equal(s.pages.get('a').url, 'https://a.example');
  s.emit('a', { kind: 'stayed', url: 'https://a.example' });
  assert.equal(s.pages.get('a').loading, false);
  assert.deepEqual(s.nav.at(-1), ['a', 'https://a.example', 'T']);
  assert.equal(s.visited.some((v) => String(v[2]).includes('bank')), false);
  // The same address again is a new question, not a page already there.
  await s.pages.show(s.tab('a', 'https://bank.example/file.zip'), RECT);
  assert.equal(s.names('openTab').length, 3);
});

test('a page opened again starts without the address it had', async () => {
  const s = setup({ act: { suspended: true, url: 'https://a.example' } });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', { kind: 'committed', url: 'https://a.example' });
  s.pages.hide('a');
  await s.pages.rest(Date.now() + 3_600_000);
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  assert.equal(s.pages.get('a').url, '');
});

test('a private tab leaves no visit, icon or zoom behind and never sleeps', async () => {
  const s = setup({ act: { suspended: true } });
  await s.pages.show(s.tab('p', 'https://p.example', { local: true, private: true }), RECT);
  assert.deepEqual({ ...(s.names('openTab')[0][4] as object) }, { private: true });
  s.emit('p', { kind: 'committed', url: 'https://p.example' });
  s.emit('p', state('https://p.example'));
  s.emit('p', { kind: 'icon', url: 'https://p.example', icon: 'data:image/png;base64,AA==' });
  await s.pages.zoom('p', 2);
  s.pages.hide('p');
  await s.pages.rest(Date.now() + 10 * 3_600_000);
  assert.deepEqual(s.visited, []);
  assert.equal(s.icons.size, 0);
  assert.equal(s.memory.size, 0);
  assert.equal(s.names('act').some((c) => c[2] === 'suspend'), false);
});

test('an ordinary page is recorded once it settled, not while it loads', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', state('https://old.example', { loading: true }));
  assert.deepEqual(s.visited, []);
  s.emit('a', { kind: 'committed', url: 'https://a.example' });
  assert.equal((s.visited[0] as unknown[])[2], 'https://a.example');
});

test('idle hidden pages sleep and wake at the address they slept at', async () => {
  const s = setup({ act: (_id: string, action: string) => action === 'suspend' ? { suspended: true, url: 'https://a.example/deep' } : undefined });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.rest(Date.now() + 3_600_000);
  assert.equal(s.names('act').length, 0, 'the page on screen is never asked');
  s.pages.hide('a');
  await s.pages.rest(Date.now() + 60_000);
  assert.equal(s.names('act').length, 0, 'hidden for a minute is not idle');
  await s.pages.rest(Date.now() + 11 * 60_000);
  assert.equal(s.pages.get('a').asleep, true);
  assert.deepEqual(s.nav.at(-1)!.slice(0, 2), ['a', 'https://a.example/deep']);
  await s.pages.show(s.tab('a', 'https://a.example/deep'), RECT);
  assert.equal(s.names('openTab').length, 2, 'waking opens it, and the shell restores its state');
  assert.equal(s.pages.get('a').asleep, false);
});

test('a page the shell will not suspend stays awake', async () => {
  const s = setup({ act: { suspended: false, reason: 'typed' } });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.pages.hide('a');
  await s.pages.rest(Date.now() + 3_600_000);
  assert.equal(s.pages.get('a').asleep, false);
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  assert.equal(s.names('openTab').length, 1);
});

test('past six loaded pages the longest hidden sleeps early, never one just left', async () => {
  const s = setup({ act: (id: string) => ({ suspended: true, url: `https://${id}.example` }) });
  for (let i = 0; i < 8; i++) { await s.pages.show(s.tab(`t${i}`, `https://t${i}.example`), RECT); if (i < 7) s.pages.hide(`t${i}`); }
  await s.pages.rest(Date.now() + 5_000);
  assert.equal(s.names('act').length, 0);
  await s.pages.rest(Date.now() + 40_000);
  assert.equal(s.names('act').length, 2, 'two over the six');
});

test('a failed address keeps the message until it is left or tried again', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', state('https://a.example'));
  s.emit('a', { kind: 'error', reason: 'dns', url: 'https://nope.example', host: 'nope.example', detail: '', proceed: false });
  assert.equal(s.pages.get('a').problem.reason, 'dns');
  assert.deepEqual(s.nav.at(-1), ['a', 'https://nope.example']);
  // WebKit still reports the old page: that must not hide the message.
  s.emit('a', state('https://a.example'));
  assert.equal(s.pages.get('a').problem.reason, 'dns');
  await s.pages.back('a');
  assert.equal(s.pages.get('a').problem, null);
  assert.equal((s.nav.at(-1) as string[])[1], 'https://a.example', 'back is the page still behind the message');
});

test('another address than the failed one takes the message away, the same one does not', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://nope.example'), RECT);
  s.emit('a', { kind: 'error', reason: 'dns', url: 'https://nope.example/', host: 'nope.example', detail: '', proceed: false });
  s.pages.moveOn('a', 'https://nope.example');
  assert.equal(s.pages.get('a').problem.reason, 'dns');
  s.pages.moveOn('a', 'https://a.example');
  assert.equal(s.pages.get('a').problem, null);
});

test('going past a certificate error that the shell refuses shows the error again', async () => {
  const s = setup({ act: false });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  s.emit('a', { kind: 'error', reason: 'certificate', url: 'https://a.example', host: 'a.example', detail: '', proceed: true });
  await s.pages.proceed('a', s.pages.get('a').problem);
  assert.equal(s.pages.get('a').problem.reason, 'certificate');
});

test('a yes to one certificate is not a yes to another that failed meanwhile', async () => {
  const s = setup({ act: true });
  const fail = (url: string) => s.emit('a', { kind: 'error', reason: 'certificate', url, host: new URL(url).host, detail: '', proceed: true });
  await s.pages.show(s.tab('a', 'https://test.example/'), RECT);
  fail('https://test.example/');
  const asked = s.pages.get('a').problem;
  fail('https://bank.example/');
  await s.pages.proceed('a', asked);
  assert.equal(s.names('act').length, 0);
  assert.equal(s.pages.get('a').problem.host, 'bank.example');
  await s.pages.proceed('a', s.pages.get('a').problem);
  assert.deepEqual(s.names('act')[0].slice(1), ['a', 'proceed', 'https://bank.example/'], 'the shell is told which one');
});

test('a login typed in the address reaches the web view once and nothing else', async () => {
  const s = setup();
  s.logins.keep('a', 'https://sam:hunter2@a.example/');
  await s.pages.show(s.tab('a', 'https://a.example/'), RECT);
  assert.equal(s.names('openTab')[0][2], 'https://sam:hunter2@a.example/');
  assert.equal(JSON.stringify([s.pages.get('a'), s.nav, s.visited]).includes('hunter2'), false);
  s.emit('a', { kind: 'committed', url: 'https://a.example/' });
  await s.pages.show(s.tab('a', 'https://a.example/'), RECT);
  assert.equal(s.names('openTab').length, 1, 'the page that answered is not loaded again');
  await s.pages.signIn('a', 'https://sam:other@a.example/');
  assert.deepEqual(s.names('navigate')[0].slice(1), ['a', 'https://sam:other@a.example/']);
});

test('a page that gives no answer stays loaded and does not keep the others awake', async () => {
  const s = setup({ act: (id: string) => id === 'stuck' ? { suspended: false, reason: 'busy' } : { suspended: true, url: 'https://b.example' } });
  await s.pages.show(s.tab('stuck', 'https://stuck.example'), RECT);
  s.pages.hide('stuck');
  await s.pages.show(s.tab('b', 'https://b.example'), RECT);
  s.pages.hide('b');
  await s.pages.rest(Date.now() + 3_600_000);
  assert.equal(s.pages.get('stuck').asleep, false);
  assert.equal(s.pages.get('b').asleep, true);
});

test('the zoom of a site returns with the site', async () => {
  const s = setup();
  s.memory.set('https://z.example', 1.5);
  await s.pages.show(s.tab('a', 'https://z.example'), RECT);
  s.emit('a', { kind: 'committed', url: 'https://z.example' });
  assert.equal(s.pages.get('a').zoom, 1.5);
  assert.deepEqual(s.names('act')[0].slice(1), ['a', 'zoom', 1.5]);
  s.emit('a', { kind: 'chord', chord: 'zoom-in' });
  assert.equal(s.pages.get('a').zoom, 1.75);
});

test('closed tabs take their web view with them; other workspaces keep theirs', async () => {
  const s = setup({ openFile: { path: '/f.html', folder: '/', alone: null } });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.show(s.tab('b', 'https://b.example', { workspace_id: 'w2' }), RECT);
  await s.pages.showFile('file-1', '/f.html', RECT, false);
  s.pages.sweep('w1', new Set());
  assert.deepEqual(s.names('close').map((c) => c[1]), ['a']);
});

test('a page that closes itself closes its tab; a local page tells its view', async () => {
  const s = setup({ openFile: { path: '/f.html', folder: '/', alone: null } });
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  await s.pages.showFile('file-1', '/f.html', RECT, false);
  let told = 0;
  const release = s.pages.host('file-1', { closed: () => { told++; } });
  s.emit('a', { kind: 'closed' });
  s.emit('file-1', { kind: 'closed' });
  assert.deepEqual(s.closed, ['a']);
  assert.equal(told, 1);
  release();
  s.emit('file-1', { kind: 'closed' });
  assert.equal(told, 1);
});

test('a download is told once when it starts and once when it ends', async () => {
  const s = setup();
  await s.pages.show(s.tab('a', 'https://a.example'), RECT);
  const d = { kind: 'download', id: 'd1', name: 'r.pdf', from: 'a.example', received: 0, total: 10, detail: '' };
  for (const [state, received] of [['active', 0], ['active', 5], ['active', 9], ['done', 10]] as const) s.emit('a', { ...d, state, received });
  assert.equal(s.toasts.length, 2);
  assert.equal(s.pages.downloads.length, 1);
  assert.equal(s.pages.downloads[0].received, 10);
  s.pages.clearDownloads();
  assert.equal(s.pages.downloads.length, 0);
});
