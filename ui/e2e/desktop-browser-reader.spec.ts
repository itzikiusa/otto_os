import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

// Browser module: DOM marks, the notes rail, send-to-session, and vault save.
//
// The daemon's `/workspaces/{wid}/browser/page` route is netguard-checked and
// really fetches the given URL server-side (crates/otto-server/src/routes/
// browser.rs) — loopback/private targets are REJECTED by design (SSRF
// defense, see crates/otto-netguard), so this spec never points it at a
// locally-served fixture. Instead it intercepts the front-end's GET to that
// route with `page.route(...)` and fulfills a canned `BrowserPage` JSON body
// directly in the browser context — the daemon's real fetch path (and its
// netguard check) is never exercised here; that's covered by the Rust tests
// in routes/browser.rs. Tab/annotation creation, send-to-session, and
// vault-save are all REAL calls against the isolated test daemon — none of
// them fetch a URL server-side (annotations just store a selector; send
// writes into a session's input; vault-save is steered onto its
// caller-supplied-summary branch, which skips the fetch — see BrowserView's
// `doVaultSave`).

const FIXTURE_URL = 'https://example.invalid/fixture-page';

test.describe.configure({ mode: 'serial' });

let ctx: APIRequestContext;
let base: string;
let wsId = '';

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  wsId = await seedWorkspace(ctx, base);

  // Keep the Reader spec deterministic on hosts that have Chrome installed:
  // otherwise a web client opens the first URL in Live mode instead of Reader.
  await page.route('**/api/v1/browser/live/status', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        platform_supported: false,
        ready: false,
        selected_build: null,
        download_supported: false,
        install_allowed: false,
        builds: [],
        settings: { build: 'chrome', headed: false, downloads: 'quarantine', allow_local: true },
        install: null,
        processes: 0,
        sessions: 0,
      }),
    }),
  );

  // Mock the reader-mode page fetch: the frontend's GET .../browser/page?url=…
  // is answered here, in the browser context, before it ever reaches the
  // daemon — see the file header for why.
  await page.route('**/browser/page?url=**', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        url: FIXTURE_URL,
        title: 'Fixture Page',
        markdown: 'Some fixture body content for the E2E reader test.',
        html: '<p>Some fixture body content for the E2E reader test.</p>',
        engine: 'mock',
        degraded: false,
      }),
    }),
  );

  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id as string), wsId);
  await page.goto('/#/browser');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
});

test.afterEach(async () => {
  await ctx?.dispose();
});

/** Navigate the URL bar to the mocked fixture URL and wait for the reader to
 *  render it. */
async function openFixture(page: Page): Promise<void> {
  await page.getByPlaceholder('e.g. https://example.com').fill(FIXTURE_URL);
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page', { timeout: 15_000 });
}

test('Reader follows a nested link in its tab and the explicit browser command opens that page once', async ({ page }) => {
  const next = 'https://example.invalid/next';
  await page.context().route('https://example.invalid/**', (route) => route.abort());
  await page.route('**/browser/page?url=**', (route) => {
    const url = new URL(route.request().url()).searchParams.get('url');
    return route.fulfill({ json: {
      url, title: url === next ? 'Next Page' : 'Fixture Page', engine: 'mock', degraded: false,
      markdown: '[**Follow this link**](https://example.invalid/next)',
    } });
  });
  // The reader fetch and the subsequent tab update both check DNS. Keep the
  // intentionally unresolvable fixture URL local for the navigation too.
  await page.route('**/api/v1/browser/tabs/*', (route) => {
    const request = route.request();
    if (request.method() !== 'PATCH') return route.fallback();
    return route.fulfill({ json: {
      id: request.url().split('/').pop(), workspace_id: wsId, mode: 'reader',
      created_at: '2026-01-01T00:00:00Z', ...request.postDataJSON(),
    } });
  });
  await openFixture(page);
  const opened = await page.evaluateHandle(() => {
    const calls: string[] = [];
    window.open = (url) => { calls.push(String(url)); return null; };
    return calls;
  });
  await page.locator('.reader article a strong').click();
  await expect(page.locator('.reader .page-title')).toHaveText('Next Page');
  await expect(page.locator('.tab .tab-main')).toContainText('Next Page');
  expect(await opened.jsonValue()).toEqual([]);

  await page.keyboard.press('ControlOrMeta+k');
  const palette = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
  await palette.fill('Open this page in your browser');
  await page.getByRole('option', { name: /^Open this page in your browser/ }).click();
  await expect.poll(() => opened.jsonValue()).toEqual([next]);
});

test('restores the selected reader after reload and captures responsive reader states', async ({ page }, info) => {
  await openFixture(page);
  await page.reload();
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
  for (const scheme of ['light', 'dark']) {
    await page.evaluate((value) => localStorage.setItem('otto_scheme', value), scheme);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
    await page.screenshot({ path: info.outputPath(`reader-${scheme}.png`) });
  }
  await page.setViewportSize({ width: 390, height: 844 });
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('reader-phone.png') });
});

test('tab list failures show an inline retry and recover the saved reader', async ({ page }, info) => {
  await openFixture(page);
  await page.route('**/browser/tabs', (route) => route.fulfill({ status: 503, json: { message: 'Temporary tab-list failure' } }));
  await page.reload();
  const error = page.getByTestId('load-error');
  await expect(error).toContainText('Couldn’t load browser tabs');
  await page.screenshot({ path: info.outputPath('reader-tabs-error.png') });
  await page.unroute('**/browser/tabs');
  await error.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
});

test('mark → note → rail shows it', async ({ page }) => {
  await openFixture(page);

  await page.getByRole('button', { name: 'Mark passage' }).click();
  await page.locator('.reader .page-title').click();
  await page.getByLabel('Note for this mark').fill('interesting');
  await page.getByRole('button', { name: 'Save mark' }).click();

  await expect(page.locator('.notes-rail')).toContainText('interesting');
  // The marked element itself gets a highlight class once the annotation
  // round-trips and ReaderView re-resolves its selector against the DOM.
  await expect(page.locator('.reader .page-title')).toHaveClass(/marked/);
  await page.getByRole('button', { name: 'Edit note' }).click();
  const note = page.getByLabel('Note for this mark');
  await note.fill('Draft still in progress');
  await page.getByTestId('open-side-panel').click();
  await expect(page.locator('.rpanel')).toBeVisible();
  await page.getByTestId('open-side-panel').click();
  await expect(note).toHaveValue('Draft still in progress');
});

test('send-to-session posts the annotation id + chosen session', async ({ page }) => {
  const sessionResp = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Browser E2E target', cwd: '/tmp' },
  });
  expect(sessionResp.ok()).toBeTruthy();
  const sessionId = ((await sessionResp.json()) as { id: string }).id;

  await openFixture(page);
  await page.getByRole('button', { name: 'Mark passage' }).click();
  await page.locator('.reader .page-title').click();
  await page.getByLabel('Note for this mark').fill('send me');
  await page.getByRole('button', { name: 'Save mark' }).click();
  await expect(page.locator('.notes-rail')).toContainText('send me');
  // Marks share the Browser's Detail pane with the agent: show the Marks view.
  const marksTab = page.getByRole('tab', { name: /^Marks/ });
  if (await marksTab.isVisible()) await marksTab.click();

  const row = page.locator('.notes-rail .nr-row', { hasText: 'send me' });
  const sendReq = page.waitForRequest(
    (req) => req.url().includes('/annotations/') && req.url().includes('/send') && req.method() === 'POST',
  );
  await row.getByTitle('Send to session').click();
  await page.getByRole('menuitem', { name: /Browser E2E target/ }).click();
  await page.getByRole('dialog', { name: 'Send mark' }).getByRole('button', { name: 'Send mark', exact: true }).click();
  const req = await sendReq;
  expect(req.postDataJSON()).toEqual({ session_id: sessionId });
});

test('save to vault writes a note without re-fetching the page', async ({ page }) => {
  const dir = mkdtempSync(join(tmpdir(), 'otto-e2e-browser-vault-'));
  // Vaults are daemon-global, so earlier specs on the same daemon may have
  // registered others — then Save offers a chooser instead of saving straight
  // away. A unique name lets the spec pick ITS vault either way.
  const vaultName = `Browser E2E Vault ${Date.now().toString(36)}`;
  const vaultResp = await ctx.post(`${base}/api/v1/workspaces/${wsId}/vault/vaults`, {
    data: { name: vaultName, root_path: dir },
  });
  expect(vaultResp.ok(), `create vault → ${vaultResp.status()} ${await vaultResp.text()}`).toBeTruthy();
  const vaultId = ((await vaultResp.json()) as { id: number }).id;

  await openFixture(page);
  const vaultSaveReq = page.waitForRequest(
    (req) => req.url().includes('/vault-save') && req.method() === 'POST',
  );
  await page.getByRole('button', { name: 'More browser tools' }).click();
  await page.getByRole('menuitem', { name: 'Save to vault' }).click();
  const choice = page.getByRole('menuitem', { name: vaultName });
  const chooser = await Promise.race([
    vaultSaveReq.then(() => false),
    choice.waitFor({ state: 'visible' }).then(() => true, () => false),
  ]);
  if (chooser) await choice.click();
  const req = await vaultSaveReq;
  const body = req.postDataJSON() as { url: string; vault_id: number; summary?: string };
  expect(body.url).toBe(FIXTURE_URL);
  expect(body.vault_id, 'saves into the vault this spec registered').toBe(vaultId);
  expect(body.summary, 'vault-save must carry a client-supplied summary to skip the server fetch').toBeTruthy();

  await expect(page.locator('.toasts')).toContainText('Saved to vault', { timeout: 10_000 });
});

// perf F1: switching back to a tab shows its cached reader page — no second
// `/browser/page` render while the entry is under a minute old.
test('switching between reader tabs does not refetch the page', async ({ page }) => {
  let pageFetches = 0;
  page.on('request', (req) => {
    if (req.method() === 'GET' && req.url().includes('/browser/page?url=')) pageFetches++;
  });
  await openFixture(page);
  await page.getByRole('button', { name: 'New tab' }).first().click();
  await page.getByPlaceholder('e.g. https://example.com').fill('https://example.invalid/second-page');
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  await expect(page.locator('.tab')).toHaveCount(2, { timeout: 15_000 });
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
  expect(pageFetches).toBe(2);
  await page.locator('.tab .tab-main').first().click();
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
  await page.locator('.tab .tab-main').nth(1).click();
  await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
  expect(pageFetches).toBe(2);
});


test('the reader reads at the reading surface: 15 px in the 760 px column', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openFixture(page);
  const body = page.locator('.reader .page p').first();
  await expect(body).toHaveCSS('font-size', '15px');
  const width = await page.locator('.reader .page').evaluate((el) => el.getBoundingClientRect().width);
  expect(width).toBeLessThanOrEqual(760);
  expect(width).toBeGreaterThan(600);
});

test('a page that cannot load says so once, inline — no second toast', async ({ page }) => {
  const BAD = 'https://no-such-host.invalid/page';
  // The reader fetch fails and so does saving the tab's new URL (the daemon
  // resolves it): the inline error with Retry is the one place that says so.
  await page.route((u) => u.pathname.endsWith('/browser/page') && u.search.includes('no-such-host'), (route) =>
    route.fulfill({ status: 502, contentType: 'application/json', body: JSON.stringify({ code: 'upstream', message: 'dns resolution failed' }) }),
  );
  await openFixture(page);
  await page.route('**/api/v1/browser/tabs/*', (route) =>
    route.request().method() === 'PATCH'
      ? route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ code: 'invalid', message: 'invalid: dns resolution failed' }) })
      : route.fallback(),
  );
  // Typed into a tab that already shows a page, then Go clicked with the mouse.
  await page.getByPlaceholder('e.g. https://example.com').fill(BAD);
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  await expect(page.getByTestId('load-error')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await page.waitForTimeout(500); // ui-guards: allow — proves no toast follows the inline error
  await expect(page.locator('.toasts .toast')).toHaveCount(0);
});

for (const width of [1360, 834]) {
  test(`Marks yields to the Side panel and returns without another dismissal at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const url = page.getByPlaceholder('e.g. https://example.com');
    await url.fill(FIXTURE_URL);
    await url.press('Enter');
    await expect(page.locator('.reader .page-title')).toHaveText('Fixture Page');
    await page.setViewportSize({ width, height: 920 });
    const local = page.getByTestId('browser-pane');
    await expect(local).not.toBeVisible();
    const show = page.getByRole('button', { name: 'Show marks', exact: true });
    if (await show.isVisible()) await show.click();
    else {
      await page.getByRole('button', { name: 'More browser tools' }).click();
      await page.getByRole('menuitem', { name: /^Show marks/ }).click();
    }
    await expect(local.getByRole('tab', { name: /^Marks/, selected: true })).toBeVisible();
    const toggle = page.getByTestId('open-side-panel');
    await expect(toggle).toHaveCount(1);
    await toggle.click();
    await expect(page.locator('.rpanel')).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'Marks' })).not.toBeVisible();
    await expect(toggle).toHaveCount(1);
    await toggle.click();
    await expect(page.locator('.rpanel')).not.toBeVisible();
    await expect(local.getByRole('tab', { name: /^Marks/, selected: true })).toBeVisible();
    await expect(toggle).toBeFocused();
    await expectNoHorizontalOverflow(page);
  });
}
