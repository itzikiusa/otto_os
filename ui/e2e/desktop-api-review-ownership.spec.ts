import { test, expect, type Page } from '@playwright/test';
import { createRequire } from 'node:module';
import { apiCtx, seedWorkspace } from './seed';
import { openApiEditor, expectNoHorizontalOverflow } from './helpers';
const { WebSocketServer } = createRequire(import.meta.url)('ws');

test.use({ serviceWorkers: 'block' });

test('request code keeps the chosen language across edits and copies only the current preview', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const wid = await seedWorkspace(ctx, base);
    await page.addInitScript(({wid, scheme}) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_scheme', scheme);
    }, { wid, scheme: process.env.OTTO_TASK_THEME ?? 'light' });
    await openApiEditor(page);
    const url = page.getByLabel('Request URL', { exact: true });
    const modal = page.getByRole('dialog', { name: 'Generate code' });
    const lang = modal.getByLabel('Language');
    const open = async () => {
      await page.getByRole('button', { name: 'More request actions' }).click();
      await page.getByRole('menuitem', { name: 'Generate code…' }).click();
      await expect(modal).toBeVisible();
    };
    await url.fill('https://example.invalid/first');
    await open();
    await expect(lang).toHaveValue('curl');
    const code = modal.locator('pre');
    for (const [language, marker] of [['curl','curl '], ['javascript','await fetch('], ['typescript','await fetch('],
      ['python','requests.request('], ['go','http.NewRequest(']]) {
      await lang.selectOption(language);
      await expect(code).toContainText(marker);
      await expect(code).toContainText('https://example.invalid/first');
    }
    await page.keyboard.press('Escape');
    await expect(modal).toBeHidden();
    await url.fill('https://example.invalid/second');
    await open();
    await expect(lang).toHaveValue('go');
    await expect(code).toContainText('https://example.invalid/second');
    await expect(code).not.toContainText('/first');
    await page.screenshot({ path: info.outputPath('request-code.png'), animations: 'disabled' });
    // Keep the real system clipboard untouched, including the legacy fallback.
    await page.evaluate(() => {
      Object.defineProperty(document, 'hasFocus', { value: () => true });
      Object.defineProperty(navigator, 'clipboard', { value: {
        writeText: async (text: string) => {
          if (document.body.dataset.copied) throw new Error('Clipboard unavailable');
          document.body.dataset.copied = text;
        },
      } });
      document.execCommand = () => false;
    });
    const copy = modal.getByRole('button', { name: 'Copy code' });
    await copy.click();
    await expect(page.getByText('Copied code', { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.body.dataset.copied)).toBe(await code.textContent());
    await copy.click();
    await expect(page.getByText('Couldn’t copy', { exact: true })).toBeVisible();
    await expect(code).toContainText('/second');
  } finally {
    await ctx.dispose();
  }
});

// Inspect only the relevant saved fields. Waiting for the new URL also
// ensures the tab store has flushed its debounced write in a compiled build.
async function expectCleanDraft(page: Page, wid: string) {
  await expect.poll(() => page.evaluate(id => {
    const saved = JSON.parse(localStorage.getItem('otto_api_tabs_v1:' + id) ?? 'null');
    const tab = saved?.tabs[saved.active];
    return tab && [tab.url, tab.proto ?? '', tab.grpc_method ?? ''];
  }, wid)).toEqual(['https://b.test', '', '']);
}

async function openStreamTabs(page: Page, port: number) {
  const { ctx, base } = await apiCtx();
  try {
    await page.setViewportSize({width: 1440, height: 900});
    const scheme = process.env.OTTO_TASK_THEME === 'dark' ? 'dark' : 'light';
    await page.emulateMedia({ colorScheme: scheme });
    const wid = await seedWorkspace(ctx, base);
    expect((await ctx.patch(`${base}/api/v1/workspaces/${wid}`, { data: { settings: { api_client: { allow_local: true } } } })).ok()).toBeTruthy();
    await page.addInitScript(({wid, port}) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_scheme', 'auto');
      const draft = (tabId: string, name: string) => ({tabId, name, requestId: null, kind: 'websocket', method: 'GET', url: `ws://127.0.0.1:${port}`, headers: [], query: [], body_mode: 'none', body: '', auth: {type: 'none'}});
      localStorage.setItem(`otto_api_tabs_v1:${wid}`, JSON.stringify({tabs: [draft('stream-a', 'Request A'), draft('stream-b', 'Request B')], active: 0}));
    }, {wid, port});
    await openApiEditor(page);
    return scheme;
  } finally {
    await ctx.dispose();
  }
}

test('a WebSocket belongs to its initiating request tab', async ({ page }, info) => {
  let releaseHandshake: ((accept: boolean) => void) | undefined;
  const server = new WebSocketServer({
    host: '127.0.0.1', port: 0,
    verifyClient(_info: unknown, done: (accept: boolean) => void) { releaseHandshake = done; },
  });
  await new Promise<void>(ready => server.once('listening', ready));
  const address = server.address();
  if (typeof address === 'string') throw new Error('Expected local fixture port');
  let closed = 0;
  const messages: string[] = [];
  server.on('connection', (socket: {send: (data: string) => void; on: (event: string, fn: (data: Buffer) => void) => void}) => {
    socket.send('Message from request A');
    socket.on('message', data => messages.push(data.toString()));
    socket.on('close', () => closed++);
  });
  try {
    const scheme = await openStreamTabs(page, address.port);
    await page.getByRole('button', {name: 'Connect', exact: true}).click();
    await expect.poll(() => !!releaseHandshake).toBe(true);
    await expect(page.getByRole('button', { name: 'Disconnect', exact: true })).toBeEnabled();
    await expect(page.getByTitle('Stop the in-flight request')).toHaveCount(0);
    releaseHandshake!(true);
    releaseHandshake = undefined;
    await expect(page.getByText('Message from request A', {exact: true})).toBeVisible();
    await page.getByLabel('Message to send').fill('sent by A');
    await page.getByRole('button', {name: 'Send message', exact: true}).click();
    await expect.poll(() => messages).toEqual(['sent by A']);
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await expect(page.getByRole('button', { name: 'Disconnect', exact: true })).toBeEnabled();
    await expect(page.getByTitle('Stop the in-flight request')).toHaveCount(0);
    await expect(page.locator('.req-tab-label')).toHaveText(['Request A', 'Request B']);
    await expect(page.getByText('sent by A', { exact: true })).toBeVisible();
    await page.screenshot({path: info.outputPath('stream-loaded.png'), animations: 'disabled'});
    const tabs = page.locator('.req-tab');
    await tabs.nth(1).click();
    await expect(page.getByLabel('Message to send')).toBeDisabled();
    await expect(page.getByText('Message from request A', {exact: true})).toHaveCount(0);
    await expect(page.getByRole('button', {name: 'Connect', exact: true})).toBeEnabled();
    // Background streams stay live. Only A should receive this message.
    await expect(tabs.first().getByTitle('Live stream connected')).toBeAttached();
    expect(server.clients.size).toBe(1);
    for (const socket of server.clients) socket.send('Background message for A');
    await tabs.first().click();
    await expect(page.getByText('Background message for A', { exact: true })).toBeVisible();
    expect(closed).toBe(0);
    await tabs.nth(1).click();
    await expect(page.getByText('Background message for A', { exact: true })).toHaveCount(0);
    await expect(page.getByLabel('Message to send')).toBeDisabled();
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.screenshot({path: info.outputPath('stream-empty.png'), animations: 'disabled'});
    await page.setViewportSize({width: 390, height: 844});
    await expectNoHorizontalOverflow(page);
    await page.screenshot({path: info.outputPath('stream-empty-phone.png'), animations: 'disabled'});
    await page.setViewportSize({width: 1440, height: 900});
    await tabs.first().click();
    await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
    await expect.poll(() => closed).toBe(1);
    expect(server.clients.size).toBe(0);
    expect(messages).toEqual(['sent by A']);
  } finally {
    releaseHandshake?.(false);
    for (const socket of server.clients) socket.terminate();
    await new Promise<void>(done => server.close(() => done()));
  }
});

test('WebSocket Disconnect shortcuts preserve unsent text and Enter sends exactly once', async ({ page }, info) => {
  const server = new WebSocketServer({ host: '127.0.0.1', port: 0 });
  await new Promise<void>(ready => server.once('listening', ready));
  const messages: string[] = [];
  let opened = 0;
  let closed = 0;
  server.on('connection', (socket: {on: (event: string, fn: (data: Buffer) => void) => void}) => {
    opened++;
    socket.on('message', data => messages.push(data.toString()));
    socket.on('close', () => closed++);
  });
  try {
    await openStreamTabs(page, server.address().port);
    const input = page.getByLabel('Message to send');
    const send = page.getByRole('button', {name: 'Send message', exact: true});
    const connect = page.getByRole('button', {name: 'Connect', exact: true});
    const url = page.getByLabel('Request URL', {exact: true});
    const composing = {key: 'Enter', isComposing: true, bubbles: true, cancelable: true};
    await expect(input).toBeDisabled();
    await expect(send).toBeDisabled();
    await url.focus();
    await url.dispatchEvent('keydown', {...composing, metaKey: true});
    await expect(connect).toBeEnabled();
    for (const [index, chord] of ['Meta+Enter', 'Control+Enter'].entries()) {
      await connect.press('Enter');
      await expect(input).toBeEnabled();
      expect(opened).toBe(index + 1);
      if (!index) await input.fill('unsent');
      await expect(input).toHaveValue('unsent');
      await input.focus();
      // Both the field and the window shortcut must ignore IME confirmation.
      await input.dispatchEvent('keydown', composing);
      await input.dispatchEvent('keydown', {...composing, metaKey: true});
      await input.dispatchEvent('keydown', {...composing, isComposing: false, keyCode: 229, ctrlKey: true});
      await expect(input).toBeFocused();
      await expect(input).toHaveValue('unsent');
      await expect(send).toBeEnabled();
      await page.keyboard.press(chord);
      await expect.poll(() => closed).toBe(index + 1);
      expect(server.clients.size).toBe(0);
      expect(messages).toEqual([]);
      await expect(input).toBeDisabled();
      await expect(input).toHaveValue('unsent');
      await expect(send).toBeDisabled();
      await expect(connect).toBeEnabled();
      await expect(connect).toBeFocused();
    }
    await page.screenshot({path: info.outputPath('disconnected-draft.png'), animations: 'disabled'});
    await connect.press('Enter');
    await expect(input).toBeEnabled();
    await expect(input).toHaveValue('unsent');
    await input.press('Enter');
    await expect.poll(() => messages).toEqual(['unsent']);
    await expect(input).toHaveValue('');
    await expect(send).toBeDisabled();
    await input.press('Enter');
    await page.getByRole('button', {name: 'Disconnect', exact: true}).press('Enter');
    await expect.poll(() => closed).toBe(3);
    expect(opened).toBe(3);
    expect(messages).toEqual(['unsent']);
  } finally {
    for (const socket of server.clients) socket.terminate();
    await new Promise<void>(done => server.close(() => done()));
  }
});

test('a delayed proto upload cannot replace another request tab', async ({ page }) => {
  const {ctx, base} = await apiCtx();
  try {
    const wid = await seedWorkspace(ctx, base);
    await page.addInitScript(wid => {
      localStorage.setItem('otto_workspace', wid);
      const text = File.prototype.text;
      File.prototype.text = function() {
        if (this.name !== 'late.proto') return text.call(this);
        return new Promise(resolve => {
          (window as Window & {releaseProtoRead?: () => void}).releaseProtoRead = () => resolve('syntax = "proto3"; message A {}');
        });
      };
    }, wid);
    await openApiEditor(page);
    await page.getByRole('combobox', { name: 'HTTP method', exact: true }).selectOption('grpc');
    await page.locator('input[type=file][accept=".proto"]').setInputFiles({name:'late.proto',mimeType:'text/plain',buffer:Buffer.from('placeholder')});
    await page.waitForFunction(() => 'releaseProtoRead' in window);
    await page.locator('.req-tab-new').click();
    await page.getByRole('combobox', { name: 'HTTP method', exact: true }).selectOption('grpc');
    await page.getByLabel('Request URL').fill('https://b.test');
    await page.evaluate(async () => {
      const release = (window as Window & {releaseProtoRead?: () => void}).releaseProtoRead;
      if (!release) throw new Error('The fixture file read has not started');
      release();
      await new Promise(requestAnimationFrame);
    });
    await expect(page.getByRole('button', { name: 'Upload .proto…' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Replace .proto…' })).toHaveCount(0);
    await expect(page.getByLabel('Request URL')).toHaveValue('https://b.test');
    await expectCleanDraft(page, wid);
  } finally { await ctx.dispose(); }
});

test('reflection cannot publish services after its endpoint is edited', async ({ page }) => {
  const {ctx, base} = await apiCtx();
  try {
    const wid = await seedWorkspace(ctx, base);
    await page.addInitScript(wid => localStorage.setItem('otto_workspace', wid), wid);
    let release!: () => void;
    const ready = new Promise<void>(resolve => { release = resolve; });
    let started = false;
    await page.route('**/api-client/grpc/reflect', async route => {
      started = true;
      await ready;
      await route.fulfill({json:{services:[{name:'OldServer',methods:[{name:'Get',full:'/OldServer/Get',input_type:'Input',output_type:'Output',input_schema:'{}',client_streaming:false,server_streaming:false}]}]}});
    });
    await openApiEditor(page);
    await page.getByRole('combobox', { name: 'HTTP method', exact: true }).selectOption('grpc');
    await page.getByLabel('Request URL').fill('https://a.test');
    await page.getByRole('button', {name:'Load from server'}).click();
    await expect.poll(() => started).toBe(true);
    await expect(page.getByRole('button', {name:'Loading methods…'})).toBeDisabled();
    await page.getByLabel('Request URL').fill('https://b.test');
    release();
    await expect(page.getByRole('button', {name:'Load from server'})).toBeEnabled();
    await expect(page.getByText('OldServer', {exact:true})).toHaveCount(0);
    await expect(page.getByLabel('gRPC method')).toHaveCount(0);
    await expect(page.locator('.grpc-row')).not.toContainText('/OldServer/Get');
    await expect(page.getByLabel('Request URL')).toHaveValue('https://b.test');
    await expectCleanDraft(page, wid);
  } finally { await ctx.dispose(); }
});
