import { test, expect, type Page } from '@playwright/test';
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
