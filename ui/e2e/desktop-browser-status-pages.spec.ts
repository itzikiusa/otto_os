import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

// Local pages for a viewer without the desktop app, the person's history, and
// Home's Status pages box. All against the daemon's own routes.

let dir = '';
test.beforeEach(async ({ page }) => {
  page.on('pageerror', (error) => { throw error; });
  dir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-pages-')));
  await taskTheme(page);
});
test.afterEach(() => { rmSync(dir, { recursive: true, force: true }); });

async function open(page: Page, route: string, prepare?: (wid: string) => Promise<void>): Promise<string> {
  const { ctx, base } = await apiCtx();
  let wid = '';
  try { wid = await seedWorkspace(ctx, base); } finally { await ctx.dispose(); }
  await prepare?.(wid);
  await page.addInitScript((id) => {
    if (window.top !== window) return;
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, wid);
  await page.goto(route);
  return wid;
}

test('a large local page runs with the files beside it, apart from Otto, and follows the file', async ({ page }) => {
  const file = join(dir, 'status page.html');
  writeFileSync(join(dir, 'data.js'), 'window.words = "from the next file";');
  const html = (title: string) => `<!doctype html><title>${title}</title><h1>${title}</h1><p id="w"></p><p id="o"></p>
    <script src="data.js"></script><script>
      document.getElementById('w').textContent = window.words;
      try { document.getElementById('o').textContent = parent.localStorage.length + ' reached Otto'; } catch { document.getElementById('o').textContent = 'kept out'; }
    </script><!--${'x'.repeat(900 * 1024)}-->`;
  writeFileSync(file, html('First'));
  await open(page, '/#/browser');
  const address = page.getByRole('combobox', { name: 'Address' });
  await address.fill(file);
  await address.press('Enter');
  const frame = page.frameLocator('[data-testid="local-page"]');
  await expect(frame.getByRole('heading')).toHaveText('First');
  await expect(frame.locator('#w')).toHaveText('from the next file');
  await expect(frame.locator('#o')).toHaveText('kept out');
  await expect(page.getByTestId('local-page')).toHaveAttribute('sandbox', 'allow-scripts');
  expect(page.url()).not.toContain('status');
  await taskEvidence(page, 'local-page', true);
  writeFileSync(file, html('Second'));
  await expect(frame.getByRole('heading')).toHaveText('Second');
  // Its source is one press away and back.
  await page.getByRole('button', { name: 'Source', exact: true }).click();
  await expect(page.getByRole('region', { name: 'Local file' })).toContainText('400 KiB');
  await page.getByRole('button', { name: 'Preview', exact: true }).click();
  await expect(frame.getByRole('heading')).toHaveText('Second');
});

test('a page from the internet stays alone until its folder is allowed, and a module page says it may stay blank', async ({ page }) => {
  const file = join(dir, 'report.html');
  writeFileSync(join(dir, 'data.js'), 'document.getElementById("w").textContent = "from beside";');
  writeFileSync(file, '<h1>Report</h1><p id="w">alone</p><script src="data.js"></script>');
  if (process.platform === 'darwin') execFileSync('/usr/bin/xattr', ['-w', 'com.apple.quarantine', '0081;00000000;Safari;', file]);
  await open(page, '/#/browser');
  const address = page.getByLabel('Address', { exact: true }); // the page's or the file's bar
  const frame = page.frameLocator('[data-testid="local-page"]');
  if (process.platform === 'darwin') {
    await address.fill(file);
    await address.press('Enter');
    await expect(frame.locator('#w')).toHaveText('alone');
    const note = page.getByTestId('page-alone');
    await expect(note).toContainText('This file came from the internet');
    await taskEvidence(page, 'web-alone', true);
    await note.getByRole('button', { name: 'Allow its folder' }).click();
    await expect(frame.locator('#w')).toHaveText('from beside');
    await expect(note).toHaveCount(0);
  }
  const app = join(dir, 'app.html');
  writeFileSync(join(dir, 'main.js'), 'document.body.textContent = "built";');
  writeFileSync(app, '<div id="app"></div><script type="module" crossorigin src="./main.js"></script>');
  await address.fill(app);
  await address.press('Enter');
  await expect(page.getByTestId('page-modules')).toContainText('may stay blank here');
  await expect(frame.locator('#app')).toHaveText('');
  await taskEvidence(page, 'web-modules', true);
});

test('what is allowed for one local page is not allowed for the next in its tab', async ({ page }) => {
  test.skip(process.platform !== 'darwin', 'only macOS marks files from the internet');
  const body = (name: string) => `<h1>${name}</h1><p id="w">alone</p><script src="data.js"></script><script type="module" src="./main.js"></script>`;
  writeFileSync(join(dir, 'data.js'), 'document.getElementById("w").textContent = "from beside";');
  writeFileSync(join(dir, 'main.js'), '');
  for (const name of ['a', 'evil']) {
    writeFileSync(join(dir, `${name}.html`), body(name));
    execFileSync('/usr/bin/xattr', ['-w', 'com.apple.quarantine', '0081;00000000;Safari;', join(dir, `${name}.html`)]);
  }
  const asked: { path: string; neighbours?: boolean }[] = [];
  page.on('request', (r) => { if (r.url().endsWith('/browser/file-ticket') && r.method() === 'POST') asked.push(r.postDataJSON()); });
  await open(page, '/#/browser');
  const address = page.getByLabel('Address', { exact: true });
  const frame = page.frameLocator('[data-testid="local-page"]');
  const note = page.getByTestId('page-alone');
  await address.fill(join(dir, 'a.html'));
  await address.press('Enter');
  await note.getByRole('button', { name: 'Allow its folder' }).click();
  await expect(frame.locator('#w')).toHaveText('from beside');
  await page.getByTestId('page-modules').getByRole('button', { name: /Dismiss|Close/ }).click();
  await expect(page.getByTestId('page-modules')).toHaveCount(0);
  await address.fill(join(dir, 'evil.html'));
  await address.press('Enter');
  await expect(frame.getByRole('heading')).toHaveText('evil');
  await expect(note).toContainText('This file came from the internet');
  await expect(page.getByTestId('page-modules')).toBeVisible();
  await expect(frame.locator('#w')).toHaveText('alone');
  expect(asked.filter((a) => a.path.endsWith('evil.html')).length).toBeGreaterThan(0);
  expect(asked.filter((a) => a.path.endsWith('evil.html') && a.neighbours)).toEqual([]);
  // The ticket stays in the frame: no link, text or address of Otto's carries it.
  const src = (await page.getByTestId('local-page').getAttribute('src'))!;
  const ticket = /[0-9a-f]{64}/.exec(src)![0];
  expect(page.url()).not.toContain(ticket);
  expect(await page.evaluate((t) => [...document.querySelectorAll('*')].filter((el) => el.tagName !== 'IFRAME'
    && [...el.attributes].some((a) => a.value.includes(t))).length + Number(document.body.innerText.includes(t)), ticket)).toBe(0);
});

test('"Run scripts" is for the file it was said about', async ({ page }) => {
  await open(page, '/#/browser');
  await page.getByRole('button', { name: 'More browser tools' }).click();
  const chooser = page.waitForEvent('filechooser');
  await page.getByText('Open local file…', { exact: true }).click();
  const file = (name: string) => ({ name, mimeType: 'text/html', buffer: Buffer.from(`<h1>${name}</h1><p id="w">still</p><script>document.getElementById('w').textContent = 'ran'</script>`) });
  await (await chooser).setFiles(file('a.html'));
  const pane = page.getByRole('region', { name: 'Local file' });
  await pane.getByRole('button', { name: 'Run scripts…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Run scripts' }).click();
  await expect(pane.frameLocator('iframe').locator('#w')).toHaveText('ran');
  await pane.getByLabel('Choose another local file').setInputFiles(file('evil.html'));
  await expect(pane.frameLocator('iframe').getByRole('heading')).toHaveText('evil.html');
  await expect(pane.getByRole('button', { name: 'Run scripts…' })).toBeVisible();
  await expect(pane.frameLocator('iframe').locator('#w')).toHaveText('still');
});

test('a local page that is not there says so and opens when it appears', async ({ page }) => {
  const file = join(dir, 'later.html');
  await open(page, '/#/browser');
  const address = page.getByRole('combobox', { name: 'Address' });
  await address.fill(file);
  await address.press('Enter');
  await expect(page.getByTestId('load-error')).toBeVisible();
  writeFileSync(file, '<h1>Here now</h1>');
  await page.getByTestId('load-error').getByRole('button', { name: 'Retry' }).click();
  await expect(page.frameLocator('[data-testid="local-page"]').getByRole('heading')).toHaveText('Here now');
});

test('the address bar suggests from history with the keyboard, and history can be forgotten', async ({ page }) => {
  await open(page, '/#/browser', async (wid) => {
    const { ctx, base } = await apiCtx();
    try {
      for (const [url, title] of [['https://docs.example.com/guide', 'Guide for everyone'], ['https://news.example.com', 'News']]) {
        expect((await ctx.post(`${base}/api/v1/workspaces/${wid}/browser/history`, { data: { url, title } })).ok()).toBe(true);
      }
    } finally { await ctx.dispose(); }
  });
  const address = page.getByRole('combobox', { name: 'Address' });
  await address.pressSequentially('guide');
  const list = page.getByRole('listbox', { name: 'Suggestions' });
  await expect(list.getByRole('option')).toHaveCount(1);
  await expect(list).toContainText('Guide for everyone');
  await address.press('ArrowDown');
  await expect(address).toHaveAttribute('aria-activedescendant', /-0$/);
  await expect(list.getByRole('option')).toHaveAttribute('aria-selected', 'true');
  await taskEvidence(page, 'suggestions', true);
  await address.press('Escape');
  await expect(list).toBeHidden();
  await expect(address).toHaveValue('guide');

  await page.getByRole('button', { name: 'More browser actions' }).click();
  await page.getByText('History…', { exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'History' });
  await expect(dialog.getByTestId('history-list').getByRole('listitem')).toHaveCount(2);
  await taskEvidence(page, 'history', true);
  await dialog.getByRole('button', { name: 'Remove News from history' }).click();
  await expect(dialog.getByRole('listitem')).toHaveCount(1);
  await dialog.getByRole('searchbox').fill('nothing like this');
  await expect(dialog).toContainText('Nothing matches');
  await dialog.getByRole('searchbox').fill('');
  await expect(dialog.getByRole('listitem')).toHaveCount(1);
  await dialog.getByRole('button', { name: 'Clear history' }).click();
  await page.getByText('All history…', { exact: true }).click();
  await page.getByRole('dialog', { name: 'Clear history?' }).getByRole('button', { name: 'Clear history' }).click();
  await expect(dialog).toContainText('No history yet');
});

test('the Status pages box pins a file, follows it, and lets go of it', async ({ page }) => {
  const file = join(dir, 'build.html');
  writeFileSync(file, '<title>Build</title><h1>Build is green</h1>');
  await open(page, '/#/home');
  await page.getByRole('button', { name: 'Add widget' }).first().click();
  await page.getByText('Status pages', { exact: true }).last().click();
  const box = page.locator('[data-kind="status-pages"]');
  await box.scrollIntoViewIfNeeded();
  await expect(box).toContainText('No status pages yet');
  await box.getByRole('button', { name: 'Pin a page' }).click();
  const dialog = page.getByRole('dialog', { name: 'Pin a page' });
  await dialog.getByLabel('HTML file or web address').fill(join(dir, 'nope.html'));
  await dialog.getByRole('button', { name: 'Pin page' }).click();
  await expect(dialog.locator('.error')).toBeVisible();
  await dialog.getByLabel('HTML file or web address').fill(file);
  await dialog.getByLabel('Title (optional)').fill('Nightly build');
  await dialog.getByRole('button', { name: 'Pin page' }).click();
  await expect(dialog).toHaveCount(0);
  const frame = box.frameLocator('[data-testid="status-page"]');
  await expect(frame.getByRole('heading')).toHaveText('Build is green');
  await expect(box.getByTestId('status-page')).toHaveAttribute('sandbox', 'allow-scripts');
  await expect(box).toContainText('Nightly build');
  await expect(box).toContainText('E2E Root');
  await taskEvidence(page, 'status-box', true);

  writeFileSync(file, '<title>Build</title><h1>Build is red</h1>');
  await expect(frame.getByRole('heading')).toHaveText('Build is red', { timeout: 15_000 });
  writeFileSync(file, '<h1>Built</h1><script type="module" src="./main.js"></script>');
  await expect(box.getByTestId('status-modules')).toContainText('may stay blank here', { timeout: 15_000 });
  rmSync(file);
  await expect(box).toContainText('The file is gone', { timeout: 15_000 });
  writeFileSync(file, '<h1>Back again</h1>');
  await expect(frame.getByRole('heading')).toHaveText('Back again', { timeout: 15_000 });

  await box.getByRole('button', { name: 'Open in Browser' }).click();
  await expect(page.frameLocator('[data-testid="local-page"]').getByRole('heading')).toHaveText('Back again');
  expect(page.url()).not.toContain('build.html');
  await page.goBack();
  await box.scrollIntoViewIfNeeded();
  await box.getByRole('button', { name: 'Status page options' }).click();
  await page.getByText('Remove this page…', { exact: true }).click();
  await page.getByRole('dialog', { name: 'Remove this status page?' }).getByRole('button', { name: 'Remove' }).click();
  await expect(box).toContainText('No status pages yet');
});
