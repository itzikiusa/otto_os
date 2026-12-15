import { test, expect, type Page } from '@playwright/test';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { taskEvidence, taskTheme } from './task-evidence';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test.beforeEach(({ page }) => {
  page.on('pageerror', error => { throw error; });
});

async function open(page: Page) {
  const { ctx, base } = await apiCtx();
  try {
    const id = await seedWorkspace(ctx, base);
    await page.addInitScript(id => {
      if (window.top !== window) return;
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, id);
  } finally { await ctx.dispose(); }
  await page.goto('/#/browser');
  await expect(page.getByRole('textbox', { name: 'Address' })).toBeVisible();
}
const fixture = (name: string, s: string) => ({ name, mimeType: 'text/plain', buffer: Buffer.from(s) });

test('local file picker preserves exact JSON, Markdown and source, including empty and invalid input', async ({ page }, info) => {
  await open(page);
  const privateRequests: string[] = [];
  page.on('request', r => {
    if ((r.url() + r.postData()).includes('local-only-name')) privateRequests.push(r.method());
  });
  await page.getByRole('button', { name: 'More browser tools' }).click();
  const wait = page.waitForEvent('filechooser');
  await page.getByText('Open local file…', { exact: true }).click();
  const json = '{"id":90071992547409931234,"name":"local-only-name","id":2}';
  await (await wait).setFiles(fixture('events #1.json', json));
  const pane = page.getByRole('region', { name: 'Local file' });
  const content = pane.locator('pre');
  await expect(content).toContainText('90071992547409931234');
  expect(await content.textContent()).toContain('\n  "id": 90071992547409931234,');
  await page.screenshot({ path: info.outputPath('json.png') });
  await pane.getByRole('button', { name: 'Source' }).click();
  expect(await content.textContent()).toBe(json);
  const picker = pane.getByLabel('Choose another local file');
  await picker.setInputFiles(fixture('bad.json', '{"open":'));
  await expect(pane).toContainText('Invalid JSON');
  await expect(content).toHaveText('{"open":');
  await picker.setInputFiles(fixture('empty.md', ''));
  await expect(pane).toContainText('This file is empty');
  await picker.setInputFiles(fixture('note.md', '# Notes\n\n**local-only-name**'));
  const frame = pane.frameLocator('iframe');
  await expect(frame.getByRole('heading')).toHaveText('Notes');
  await expect(frame.locator('strong')).toHaveText('local-only-name');
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.setViewportSize({ width: 390, height: 844 });
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('markdown-narrow.png') });
  await pane.getByRole('button', { name: 'Source' }).click();
  await expect(content).toContainText('# Notes');
  await picker.setInputFiles(fixture('note.txt', 'local-only-name'));
  await expect(content).toHaveText('local-only-name');
  await picker.setInputFiles(fixture('image.dat', 'bad\0binary'));
  await expect(pane).toContainText('UTF-8');
  await pane.getByRole('button', { name: 'Back to browser' }).click();
  await expect(pane).toHaveCount(0);
  expect(privateRequests).toEqual([]);
});

test('desktop file URLs load via the local reader, reload changed content and recover after failure', async ({ page }, info) => {
  const reads: string[] = [];
  const address = 'file:///Users/demo/Downloads/Local%20status.html';
  let text = '<h1>Local report</h1><script>document.querySelector("h1").textContent="Interactive"</script>';
  await page.exposeFunction('fileRead', (path: string) => { reads.push(path); return text; });
  await page.addInitScript(() => {
    if (window.top !== window) return;
    let seq = 0;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback() { return ++seq; }, unregisterCallback() {}, convertFileSrc: (p: string) => p,
        async invoke(command: string, args: { address: string }) {
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (command === 'browser_read_local_file') {
            if (args.address.includes('missing')) throw new Error('File unavailable');
            return (window as Window & { fileRead?: (path: string) => Promise<string> }).fileRead!(args.address);
          }
          return null;
        },
      },
    });
  });
  await open(page);
  const requests: string[] = [];
  page.on('request', r => {
    if ((r.url() + r.postData()).includes('Local%20status') || r.url().includes('/browser/page?')) requests.push(r.method());
  });
  const bar = page.getByRole('textbox', { name: 'Address' });
  await bar.fill(address);
  await bar.press('Enter');
  const pane = page.getByRole('region', { name: 'Local file' });
  const heading = pane.frameLocator('iframe').getByRole('heading');
  await expect(heading).toHaveText('Local report');
  await expect(pane.locator('iframe')).toHaveAttribute('sandbox', '');
  await pane.getByRole('button', { name: 'Run scripts…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Run scripts', exact: true }).click();
  await expect(heading).toHaveText('Interactive');
  await expect(pane.locator('iframe')).toHaveAttribute('sandbox', 'allow-scripts');
  text = '<h1>Updated local report</h1>';
  await pane.getByRole('button', { name: 'Reload file' }).click();
  await expect(heading).toHaveText('Updated local report');
  await expect(pane.locator('iframe')).toHaveAttribute('sandbox', '');
  await page.screenshot({ path: info.outputPath('local-html.png') });
  await bar.fill('/Users/demo/missing file.html');
  await bar.press('Enter');
  await expect(pane).toContainText('File unavailable');
  await expect(pane.getByRole('button', { name: 'Retry' })).toBeVisible();
  await bar.fill('/Users/demo/local report.html');
  await bar.press('Enter');
  await expect(heading).toHaveText('Updated local report');
  expect(reads).toEqual([address, address, '/Users/demo/local report.html']);
  expect(requests).toEqual([]);
});

test('remote web opens an interactive design on the connected Mac only after script confirmation', async ({ page }) => {
  await taskTheme(page);
  // Vite serves the fixtures without ottod's HTML policies. Enforce the
  // restrictions that matter here, including the inherited srcdoc policy.
  await open(page);
  await page.evaluate(() => {
    const policy = document.createElement('meta');
    policy.httpEquiv = 'Content-Security-Policy';
    policy.content = "script-src 'self' 'wasm-unsafe-eval' 'unsafe-eval'; frame-src 'self' blob: data: https: http:";
    document.head.append(policy);
  });
  await page.route('**/file-preview.html*', async route => {
    const response = await route.fetch();
    const policy = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";
    await route.fulfill({ response, headers: { ...response.headers(), 'content-security-policy': policy } });
  });
  await expect(page.getByRole('button', { name: /Connected Mac/ })).toBeVisible();
  await taskEvidence(page, 'browser-start', true);
  const file = resolve('../docs/design/browser-api-mcp.html');
  const address = page.getByRole('textbox', { name: 'Address' });
  await address.fill(pathToFileURL(file).href);
  const read = page.waitForResponse(r => new URL(r.url()).searchParams.get('path') === file);
  await address.press('Enter');
  expect((await read).ok()).toBe(true);
  const pane = page.getByRole('region', { name: 'Local file' });
  const frame = pane.frameLocator('iframe');
  await expect(frame.locator('header')).toContainText('Design review');
  await expect(frame.locator('#modules button')).toHaveCount(0);
  await pane.getByRole('button', { name: 'Run scripts…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Run scripts', exact: true }).click();
  await frame.getByRole('button', { name: 'API', exact: true }).click();
  await frame.getByRole('button', { name: '03', exact: true }).click();
  await frame.getByRole('button', { name: 'Send' }).click();
  await expect(frame.locator('main')).toContainText('200 OK');
  expect(await frame.locator('main').evaluate(() => window.origin)).toBe('null');
  await taskEvidence(page, 'browser-preview', true);
  await page.getByRole('button', { name: 'New tab', exact: true }).first().click();
  await expect(pane).toHaveCount(0);
  await page.getByRole('tab', { name: 'browser-api-mcp.html' }).click();
  await expect(frame.locator('header')).toContainText('Design review');
  await expect(pane.locator('iframe')).toHaveAttribute('sandbox', '');
  await page.getByRole('button', { name: 'Close tab browser-api-mcp.html' }).click();
  await expect(pane).toHaveCount(0);
});

test('a truncated host file cannot execute partial scripts', async ({ page }) => {
  await open(page);
  await page.route('**/fs/read?*', r => r.fulfill({ json: { content: '<script>', truncated: true } }));
  const address = page.getByRole('textbox', { name: 'Address' });
  await address.fill('/tmp/mock up.html');
  await address.press('Enter');
  await expect(page.getByRole('region', { name: 'Local file' })).toContainText('400 KiB');
  await expect(page.getByRole('button', { name: /Run scripts/ })).toHaveCount(0);
});
