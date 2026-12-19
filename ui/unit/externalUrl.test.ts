import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { readerLinkAction } from '../src/modules/browser/readerLinks.ts';

function loadExternal(opts: {
  isEmbedded?: boolean;
  desktop?: boolean;
  events?: EventTarget;
  windowOpen?: (...args: unknown[]) => void;
  postToHost?: (m: unknown) => void;
  invoke?: (cmd: string, args: unknown) => Promise<unknown>;
  toastError?: (title: string, e: unknown) => void;
} = {}) {
  const win: Record<string, unknown> = {
    open: opts.windowOpen ?? (() => {}),
    addEventListener: opts.events?.addEventListener.bind(opts.events),
    removeEventListener: opts.events?.removeEventListener.bind(opts.events),
  };
  if (opts.desktop) win.__OTTO_DESKTOP__ = {};
  return loadSource(
    new URL('../src/lib/external.ts', import.meta.url),
    {
      './desktop': { isEmbedded: !!opts.isEmbedded },
      './embedGuest': { postToHost: opts.postToHost ?? (() => {}) },
      '#desktop/core': { invoke: opts.invoke ?? (async () => {}) },
      './toastError': { toastError: opts.toastError ?? (() => {}) },
    },
    { window: win },
  );
}

test('safeHttpUrl admits only http(s) URLs without control characters', () => {
  const { safeHttpUrl, isExternalUrl } = loadExternal();
  assert.equal(safeHttpUrl(' https://example.com/a?b=1 '), 'https://example.com/a?b=1');
  assert.equal(safeHttpUrl('http://127.0.0.1:7700/health'), 'http://127.0.0.1:7700/health');
  assert.equal(isExternalUrl('HTTPS://OTTO.DEV'), true);

  for (const bad of [
    '',
    '   ',
    null,
    undefined,
    'mailto:user@example.com',
    'file:///etc/passwd',
    'javascript:alert(1)',
    'smb://fileserver/share',
    'ssh://host',
    'vscode://file/tmp/a',
    'data:text/html,<b>hi</b>',
    'https://example.com/\nEvil',
    'https://example.com/\u0000x',
  ]) {
    assert.equal(safeHttpUrl(bad), undefined, `expected reject: ${String(bad)}`);
    assert.equal(isExternalUrl(bad), false, `expected non-external: ${String(bad)}`);
  }
});

test('safeExternalUrl allows http(s) and mailto while rejecting local/arbitrary schemes', () => {
  const { safeExternalUrl } = loadExternal();
  assert.equal(safeExternalUrl('https://github.com/org/repo'), 'https://github.com/org/repo');
  assert.equal(safeExternalUrl('mailto:team@example.com'), 'mailto:team@example.com');

  for (const bad of [
    'file:///System/Applications/Calculator.app',
    'javascript:alert(1)',
    'vbscript:msgbox(1)',
    'smb://10.0.0.1/share',
    'ssh://root@prod',
    'x-apple.systempreferences:com.apple.preference',
    'mailto:a@b.com\r\nbcc:c@d.com',
  ]) {
    assert.equal(safeExternalUrl(bad), undefined, `expected reject: ${bad}`);
  }
});

test('openExternal blocks unsafe schemes and never invokes plugin:shell|open', async () => {
  const opened: unknown[][] = [];
  const invoked: string[] = [];
  const { openExternal } = loadExternal({
    desktop: false,
    windowOpen: (...args) => opened.push(args),
    invoke: async (cmd) => { invoked.push(cmd); },
  });

  await openExternal('file:///etc/passwd');
  await openExternal('javascript:alert(1)');
  await openExternal('smb://evil/share');
  assert.equal(opened.length, 0);
  assert.equal(invoked.length, 0);

  await openExternal('https://example.com/docs');
  assert.deepEqual(opened, [['https://example.com/docs', '_blank', 'noopener,noreferrer']]);
});

test('desktop opens externally once and toasts a refusal without trying a blocked popup', async () => {
  const opened: unknown[][] = [];
  const invoked: [string, unknown][] = [];
  const toasted: [string, unknown][] = [];
  let refuse = false;
  const { openExternal } = loadExternal({
    desktop: true,
    windowOpen: (...args) => opened.push(args),
    invoke: async (cmd, args) => {
      invoked.push([cmd, args]);
      if (refuse) throw 'Not allowed to open url https://example.com/docs';
    },
    toastError: (title, e) => toasted.push([title, e]),
  });

  await openExternal('https://example.com/docs');
  assert.equal(JSON.stringify(invoked), JSON.stringify([['plugin:opener|open_url', { url: 'https://example.com/docs' }]]));
  assert.deepEqual(toasted, []);

  refuse = true;
  await openExternal('https://example.com/docs');
  assert.deepEqual(toasted, [['Couldn’t open the link', 'Not allowed to open url https://example.com/docs']]);
  // The WKWebView has no new-window handler: window.open would silently do nothing.
  assert.equal(opened.length, 0);
});

test('Browser command and unavailable live view use the desktop opener for the active web page', async () => {
  const calls: string[] = [];
  const external = loadExternal({
    desktop: true,
    invoke: async (command, args) => calls.push(command + ' ' + (args as { url: string }).url),
    windowOpen: () => assert.fail('WKWebView popups are disabled'),
  });
  const browser = { activeTab: { url: 'https://example.test/first' } };
  const view = componentFunctions(new URL('../src/modules/browser/BrowserView.svelte', import.meta.url),
    ['openInOwnBrowser', 'toggleMode'], { ...external, browser, liveCapable: false });
  await view.openInOwnBrowser();
  browser.activeTab.url = 'https://example.test/next';
  await view.toggleMode('live');
  browser.activeTab.url = 'about:blank';
  await view.openInOwnBrowser();
  assert.deepEqual(calls, [
    'plugin:opener|open_url https://example.test/first',
    'plugin:opener|open_url https://example.test/next',
  ]);
});

/** Simulate clicking on an icon nested in an external link, with an optional
 *  owning view handling the event before it reaches the shell. */
function clickLink(events: EventTarget, options: { metaKey?: boolean; download?: boolean; href?: string; owner?: (event: Event) => void } = {}) {
  const href = options.href ?? 'https://example.test/docs';
  const link = {
    target: '_blank',
    getAttribute: (name: string) => name === 'href' ? href : null,
    hasAttribute: (name: string) => name === 'download' && !!options.download,
  };
  const event = Object.assign(new Event('click', { cancelable: true, bubbles: true }), { button: 0, metaKey: options.metaKey });
  Object.defineProperty(event, 'target', { value: { closest: () => link } });
  options.owner?.(event);
  events.dispatchEvent(event);
  return event.defaultPrevented;
}

test('shell delegates a nested link to its host exactly once and leaves Reader navigation in the tab', () => {
  const events = new EventTarget();
  const messages: unknown[] = [];
  const stop = loadExternal({
    events, desktop: true, isEmbedded: true,
    postToHost: (m) => messages.push(m),
    windowOpen: () => assert.fail('a side pane should forward to its host'),
  }).listenForExternalLinks();
  const navigated: string[] = [];
  const reader = componentFunctions(new URL('../src/modules/browser/ReaderView.svelte', import.meta.url),
    ['onArticleClick', 'followLink'], {
      markMode: false, page: { url: 'https://example.test/' }, articleEl: { contains: () => true },
      readerLinkAction, onnavigate: (url: string) => navigated.push(url),
    });
  assert.equal(clickLink(events, { owner: reader.onArticleClick }), true);
  assert.deepEqual(navigated, ['https://example.test/docs']);
  assert.deepEqual(messages, []);
  assert.equal(clickLink(events, { metaKey: true }), true);
  assert.equal(clickLink(events, { href: '#/settings' }), false);
  assert.equal(clickLink(events, { download: true }), false);
  stop();
  assert.equal(clickLink(events), false);
  assert.deepEqual(JSON.parse(JSON.stringify(messages)), [{ type: 'open-external', url: 'https://example.test/docs' }]);
});

test('browser build preserves native modified clicks and opens an ordinary external link once', () => {
  const events = new EventTarget();
  const opened: unknown[][] = [];
  const stop = loadExternal({ events, windowOpen: (...args) => opened.push(args) }).listenForExternalLinks();
  assert.equal(clickLink(events, { metaKey: true }), false);
  assert.equal(clickLink(events), true);
  stop();
  assert.deepEqual(opened, [['https://example.test/docs', '_blank', 'noopener,noreferrer']]);
});
