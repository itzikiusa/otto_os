// History, suggestions, per-site memory and the words for a failed page.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { suggest } from '../src/modules/browser/addressSuggestions.ts';
import { addressOf, securityOf } from '../src/modules/browser/native/pageWords.ts';
import { problemWords } from '../src/modules/browser/native/problemWords.ts';
import { isIcon, nextZoom, siteOf } from '../src/modules/browser/native/siteMemory.ts';
import { isPagePath } from '../src/modules/browser/localFile.ts';

const { Visits } = loadSource(new URL('../src/modules/browser/visits.ts', import.meta.url), { '../../lib/api/browser': { recordVisit: async () => undefined } });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

test('a visit is sent once with its title, and an endless title counter is not', async () => {
  const sent: unknown[] = [];
  const v = new Visits(async (ws: string, visit: object) => { sent.push({ ws, ...visit }); }, 5);
  v.at('t', 'w', 'https://a.example/x');
  v.at('t', 'w', 'https://a.example/x', 'Page X');
  await wait(15);
  assert.equal(JSON.stringify(sent), JSON.stringify([{ ws: 'w', url: 'https://a.example/x', title: 'Page X' }]));
  for (let i = 0; i < 6; i++) { v.at('t', 'w', 'https://a.example/x', `(${i}) Inbox`); await wait(10); }
  assert.equal(sent.length, 3, 'two later titles at most');
  v.at('t', 'w', 'https://a.example/x#part', '');
  await wait(10);
  assert.equal(sent.length, 3, 'a jump inside the page is not a visit');
});

test('files and blank pages are never history; a page left early still is', async () => {
  const sent: string[] = [];
  const v = new Visits(async (_ws: string, visit: { url: string }) => { sent.push(visit.url); }, 50);
  v.at('t', 'w', 'file:///Users/me/plan.html');
  v.at('t', 'w', 'about:blank');
  v.at('t', 'w', 'https://a.example');
  v.at('t', 'w', 'https://b.example');
  assert.deepEqual(sent, ['https://a.example']);
  v.forget('t');
  assert.deepEqual(sent, ['https://a.example', 'https://b.example']);
});

test('a login in an address is in no visit, suggestion or address field', async () => {
  const sent: unknown[] = [];
  const v = new Visits(async (_ws: string, visit: object) => { sent.push(visit); }, 1);
  v.at('t', 'w', 'https://sam:hunter2@a.example/x', 'https://sam:hunter2@a.example/x');
  await wait(10);
  assert.equal(JSON.stringify(sent), JSON.stringify([{ url: 'https://a.example/x' }]));
  const url = 'https://sam:hunter2@a.example/x';
  const out = suggest('a.ex', [{ id: '1', url, title: url }], [], [entry('https://sam:hunter2@a.example/y')] as never, null);
  assert.deepEqual(out.map((s) => [s.url, s.title]), [['https://a.example/y', ''], ['https://a.example/x', 'https://a.example/x']]);
  assert.equal(suggest('hunter2', [{ id: '1', url, title: '' }], [], [], null).length, 0, 'nor can it be searched for');
  assert.equal(addressOf({ url: 'http://accounts.google.com@evil.example/user', loading: false, problem: null }, '').address, 'http://evil.example/user');
});

test('a failed write does not disturb browsing', async () => {
  const v = new Visits(async () => { throw new Error('offline'); }, 1);
  v.at('t', 'w', 'https://a.example');
  await wait(10);
});

const entry = (url: string, title = '') => ({ id: url, url, title, visits: 1, last_visited_at: '' });
test('suggestions put what is being typed first and name no address twice', () => {
  const tabs = [{ id: '1', url: 'https://news.example/today', title: 'Example news' }, { id: '2', url: 'https://secret.example', title: 'Secret', private: true }];
  const out = suggest('exam', tabs, [{ url: 'https://example.com', title: 'Example' }], [entry('https://www.example.com/'), entry('https://other.example/exam', 'Exam')] as never, null);
  assert.equal(out[0].url, 'https://example.com');
  assert.deepEqual(out.map((s) => s.kind), ['bookmark', 'tab', 'history']);
  assert.equal(suggest('secret', tabs, [], [], null).length, 0, 'a private tab is not offered');
  assert.equal(suggest('news', tabs, [], [], '1').length, 0, 'nor the tab one is on');
  assert.equal(suggest('  ', tabs, [], [], null).length, 0);
});

test('the address is the page on screen; one only asked for is said to load', () => {
  const on = (url: string, more = {}) => ({ url, loading: true, problem: null, ...more });
  const bank = 'https://bank.example/login';
  assert.deepEqual(addressOf(on('https://evil.example'), bank), { address: 'https://evil.example', pending: 'bank.example', from: '' });
  assert.deepEqual(addressOf(on('https://evil.example', { loading: false }), bank).pending, '');
  assert.deepEqual(addressOf(undefined, bank), { address: '', pending: 'bank.example', from: '' });
  assert.deepEqual(addressOf(on('about:blank', { from: 'evil.example' }), 'about:blank'), { address: 'about:blank', pending: '', from: 'evil.example' });
  assert.equal(addressOf(on('https://bank.example', { from: 'evil.example' }), bank).from, '');
  // Otto's own message about an address that failed names that address.
  const problem = { reason: 'dns' as const, url: bank, host: 'bank.example', detail: '', proceed: false };
  assert.deepEqual(addressOf(on('https://evil.example', { problem }), bank), { address: bank, pending: '', from: '' });
});

test('only a certificate error may be passed, and every reason has words', () => {
  for (const reason of ['certificate', 'client-certificate', 'tls', 'dns', 'refused', 'offline', 'lost', 'timeout', 'redirects', 'insecure', 'file', 'crashed', 'stopped', 'other'] as const) {
    const w = problemWords({ reason, url: 'https://a.example', host: 'a.example', detail: '', proceed: false });
    assert.ok(w.title && w.body && w.retry, reason);
  }
  assert.equal(securityOf('insecure', 'http://localhost:5173').tone, 'dim');
  assert.equal(securityOf('insecure', 'http://localhost.evil.example').tone, 'warn');
});

test('zoom steps stop at the ends; icons are bytes, never links', () => {
  assert.equal(nextZoom(1, 1), 1.1);
  assert.equal(nextZoom(5, 1), 5);
  assert.equal(nextZoom(0.5, -1), 0.5);
  assert.equal(siteOf('file:///x'), '');
  assert.equal(isIcon('https://a.example/i.png'), false);
  assert.equal(isIcon('data:image/svg+xml;base64,PHN2Zz4='), true);
  assert.equal(isIcon('data:text/html;base64,PHN2Zz4='), false);
});

test('an HTML path is a page; a picked file and other paths are not', () => {
  assert.equal(isPagePath('/Users/me/Status Page.HTML'), true);
  assert.equal(isPagePath('file:///Users/me/a.htm#top'), true);
  assert.equal(isPagePath('/Users/me/a.md'), false);
  assert.equal(isPagePath({ name: 'a.html' } as never), false);
});
