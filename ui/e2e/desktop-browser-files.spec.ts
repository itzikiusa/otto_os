import { test, expect, type Page } from '@playwright/test';
import { resolve } from 'node:path';
import { mockNativeBrowser, nativeCalls, pageSays } from './native-browser-mock';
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
  await expect(page.getByRole('combobox', { name: 'Address' })).toBeVisible();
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

test('the desktop shows a local page itself, never through the daemon, and recovers after a failure', async ({ page }) => {
  await mockNativeBrowser(page);
  await open(page);
  const requests: string[] = [];
  page.on('request', r => {
    if ((r.url() + r.postData()).includes('status.html')) requests.push(r.url());
  });
  // The one control both address bars share.
  const bar = page.getByLabel('Address', { exact: true });
  await bar.fill('file:///Users/demo/reports/Local%20status.html');
  await bar.press('Enter');
  const pane = page.getByRole('region', { name: 'Local file' });
  await expect(pane.getByTestId('native-page')).toBeVisible();
  await expect(pane.locator('.tools-meta strong')).toHaveText('Title of Local status.html');
  await expect(page.getByRole('button', { name: /Run scripts/ })).toHaveCount(0);
  const opened = (await nativeCalls(page, 'browser_open_file'))[0];
  const id = String(opened.id);
  await pageSays(page, id, { kind: 'changed' });
  await pane.getByTestId('page-changed').getByRole('button', { name: 'Reload' }).click();
  await expect.poll(async () => (await nativeCalls(page, 'browser_action')).some(a => a.id === id && a.action === 'reload')).toBe(true);
  await expect(pane.getByTestId('page-changed')).toHaveCount(0);
  await pageSays(page, id, { kind: 'missing' });
  await expect(pane.getByTestId('page-missing')).toContainText('The file is gone');
  await bar.fill('/Users/demo/missing file.html');
  await bar.press('Enter');
  await expect(pane.getByTestId('page-problem')).toContainText('There is no file at this path.');
  await bar.fill('/Users/demo/local report.html');
  await bar.press('Enter');
  await expect(pane.getByTestId('page-problem')).toHaveCount(0);
  await expect(pane.locator('.tools-meta strong')).toHaveText('Title of local report.html');
  expect(requests).toEqual([]);
});

test('remote web runs a page of the connected Mac apart from Otto, tab by tab', async ({ page }) => {
  await taskTheme(page);
  await open(page);
  await expect(page.getByRole('button', { name: /Connected Mac/ })).toBeVisible();
  await taskEvidence(page, 'browser-start', true);
  const file = resolve('../docs/design/browser-api-mcp.html');
  const address = page.getByRole('combobox', { name: 'Address' });
  await address.fill(pathToFileURL(file).href);
  const ticket = page.waitForResponse(r => r.url().endsWith('/browser/file-ticket') && r.request().method() === 'POST');
  await address.press('Enter');
  expect((await ticket).ok()).toBe(true);
  const pane = page.getByRole('region', { name: 'Local file' });
  const frame = pane.frameLocator('[data-testid="local-page"]');
  await expect(frame.locator('header')).toContainText('Design review');
  await frame.getByRole('button', { name: 'API', exact: true }).click();
  await frame.getByRole('button', { name: '03', exact: true }).click();
  await frame.getByRole('button', { name: 'Send' }).click();
  await expect(frame.locator('main')).toContainText('200 OK');
  expect(await frame.locator('main').evaluate(() => window.origin)).toBe('null');
  await expect(pane.getByTestId('local-page')).toHaveAttribute('sandbox', 'allow-scripts');
  await taskEvidence(page, 'browser-preview', true);
  await page.getByRole('button', { name: 'New tab', exact: true }).first().click();
  await expect(pane).toHaveCount(0);
  await page.getByRole('tab', { name: 'browser-api-mcp.html' }).click();
  await expect(frame.locator('header')).toContainText('Design review');
  await page.getByRole('button', { name: 'Close tab browser-api-mcp.html' }).click();
  await expect(pane).toHaveCount(0);
});

test('the source of a page over 400 KiB says it was cut', async ({ page }) => {
  await open(page);
  await page.route('**/fs/read?*', r => r.fulfill({ json: { content: '<script>', truncated: true } }));
  await page.route('**/browser/file-ticket', r => r.fulfill({ json: { url: '/browser/file/t/mock%20up.html', path: '/tmp/mock up.html', size: 900_000, version: '1', neighbours: true, alone: null, modules: false } }));
  await page.route('**/browser/file/t/**', r => r.fulfill({ contentType: 'text/html', body: '<h1>Whole page</h1>' }));
  const address = page.getByRole('combobox', { name: 'Address' });
  await address.fill('/tmp/mock up.html');
  await address.press('Enter');
  const pane = page.getByRole('region', { name: 'Local file' });
  await expect(pane.frameLocator('iframe').getByRole('heading')).toHaveText('Whole page');
  await pane.getByRole('button', { name: 'Source', exact: true }).click();
  await expect(pane).toContainText('400 KiB');
});
