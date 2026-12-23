import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const capsPath = new URL('../src/lib/runtimeCapabilities.ts', import.meta.url);
const downloadPath = new URL('../src/lib/downloadBlob.ts', import.meta.url);
const externalPath = new URL('../src/lib/external.ts', import.meta.url);
const SAFARI = 'Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15';
const WKWEBVIEW = 'Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 (KHTML, like Gecko)';
const anchorDoc = { createElement: () => ({ download: '' }) };

test('capabilities: browser, Rune bridge, paired WKWebView, no download attribute', () => {
  const api = loadSource(capsPath, {});
  const runtimeCapabilities = (env: object) => ({ ...api.runtimeCapabilities(env) });
  assert.deepEqual(
    runtimeCapabilities({ window: {}, navigator: { userAgent: SAFARI }, document: anchorDoc }),
    { nativeBridge: false, bareWebView: false, downloads: true, popups: true },
  );
  assert.deepEqual(
    runtimeCapabilities({ window: { __OTTO_DESKTOP__: {} }, navigator: { userAgent: WKWEBVIEW }, document: anchorDoc }),
    { nativeBridge: true, bareWebView: false, downloads: true, popups: false },
  );
  assert.deepEqual(
    runtimeCapabilities({ window: {}, navigator: { userAgent: WKWEBVIEW }, document: anchorDoc }),
    { nativeBridge: false, bareWebView: true, downloads: true, popups: false },
  );
  const none = runtimeCapabilities({ window: {}, navigator: { userAgent: SAFARI }, document: { createElement: () => ({}) } });
  assert.equal(none.downloads, false);
  assert.equal(runtimeCapabilities({}).downloads, false);
});

function toastsMock() {
  const shown: { level: string; title: string; body?: string; action?: { label: string; run(): Promise<void> } }[] = [];
  const push = (level: string, title: string, body?: string, _ttl?: number, opts: { action?: any } = {}) => {
    shown.push({ level, title, body, action: opts.action });
    return shown.length;
  };
  return {
    shown,
    toasts: { push, warn: (t: string, b?: string) => push('warn', t, b), error: (t: string, b?: string) => push('error', t, b) },
  };
}

function loadDownload(doc: object, ua = SAFARI) {
  const { shown, toasts } = toastsMock();
  const clicks: string[] = [];
  const document = {
    ...doc,
    body: { appendChild() {} },
  };
  const api = loadSource(downloadPath, {
    './toast.svelte': { toasts },
    './toastError': { toastError: () => {} },
  }, {
    window: {}, navigator: { userAgent: ua }, document,
    URL: { createObjectURL: () => 'blob:x', revokeObjectURL() {} },
    setTimeout: (fn: () => void) => fn(),
  }, { relative: true });
  return { api, shown, clicks };
}

test('downloadBlob uses the anchor where the window can download', async () => {
  let clicked = 0;
  const doc = { createElement: () => ({ download: '', click: () => { clicked++; }, remove() {} }) };
  const { api, shown } = loadDownload(doc, WKWEBVIEW);
  assert.equal(await api.downloadBlob(new Blob(['x']), 'a.txt'), true);
  assert.equal(clicked, 1);
  assert.deepEqual(shown, []);
});

test('downloadBlob reports an honest failure where nothing can be saved', async () => {
  let clicked = 0;
  const doc = { createElement: () => ({ click: () => { clicked++; }, remove() {} }) };
  const { api, shown } = loadDownload(doc);
  assert.equal(await api.downloadBlob(new Blob(['x']), 'a.txt'), false);
  assert.equal(clicked, 0);
  assert.equal(shown.length, 1);
  assert.equal(shown[0].body, 'This window cannot save files. Open Otto in a browser or on the host Mac.');
});

function loadExternal(openResult: unknown, ua = SAFARI) {
  const { shown, toasts } = toastsMock();
  const opened: unknown[][] = [];
  const copied: string[] = [];
  const window = { open: (...args: unknown[]) => { opened.push(args); return openResult; } };
  const api = loadSource(externalPath, {
    './desktop': { isEmbedded: false },
    './embedGuest': { postToHost() {} },
    './toastError': { toastError() {} },
    './toast.svelte': { toasts },
    './clipboard': { copyWithToast: async (t: string) => { copied.push(t); return true; } },
  }, { window, navigator: { userAgent: ua }, document: anchorDoc }, { relative: true });
  return { api, shown, opened, copied };
}

test('openExternal keeps a real popup and cuts its opener', async () => {
  const popup = { opener: 'me' as unknown };
  const { api, shown, opened } = loadExternal(popup);
  await api.openExternal('https://example.com');
  assert.equal(opened.length, 1);
  assert.equal(opened[0][0], 'https://example.com');
  assert.equal(opened[0][1], '_blank');
  assert.equal(popup.opener, null);
  assert.deepEqual(shown, []);
});

test('openExternal offers Copy link when window.open returns null', async () => {
  const { api, shown, copied } = loadExternal(null);
  await api.openExternal('https://example.com/x');
  assert.equal(shown.length, 1);
  assert.equal(shown[0].level, 'warn');
  assert.equal(shown[0].action?.label, 'Copy link');
  await shown[0].action!.run();
  assert.equal(copied.join(), 'https://example.com/x');
});

test('openExternal in a paired window says the shell is opening it, still with Copy link', async () => {
  const { api, shown } = loadExternal(null, WKWEBVIEW);
  await api.openExternal('https://example.com');
  assert.equal(shown[0].title, 'Opening in your browser');
  assert.equal(shown[0].action?.label, 'Copy link');
});

test('openExternal ignores non-http schemes', async () => {
  const { api, opened, shown } = loadExternal(null);
  await api.openExternal('file:///etc/passwd');
  await api.openExternal('javascript:alert(1)');
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
});
