import { expect, test, type Page } from '@playwright/test';
import { mockNativeBrowser, nativeCalls, pageSays } from './native-browser-mock';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

// Otto's side of the desktop app's own web views (docs/contracts/desktop.md,
// "Browser tabs"). The shell is acted out; what WebKit itself does is covered
// by apps/desktop/src-tauri/native-tests.

test.beforeEach(async ({ page }) => {
  page.on('pageerror', (error) => { throw error; });
  await taskTheme(page);
  await mockNativeBrowser(page);
  const { ctx, base } = await apiCtx();
  let wid = '';
  try { wid = await seedWorkspace(ctx, base); } finally { await ctx.dispose(); }
  await page.addInitScript((id) => {
    if (window.top !== window) return;
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, wid);
  await page.goto('/#/browser');
});

const address = (page: Page) => page.getByRole('combobox', { name: 'Address' });
async function visit(page: Page, url: string): Promise<string> {
  await address(page).fill(url);
  await address(page).press('Enter');
  await expect.poll(async () => (await nativeCalls(page, 'browser_open')).some((a) => String(a.url).startsWith(url))).toBe(true);
  return String((await nativeCalls(page, 'browser_open')).at(-1)!.id);
}

test('a new address opens as the full page, with its connection, tools and find', async ({ page }) => {
  const id = await visit(page, 'https://shop.example.com');
  await expect(page.getByRole('tab', { name: /Title of shop\.example\.com/ })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Live mode' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: 'Secure. About this page' })).toBeVisible();
  expect((await nativeCalls(page, 'browser_open'))[0]).toMatchObject({ tabs: true, private: false });

  await pageSays(page, id, { kind: 'chord', chord: 'find' });
  const find = page.getByRole('textbox', { name: 'Find in page' });
  await expect(find).toBeFocused();
  await find.fill('nowhere');
  await find.press('Enter');
  await expect(page.getByRole('search')).toContainText('Not found');
  await find.fill('here');
  await find.press('Enter');
  await expect(page.getByRole('search')).not.toContainText('Not found');
  await taskEvidence(page, 'find');
  await find.press('Escape');
  await expect(find).toHaveCount(0);

  await pageSays(page, id, { kind: 'chord', chord: 'zoom-in' });
  const zoom = page.getByRole('button', { name: /^Zoom 1\d\d%/ });
  await expect(zoom).toBeVisible();
  await zoom.click();
  await expect(zoom).toHaveCount(0);

  await page.getByRole('button', { name: 'More browser tools' }).click();
  await page.getByText('Print…', { exact: true }).click();
  await expect.poll(async () => (await nativeCalls(page, 'browser_action')).some((a) => a.action === 'print')).toBe(true);
  // A menu lay over the page: the native view, which paints above Otto, was hidden and came back.
  await expect.poll(async () => (await nativeCalls(page, 'browser_hide')).length).toBeGreaterThan(0);
  await expect.poll(async () => (await nativeCalls(page, 'browser_attach')).length).toBeGreaterThan(0);
  expect((await nativeCalls(page, 'browser_open')).length).toBe(1);
});

test('a new title and a refresh of the tabs leave the page and its find bar alone', async ({ page }) => {
  const id = await visit(page, 'https://shop.example.com');
  await expect(page.getByRole('tab', { name: 'Title of shop.example.com' })).toBeVisible();
  await pageSays(page, id, { kind: 'chord', chord: 'find' });
  const find = page.getByRole('textbox', { name: 'Find in page' });
  await expect(find).toBeFocused();
  const hidden = (await nativeCalls(page, 'browser_hide')).length;
  await pageSays(page, id, { kind: 'state', url: 'https://shop.example.com', title: '(1) Shop', loading: false, progress: 1, back: false, forward: false, security: 'secure' });
  await expect(page.getByRole('tab', { name: '(1) Shop' })).toBeVisible();
  // Another window opens a tab: every window reads the list again.
  const { ctx, base } = await apiCtx();
  const wid = await page.evaluate(() => localStorage.getItem('otto_workspace'));
  try { expect((await ctx.post(`${base}/api/v1/workspaces/${wid}/browser/tabs`, { data: { url: 'https://elsewhere.example.com' } })).ok()).toBe(true); } finally { await ctx.dispose(); }
  await expect(page.getByRole('tab')).toHaveCount(2);
  await expect(page.getByRole('tab', { name: '(1) Shop' })).toBeVisible();
  await expect(find).toBeFocused();
  expect((await nativeCalls(page, 'browser_hide')).length).toBe(hidden);
});

const pending = (page: Page) => page.getByTestId('address-pending');

test('an address is shown once its page is, and only said to load before that', async ({ page }) => {
  // A new tab has no address yet.
  await visit(page, 'https://slow.example.com');
  await expect(pending(page)).toHaveText('Loading slow.example.com…');
  await expect(address(page)).toHaveValue('');
  await expect(page.getByRole('tab', { name: 'Loading slow.example.com…' })).toBeVisible();
  await page.getByRole('button', { name: 'Stop loading' }).click();
  await expect(page.getByTestId('page-problem').getByRole('heading')).toHaveText('Loading was stopped');
  expect((await nativeCalls(page, 'browser_action')).some((a) => a.action === 'stop')).toBe(true);

  // From a page, that page's address stays until the next one is here.
  await visit(page, 'https://shop.example.com');
  await expect(address(page)).toHaveValue('https://shop.example.com');
  await visit(page, 'https://slow.bank.example');
  await expect(pending(page)).toHaveText('Loading slow.bank.example…');
  await expect(address(page)).toHaveValue('https://shop.example.com');
  await taskEvidence(page, 'pending-address');
  await page.getByRole('button', { name: 'Stop loading' }).click();
  await expect(page.getByRole('button', { name: 'Reload page' })).toBeVisible();
  await expect(pending(page)).toHaveText('');
  await expect(address(page)).toHaveValue('https://shop.example.com');

  // A download is not a page either.
  await visit(page, 'https://bank.example/file.zip');
  await expect(pending(page)).toHaveText('');
  await expect(address(page)).toHaveValue('https://shop.example.com');
  await expect(page.getByRole('button', { name: 'Reload page' })).toBeVisible();
});

test('a page that moves on while the person is in the address field is named when they leave it', async ({ page }) => {
  const id = await visit(page, 'https://shop.example.com');
  await expect(address(page)).toHaveValue('https://shop.example.com');
  await address(page).focus();
  await pageSays(page, id, { kind: 'committed', url: 'https://other.example/x' });
  await expect(page.getByRole('tab', { name: /other\.example/ })).toBeVisible();
  await address(page).blur();
  await expect(address(page)).toHaveValue('https://other.example/x');
  // What is typed still opens, and Escape gives the page's address back.
  await address(page).fill('https://typed.example');
  await address(page).press('Escape');
  await address(page).press('Escape');
  await expect(address(page)).toHaveValue('https://other.example/x');
});

test('a certificate error is a page, and going on needs a second yes', async ({ page }) => {
  await visit(page, 'https://bad-cert.example.com');
  const problem = page.getByTestId('page-problem');
  await expect(problem.getByRole('heading')).toHaveText('This connection is not private');
  await taskEvidence(page, 'certificate', true);
  await problem.getByRole('button', { name: 'Open anyway…' }).click();
  const ask = page.getByRole('dialog', { name: 'Open the page anyway?' });
  await expect(ask).toContainText('bad-cert.example.com');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  await expect(problem).toBeVisible();
  expect((await nativeCalls(page, 'browser_action')).some((a) => a.action === 'proceed')).toBe(false);
  await problem.getByRole('button', { name: 'Open anyway…' }).click();
  await ask.getByRole('button', { name: 'Open anyway' }).click();
  await expect(problem).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Certificate not trusted. About this page' })).toBeVisible();
});

test('after a failure another address opens, and the same one is tried again', async ({ page }) => {
  await visit(page, 'https://bad-cert.example.com');
  const problem = page.getByTestId('page-problem');
  await expect(problem).toBeVisible();
  await visit(page, 'https://shop.example.com');
  await expect(problem).toHaveCount(0);
  await expect(address(page)).toHaveValue('https://shop.example.com');
  await address(page).fill('https://shop.example.com');
  await address(page).press('Enter');
  await expect.poll(async () => (await nativeCalls(page, 'browser_action')).some((a) => a.action === 'reload')).toBe(true);
});

test('a private tab says so and leaves nothing with the daemon', async ({ page }) => {
  const told: string[] = [];
  page.on('request', (r) => { if (r.method() !== 'OPTIONS' && (r.url() + (r.postData() ?? '')).includes('secret-shop')) told.push(r.url()); });
  await page.getByRole('button', { name: 'More browser actions' }).click();
  await page.getByText('New private tab', { exact: true }).click();
  await taskEvidence(page, 'private-start');
  await visit(page, 'https://secret-shop.example.com');
  await expect(page.getByRole('tab', { name: /secret-shop/ })).toBeVisible();
  await expect(page.locator('.private').first()).toContainText('Private');
  expect((await nativeCalls(page, 'browser_open')).at(-1)).toMatchObject({ private: true });
  await taskEvidence(page, 'private-tab');
  await page.reload();
  await expect(address(page)).toBeVisible();
  await expect(page.getByRole('tab', { name: /secret-shop/ })).toHaveCount(0);
  expect(told).toEqual([]);
  expect(await page.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }))).not.toContain('secret-shop');
});

test('a window the page opened becomes a tab without loading it again', async ({ page }) => {
  const id = await visit(page, 'https://app.example.com');
  // It asked for the bank and may still write into the page itself.
  await pageSays(page, id, { kind: 'adopted', tab: 'popup-1', url: 'about:blank', from: 'app.example.com' });
  await expect(address(page)).toHaveValue('about:blank');
  await expect(page.locator('.url-form')).toContainText('Opened by app.example.com');
  await taskEvidence(page, 'opened-by');
  await expect.poll(async () => (await nativeCalls(page, 'browser_attach')).some((a) => a.id === 'popup-1')).toBe(true);
  expect((await nativeCalls(page, 'browser_open')).some((a) => a.id === 'popup-1')).toBe(false);
  await pageSays(page, 'popup-1', { kind: 'committed', url: 'https://login.example.com/start' });
  await expect(address(page)).toHaveValue('https://login.example.com/start');
  await expect(page.locator('.url-form')).not.toContainText('Opened by');
  await pageSays(page, 'popup-1', { kind: 'closed' });
  await expect(address(page)).toHaveValue(/app\.example\.com/);
});

test('downloads show how far they are and can be stopped', async ({ page }) => {
  const id = await visit(page, 'https://files.example.com');
  const file = { kind: 'download', id: 'd1', name: 'report.zip', from: 'files.example.com', total: 4_000_000, detail: '' };
  await pageSays(page, id, { ...file, state: 'active', received: 1_000_000 });
  await page.getByRole('button', { name: 'Downloads, 1 running' }).click();
  const dialog = page.getByRole('dialog', { name: 'Downloads' });
  await expect(dialog.getByRole('progressbar')).toBeVisible();
  await taskEvidence(page, 'downloads', true);
  await dialog.getByRole('button', { name: /Cancel|Stop/ }).click();
  await expect.poll(async () => nativeCalls(page, 'browser_download')).toEqual([{ download: 'd1', action: 'cancel' }]);
  await pageSays(page, id, { ...file, state: 'cancelled', received: 1_000_000 });
  await expect(dialog).toContainText('Canceled');
  await expect(dialog.getByRole('progressbar')).toHaveCount(0);
});

test('a downloaded local page stays alone until the person allows its folder', async ({ page }) => {
  await address(page).fill('/Users/demo/Downloads/report.html');
  await address(page).press('Enter');
  const note = page.getByTestId('page-alone');
  await expect(note).toContainText('This file came from the internet');
  expect((await nativeCalls(page, 'browser_open_file')).every((a) => a.neighbours === false || a.neighbours === true)).toBe(true);
  await taskEvidence(page, 'local-alone');
  const before = (await nativeCalls(page, 'browser_open_file')).length;
  await note.getByRole('button', { name: 'Allow its folder' }).click();
  await expect(note).toHaveCount(0);
  const after = await nativeCalls(page, 'browser_open_file');
  expect(after.length).toBeGreaterThan(before);
  expect(after.at(-1)!.neighbours).toBe(true);
});

test('allowing the folder of one downloaded page allows no other page', async ({ page }) => {
  const bar = page.getByLabel('Address', { exact: true });
  const asked = async (name: string) => (await nativeCalls(page, 'browser_open_file')).filter((a) => String(a.path).endsWith(name)).map((a) => a.neighbours);
  await bar.fill('/Users/demo/Downloads/a.html');
  await bar.press('Enter');
  const note = page.getByTestId('page-alone');
  await note.getByRole('button', { name: 'Allow its folder' }).click();
  await expect(note).toHaveCount(0);
  await expect.poll(async () => (await asked('/a.html')).at(-1)).toBe(true);
  // Another file in the same place, in the same tab.
  await bar.fill('/Users/demo/Downloads/evil.html');
  await bar.press('Enter');
  await expect(note).toContainText('This file came from the internet');
  await expect(page.locator('.tools-meta strong')).toHaveText('Title of evil.html');
  expect(await asked('/evil.html')).not.toContain(true);
  expect((await asked('/evil.html')).length).toBeGreaterThan(0);
  // Nor does putting its notice away hide the next one's.
  await note.getByRole('button', { name: /Dismiss|Close/ }).click();
  await expect(note).toHaveCount(0);
  await bar.fill('/Users/demo/Downloads/third.html');
  await bar.press('Enter');
  await expect(note).toBeVisible();
  expect(await asked('/third.html')).not.toContain(true);
});

test('a yes to a page stays with its tab while another is on screen', async ({ page }) => {
  const bar = page.getByLabel('Address', { exact: true });
  await bar.fill('/Users/demo/Downloads/a.html');
  await bar.press('Enter');
  await page.getByTestId('page-alone').getByRole('button', { name: 'Allow its folder' }).click();
  await expect(page.getByTestId('page-alone')).toHaveCount(0);
  await page.getByRole('button', { name: 'New tab', exact: true }).first().click();
  await expect(page.getByRole('region', { name: 'Local file' })).toHaveCount(0);
  await page.getByRole('tab', { name: 'a.html' }).click();
  await expect(page.getByTestId('native-page')).toBeVisible();
  // Another answer here would throw its web view away, with all that is in it.
  await expect.poll(async () => (await nativeCalls(page, 'browser_open_file')).at(-1)!.neighbours).toBe(true);
  await expect(page.getByTestId('page-alone')).toHaveCount(0);
});

test('a yes to a certificate is for the page that was asked about', async ({ page }) => {
  const id = await visit(page, 'https://bad-cert.example.com');
  await page.getByTestId('page-problem').getByRole('button', { name: 'Open anyway…' }).click();
  const ask = page.getByRole('dialog', { name: 'Open the page anyway?' });
  await expect(ask).toContainText('bad-cert.example.com');
  await pageSays(page, id, { kind: 'error', reason: 'certificate', url: 'https://bad-cert.bank.example/', host: 'bad-cert.bank.example', detail: '', proceed: true });
  await ask.getByRole('button', { name: 'Open anyway' }).click();
  await expect(ask).toHaveCount(0);
  await expect(page.getByTestId('page-problem')).toContainText('bad-cert.bank.example');
  expect((await nativeCalls(page, 'browser_action')).some((a) => a.action === 'proceed')).toBe(false);
});

test('the end of a long host stays in sight in the address field', async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 700 });
  const host = 'accounts.google.com.signin.oauth.consent.session.verify.your.account.now.please.and.wait.for.it.evil.example';
  await visit(page, `https://${host}/a/very/long/path/that/also/wants/to/be/seen`);
  await expect(address(page)).toHaveValue(`https://${host}/a/very/long/path/that/also/wants/to/be/seen`);
  const parts = page.getByTestId('address-parts');
  const site = parts.locator('b');
  await expect(site).toHaveText('evil.example');
  const [field, end] = [(await parts.boundingBox())!, (await site.boundingBox())!];
  expect(end.x).toBeGreaterThanOrEqual(field.x);
  expect(end.x + end.width).toBeLessThanOrEqual(field.x + field.width + 1);
  await taskEvidence(page, 'long-host', true);
  // Editing shows the address itself, whole.
  await address(page).focus();
  await expect(parts).toHaveCount(0);
  await address(page).blur();
  await expect(site).toHaveText('evil.example');
});

test('a host that fits is drawn whole, however long its path is', async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 700 });
  const parts = page.getByTestId('address-parts');
  const whose = parts.locator('.whose');
  // What the scheme and the host look like. A lost start is a dot or two in it.
  const drawn = async (): Promise<string> => {
    const [field, name] = [(await parts.boundingBox())!, (await whose.boundingBox())!];
    return (await page.screenshot({ animations: 'disabled', clip: { x: field.x, y: field.y, width: Math.floor(name.x + name.width - field.x), height: field.height } })).toString('base64');
  };
  for (const host of ['docs.google.com', 'www.example.org', 'mail.some-company.co.uk']) {
    await visit(page, `https://${host}/a`);
    await expect(whose).toHaveText(host);
    const short = await drawn();
    for (const n of [120, 500, 2000]) {
      const url = `https://${host}/a${'bc/d'.repeat(n / 4)}`;
      await visit(page, url);
      await expect(parts.locator('.rest')).toHaveText(url.slice(`https://${host}`.length));
      const [field, name, whole] = await Promise.all([parts, whose, whose.locator('bdi')].map(async (l) => (await l.boundingBox())!));
      expect(name.width, `${host}, path of ${n}`).toBeGreaterThanOrEqual(whole.width);
      expect((await parts.locator('.rest').boundingBox())!.width).toBeGreaterThan(20);
      expect(name.x + name.width).toBeLessThan(field.x + field.width);
      expect(await drawn() === short, `${host} is drawn the same with a path of ${n}`).toBe(true);
    }
  }
});

test('a user name in an address is not shown, kept or sent on', async ({ page }) => {
  const told: string[] = [];
  page.on('request', (r) => { if (decodeURIComponent(r.url() + (r.postData() ?? '')).includes('hunter2')) told.push(r.url()); });
  const id = await visit(page, 'https://sam:hunter2@shop.example.com/a');
  await expect(address(page)).toHaveValue('https://shop.example.com/a');
  const opened = await nativeCalls(page, 'browser_open');
  expect(opened.filter((a) => String(a.url).includes('hunter2')).length).toBe(1);
  await expect(page.locator('body')).not.toContainText('hunter2');
  expect(await page.evaluate(() => document.documentElement.outerHTML)).not.toContain('hunter2');
  // A link inside the page is where the tab opens after a restart.
  await pageSays(page, id, { kind: 'committed', url: 'https://shop.example.com/b' });
  const kept = (): Promise<string> => page.evaluate(() => JSON.stringify({ ...localStorage }));
  await expect.poll(kept).toContain('https://shop.example.com/b'); // remembered after a moment
  expect(await kept()).not.toContain('hunter2');
  expect(told).toEqual([]);
});

test('a page title cannot add a line to its tab’s tooltip', async ({ page }) => {
  const id = await visit(page, 'https://shop.example.com');
  await pageSays(page, id, { kind: 'state', url: 'https://shop.example.com/%0Ahttps:accounts.google.com', title: 'Shop\nhttps://accounts.google.com', loading: false, progress: 1, back: false, forward: false, security: 'secure' });
  const tab = page.getByRole('tab', { name: /^Shop/ });
  await expect(tab).toHaveAttribute('title', 'Shop https://accounts.google.com\nhttps://shop.example.com/%0Ahttps:accounts.google.com');
});
