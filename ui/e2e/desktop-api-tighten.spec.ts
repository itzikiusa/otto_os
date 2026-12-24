import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { chooseBodyView, expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor, openApiHeaderMenu, openApiRequestName, renameOpenApiRequest } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// API page, tightened: the environment is one button beside the title; a
// missing {{variable}} is amber in the URL and set right under it; saved
// requests take one line; all seven request tabs fit; Import and Git sync live
// in ⋯ and can be pinned; the response body has one view menu.
// Desktop-browser project only.
// ─────────────────────────────────────────────────────────────────────────────

let ws = '';
// Lists span every workspace, including other workers' fixtures.
const own = (label: string) => `${label} ${ws.slice(-8)}`;
const host = () => `host_${ws.slice(-8)}`;
const invoice = () => `invoice_${ws.slice(-8)}`;

async function post(ctx: APIRequestContext, url: string, data: unknown): Promise<any> {
  const r = await ctx.post(url, { data });
  if (!r.ok()) throw new Error(`POST ${url} → ${r.status()} ${await r.text()}`);
  return r.json();
}

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base);
  const api = `${base}/api/v1/workspaces/${ws}/api-client`;
  const col = await post(ctx, `${api}/collections`, { name: own('Billing') });
  for (const [name, method, url] of [
    ['Get invoice', 'GET', `https://{{${host()}}}/v1/invoices/{{${invoice()}}}`],
    ['Create invoice', 'POST', `https://{{${host()}}}/v1/invoices`],
  ]) await post(ctx, `${api}/requests`, { collection_id: col.id, name: own(name), method, url, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' } });
  await post(ctx, `${api}/environments`, { name: own('Staging'), variables: { [host()]: 'staging.example.invalid' } });
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
  await page.setViewportSize({ width: 1280, height: 800 });
});

const environment = (page: Page) => page.getByTestId('page-header').getByRole('button', { name: /^Environment:/ });
async function openInvoice(page: Page): Promise<void> {
  await openApiEditor(page);
  await environment(page).click();
  await page.getByRole('menuitem', { name: own('Staging'), exact: true }).click();
  await expect(environment(page)).toContainText(own('Staging'));
  // The list holds other specs' requests too and renders only what is in view.
  await page.getByLabel('Search collections and requests').fill(ws.slice(-8));
  await page.locator('.req-open', { hasText: own('Get invoice') }).click();
  await expect(page.getByLabel('Request URL', { exact: true })).toHaveValue(new RegExp(invoice()));
}

test('Find keeps its distance from the tabs, and the list runs to the end of its pane', async ({ page }) => {
  await openApiEditor(page);
  for (const [view, list] of [['Requests', '.tree'], ['History', '.hist-wrap']] as const) {
    const side = page.getByRole('complementary', { name: view });
    await page.locator('.side-pane-head').getByRole('tab', { name: view, exact: true }).click();
    const at = async (sel: string) => (await side.locator(sel).first().boundingBox())!;
    const [head, find, body, rows] = [await at('.side-pane-head'), await at('.side-search, .input-group'), await at('.side-pane-body'), await at(list)];
    expect(Math.round(find.y - (head.y + head.height)), `${view}: gap above Find`).toBeGreaterThanOrEqual(8);
    expect(Math.abs(body.y + body.height - (rows.y + rows.height)), `${view}: no strip under the list`).toBeLessThanOrEqual(1);
    expect(await side.locator('.side-pane-body').evaluate((el) => el.scrollHeight - el.clientHeight), `${view}: only the list scrolls`).toBeLessThanOrEqual(0);
  }
});

test('a missing variable is amber in the URL, and one line under it sets it in the environment', async ({ page }) => {
  await openInvoice(page);
  const vars = page.locator('.url-highlight .var');
  await expect(vars).toHaveCount(2);
  await expect(page.locator('.url-highlight .var.missing')).toHaveText(`{{${invoice()}}}`);
  const line = page.getByTestId('missing-variable');
  await expect(line).toContainText(`${invoice()} has no value.`);
  const saved = page.waitForRequest((r) => /api-client\/environments\//.test(r.url()) && r.method() !== 'GET');
  await line.getByLabel(`Value of ${invoice()}`).fill('42');
  await line.getByRole('button', { name: 'Set', exact: true }).click();
  expect((await saved).postDataJSON().variables).toEqual({ [host()]: 'staging.example.invalid', [invoice()]: '42' });
  await expect(line).toHaveCount(0);
  await expect(page.locator('.url-highlight .var.missing')).toHaveCount(0);
  await expect(page.getByLabel('Request URL', { exact: true })).toBeFocused();
});

test('the environment button switches, looks inside and opens the editor', async ({ page }) => {
  await openInvoice(page);
  await environment(page).click();
  await page.getByRole('menuitem', { name: `Look inside “${own('Staging')}”…` }).click();
  const look = page.getByRole('dialog');
  await expect(look).toContainText('staging.example.invalid');
  await page.keyboard.press('Escape');
  await expect(look).toHaveCount(0);
  await environment(page).click();
  await page.getByRole('menuitem', { name: 'Manage environments…', exact: true }).click();
  await expect(page.getByRole('complementary', { name: 'Environments' })).toBeVisible();
});

test('saved requests take one line, say their address on hover, and filter by method', async ({ page }) => {
  await openInvoice(page);
  const row = page.locator('.req-row', { hasText: own('Get invoice') });
  expect((await row.boundingBox())!.height).toBeLessThanOrEqual(32);
  await expect(row.locator('.req-open')).toHaveAttribute('title', new RegExp(`^GET .*/v1/invoices/`));
  const filter = page.locator('.method-filter');
  await filter.click();
  await page.getByRole('menuitemcheckbox', { name: 'POST', exact: true }).click();
  await expect(filter).toHaveAccessibleName('Filter by method: POST');
  await expect(row).toHaveCount(0);
  await expect(page.locator('.req-row', { hasText: own('Create invoice') })).toBeVisible();
  await page.getByRole('button', { name: 'Show all methods', exact: true }).click();
  await expect(row).toBeVisible();
  await expect(filter).toHaveAccessibleName('Filter by method');
});

test('all seven request tabs fit beside the response, and the request is renamed from its tab', async ({ page }) => {
  await openInvoice(page);
  const parts = page.locator('.builder-pane').getByRole('tab');
  await expect(parts).toHaveText([/Params/, /Headers/, /Body/, /Auth/, /Scripts/, /Docs/, /Settings/]);
  const strip = page.locator('.builder-pane .otabs-list');
  expect(await strip.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await expect(page.locator('.where')).toContainText(own('Billing'));
  await renameOpenApiRequest(page, own('Read invoice'));
  await expect(page.locator('.req-tab.active .req-tab-main')).toHaveAccessibleName(/unsaved changes/);
  await page.locator('.req-tab.active .req-tab-main').dblclick();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('textbox')).toHaveValue(own('Read invoice'));
  await page.keyboard.press('Escape');
  await page.getByLabel('Request URL', { exact: true }).click();
  await page.keyboard.press('ControlOrMeta+s');
  await expect(page.locator('.req-open', { hasText: own('Read invoice') })).toBeVisible();
  await expect(openApiRequestName(page)).toHaveText(own('Read invoice'));
});

test('Import, Git sync and Automations are in ⋯, can be pinned, and older pins still load', async ({ page }) => {
  // Saved before Git sync could be pinned.
  await page.addInitScript(() => {
    if (!localStorage.getItem('otto.pagePrefs')) localStorage.setItem('otto.pagePrefs', JSON.stringify({ api: { actions: ['quick-look', 'import'] } }));
  });
  await openApiEditor(page);
  const header = page.getByTestId('page-header');
  await expect(header.getByRole('button', { name: 'Import…', exact: true })).toBeVisible();
  await expect(header.getByRole('button', { name: /^Quick look/ })).toBeVisible();
  await openApiHeaderMenu(page);
  await expect(page.getByRole('menuitem', { name: 'Automations', exact: true })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Import…', exact: true })).toHaveCount(0);
  await page.getByRole('menuitem', { name: 'Customize view', exact: true }).hover();
  const pins = page.locator('.ctx-submenu');
  await expectFullyInViewport(page, pins);
  await pins.getByRole('menuitemcheckbox', { name: 'Sync with Git', exact: true }).click();
  await expect(header.getByRole('button', { name: 'Sync with Git…', exact: true })).toBeVisible();
  await page.reload();
  await expect(header.getByRole('button', { name: 'Sync with Git…', exact: true })).toBeVisible();
});

test('the response: one view menu, search on demand, Tests and Diff always there', async ({ page }) => {
  await page.route('**/api-client/execute', (r) => r.fulfill({ json: {
    status: 200, status_text: 'OK', headers: [{ key: 'Content-Type', value: 'application/json' }], body: '{"id":"inv_42","total":120}', body_base64: '',
    truncated: false, too_large: false, duration_ms: 142, size_bytes: 180, content_type: 'application/json', trace: [],
  } }));
  await openInvoice(page);
  await page.getByLabel('Request URL', { exact: true }).fill('https://billing.example.invalid/v1/invoices/42');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const response = page.getByRole('region', { name: 'Response', exact: true });
  await expect(response.locator('.head')).toContainText('200 OK');
  await expect(response.locator('.head')).toContainText('142 ms, 180 B');
  const tabs = response.getByRole('tablist', { name: 'Response' });
  for (const name of [/^Body/, /^Headers/, /^Tests/, /^Diff/]) await expect(tabs.getByRole('tab', { name })).toBeVisible();
  const field = response.getByRole('textbox', { name: 'Search response text or JSONPath' });
  await expect(field).toHaveCount(0);
  await response.getByRole('button', { name: 'Search the response', exact: true }).click();
  await expect(field).toBeFocused();
  await field.fill('$.total');
  await expect(response).not.toContainText('inv_42');
  await field.press('Escape');
  await expect(field).toHaveCount(0);
  await expect(response).toContainText('inv_42');
  await chooseBodyView(page, 'Tree');
  await expect(response.locator('.tree-wrap')).toBeVisible();
  await response.getByRole('button', { name: /^Body view: / }).click();
  await expect(page.getByRole('menuitem', { name: 'application/json' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await tabs.getByRole('tab', { name: /^Diff/ }).click();
  await expect(response).toContainText(/[Pp]in/);
  await expectNoHorizontalOverflow(page);
});
