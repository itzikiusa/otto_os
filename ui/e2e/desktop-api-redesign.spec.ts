import { test, expect, type APIRequestContext, type Locator } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor, openApiRequestName, openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// API client redesign (2026-09-24):
//   • an empty workspace opens on "Create your first request", not a blank editor
//   • the header's environment switcher is a clamped menu (many environments)
//     and switching updates the button and the {{variable}} colours
//   • ⋯ → Variables used says what each {{var}} resolves to (value / not set)
//   • ⌘S on a new request opens the save sheet with a collection picker;
//     ⌘D duplicates into a new unsaved tab
//   • phone width: no horizontal page scroll, push navigation list ↔ editor;
//     the frame of the first and the last part tab is whole, in RTL too
// Desktop-browser project only.
// ─────────────────────────────────────────────────────────────────────────────

let wsEmpty = '';
let wsFull = '';
// Lists span every workspace, including other workers' beforeAll fixtures.
// Give the visible items distinct names so a strict locator selects our row.
const itemName = (label: string) => `${label} ${wsFull.slice(-8)}`;
// Another worker can already have an active environment. It must not
// resolve this fixture's variables before the user selects Env 07.
const baseVariable = () => `base_url_${wsFull.slice(-8)}`;
const invoiceUrl = () => `{{${baseVariable()}}}/v1/invoices/{{invoice_id}}`;

async function post(ctx: APIRequestContext, url: string, data: unknown): Promise<any> {
  const r = await ctx.post(url, { data });
  if (!r.ok()) throw new Error(`POST ${url} → ${r.status()} ${await r.text()}`);
  return r.json();
}

test.beforeAll(async () => {
  const s = await apiCtx();
  wsEmpty = await seedWorkspace(s.ctx, s.base);
  wsFull = await seedWorkspace(s.ctx, s.base);
  const api = `${s.base}/api/v1/workspaces/${wsFull}/api-client`;
  const col = await post(s.ctx, `${api}/collections`, { name: itemName('Billing') });
  await post(s.ctx, `${api}/requests`, {
    collection_id: col.id, name: itemName('Get invoice'), method: 'GET',
    url: invoiceUrl(), headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' },
  });
  // Enough environments to overflow the window: the switcher must clamp + scroll.
  for (let i = 0; i < 40; i++) {
    await post(s.ctx, `${api}/environments`, { name: itemName(`Env ${String(i).padStart(2, '0')}`), variables: { [baseVariable()]: `https://env${i}.example.com` } });
  }
  await s.ctx.dispose().catch(() => {});
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await taskTheme(page);
  await page.addInitScript(() => localStorage.setItem('otto_rail_expanded', '0'));
});

test('an empty workspace opens on onboarding, and New request shows the editor', async ({ page }) => {
  // API lists now aggregate the person's workspaces, including wsFull and
  // concurrently running specs. Supply an actually empty list for this case.
  await page.route(/\/api-client\/(?:collections|requests\/summaries|history\/summaries)$/, r => r.fulfill({ json: [] }));
  // Other workers can publish request-change events after the empty list.
  await page.route(/\/api-client\/requests\/(?!summaries$)[^/]+$/, r => r.fulfill({ status: 404, json: { message: 'Request not found' } }));
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsEmpty);
  await openPage(page, 'api');
  await expect(page.getByText('Create your first request', { exact: true })).toBeVisible();
  await expect(page.getByLabel('Request URL')).toHaveCount(0);
  await taskEvidence(page, 'api-start', true);
  await page.getByRole('button', { name: 'New request', exact: true }).click();
  await expect(page.getByLabel('Request URL')).toBeFocused();
  await expect(page.locator('.req-tab')).toHaveCount(1);
});

test('environment switcher clamps into the window and drives {{variable}} values', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 600 });
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsFull);
  await openApiEditor(page);
  await page.locator('.req-open', { hasText: itemName('Get invoice') }).click();

  const vars = page.locator('.url-highlight');
  await expect(vars.locator('.var.missing')).toHaveCount(2); // neither variable has been supplied by this fixture yet
  await page.getByRole('button', { name: /^Environment:/ }).click();
  const menu = page.locator('.ctx-menu');
  await page.waitForTimeout(100); // post-render clamp (rAF)
  await expectFullyInViewport(page, menu, 'environment menu');
  await menu.getByRole('menuitem', { name: itemName('Env 07') }).click();

  await expect(page.getByRole('button', { name: itemName('Environment: Env 07') })).toBeVisible();
  await expect(vars.locator('.var.missing')).toHaveCount(1);
  await expect(vars.locator('.var.missing')).toContainText('invoice_id');
  await page.getByRole('button', { name: 'More request actions', exact: true }).click();
  await page.getByRole('menuitem', { name: /^Variables used/ }).click();
  await expect(page.locator('.ctx-menu, .ctx-submenu').filter({ hasText: baseVariable() }).last()).toContainText('https://env7.example.com');
  await page.keyboard.press('Escape');
});

test('⌘S on a new request opens the save sheet; ⌘D duplicates into a new tab', async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsFull);
  await openApiEditor(page);
  await page.getByRole('button', { name: 'New request', exact: true }).click();
  await page.getByLabel('Request URL').fill('https://api.example.com/v1/ping');
  await page.keyboard.press('ControlOrMeta+s');
  const dlg = page.getByRole('dialog', { name: 'Save request' });
  await expect(dlg).toBeVisible();
  await dlg.getByLabel('Name').fill(itemName('Ping'));
  await dlg.getByLabel('Save to').selectOption({ label: itemName('Billing') });
  await dlg.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(page.locator('.req-open', { hasText: itemName('Ping') })).toBeVisible();
  await expect(page.locator('.where')).toContainText(itemName('Billing'));

  const tabs = page.locator('.req-tab');
  const before = await tabs.count();
  await page.getByLabel('Request URL').click();
  await page.keyboard.press('ControlOrMeta+d');
  await expect(tabs).toHaveCount(before + 1);
  await expect(openApiRequestName(page)).toHaveText(`${itemName('Ping')} copy`);
  await expect(page.locator('.where')).toContainText('Not saved');
});

test('phone: no horizontal scroll, and the list is one tap away', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsFull);
  await openApiEditor(page);
  await expectNoHorizontalOverflow(page);
  await page.getByRole('button', { name: 'Back to Requests', exact: true }).click();
  await expect(page.locator('.req-open', { hasText: itemName('Get invoice') })).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await page.locator('.req-open', { hasText: itemName('Get invoice') }).click();
  await expect(page.getByLabel('Request URL')).toHaveValue(invoiceUrl());
  await expectNoHorizontalOverflow(page);
});

/** What cuts off the light part of a selected tab, whose edge is drawn 1 px around it. */
const cutBy = (tab: Locator): Promise<string[]> => tab.evaluate((el) => {
  const box = el.getBoundingClientRect();
  const middle = (box.top + box.bottom) / 2;
  const half = parseFloat(getComputedStyle(el, '::before').blockSize) / 2;
  const edge = { left: box.left - 1, right: box.right + 1, top: middle - half - 1, bottom: middle + half + 1 };
  const cut: string[] = [];
  for (let up = el.parentElement; up && up !== document.body; up = up.parentElement) {
    if (getComputedStyle(up).overflowX === 'visible') continue;
    const clip = up.getBoundingClientRect();
    if (edge.left < clip.left || edge.right > clip.right || edge.top < clip.top || edge.bottom > clip.bottom) cut.push(up.className);
  }
  return cut;
});

test('phone: the first and the last part tab keep their whole frame', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsFull);
  await openApiEditor(page);
  const parts = page.getByRole('tablist', { name: 'Request parts' }).getByRole('tab');
  for (const dir of ['ltr', 'rtl']) {
    await page.evaluate((d) => { document.documentElement.dir = d; }, dir);
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      for (const tab of [parts.first(), parts.last()]) {
        await tab.click();
        await expect(tab).toHaveAttribute('aria-selected', 'true');
        await expect.poll(() => cutBy(tab), `${dir}, ${width} px`).toEqual([]);
      }
      await expectNoHorizontalOverflow(page);
    }
  }
});

test('phone: coming from another list page, the list has its views and its request a way back', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), wsFull);
  await openPage(page, 'database');
  await openPage(page, 'api');
  const views = page.getByRole('tablist', { name: 'Show', exact: true });
  await expect(views.getByRole('tab', { name: 'Requests' })).toHaveAttribute('aria-selected', 'true');
  await page.locator('.req-open', { hasText: itemName('Get invoice') }).click();
  await page.getByRole('button', { name: 'Back to Requests', exact: true }).click();
  await expect(views).toBeVisible();
});

test('the request bar spans both panes and the phone can return from a response', async ({ page }) => {
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), wsFull);
  let calls = 0;
  await page.route('**/api-client/execute', r => {
    calls++;
    return r.fulfill({ json: {
      status: 200, status_text: 'OK', headers: [{key:'Content-Type', value:'application/json'}],
      body: '{"id":"inv_042","status":"paid","currency":"USD","total":8400}', body_base64: '',
      truncated: false, too_large: false, size_bytes: 65, duration_ms: 84, content_type:'application/json', trace: [],
    } });
  });
  await openApiEditor(page);
  await page.locator('.req-open', { hasText: itemName('Get invoice') }).click();
  const url = page.getByLabel('Request URL', { exact: true });
  await expect(url).toHaveValue(invoiceUrl());
  await url.fill('https://billing.example.invalid/v1/invoices/inv_042');
  await url.press('ControlOrMeta+Enter');
  const response = page.getByRole('region', { name: 'Response', exact: true });
  await expect(response).toContainText('200');
  await expect(response).toContainText('inv_042');
  expect(calls).toBe(1);
  const work = await page.locator('.work-split').boundingBox();
  const bar = await page.locator('.request-strip .urlbar').boundingBox();
  expect(bar!.width).toBeGreaterThan(work!.width - 48);
  expect(bar!.y + bar!.height).toBeLessThanOrEqual(work!.y);
  await taskEvidence(page, 'api-send');
  await page.setViewportSize({ width: 390, height: 844 });
  const jump = page.getByRole('navigation', { name: 'Request and response' });
  await jump.getByRole('button', { name: 'Response' }).click();
  await expect(response).toBeInViewport();
  await taskEvidence(page, 'api-response-phone');
  await jump.getByRole('button', { name: 'Edit request' }).click();
  await expect(url).toBeInViewport();
  await expect(url).toHaveValue('https://billing.example.invalid/v1/invoices/inv_042');
  await taskEvidence(page, 'api-request-phone');
});
