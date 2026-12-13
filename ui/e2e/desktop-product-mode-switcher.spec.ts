import { test, expect, devices, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// The Product mode switcher (Create · Stories · Designs · Voice · Learnings) is
// one control across the four Product pages that show it (Create opens in its
// own focus view): moving between them must change only the
// highlighted segment. Its box (x, y, width, height) and segment order are
// compared across the four routes at a desktop, a tablet and a phone size.

const ROUTES = [
  { path: 'product', active: 'Stories' },
  { path: 'design', active: 'Designs' },
  { path: 'design/tts', active: 'Voice' },
  { path: 'product/learnings', active: 'Learnings' },
];
const shots = process.env.OTTO_E2E_SHOTS;

let wsId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  wsId = await seedWorkspace(ctx, base, 'Mode switcher');
  // A story makes the Stories header carry its crumbs and stage badge.
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/product/drafts`, { data: {} });
  expect(r.ok(), await r.text()).toBeTruthy();
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id as string), wsId);
});

async function switcherOn(page: Page, path: string, active: string) {
  await page.goto(`/#/${path}`);
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  const tabs = page.getByRole('tablist', { name: 'View' });
  await expect(tabs.getByRole('tab', { name: active })).toHaveAttribute('aria-selected', 'true', { timeout: 30_000 });
  await page.waitForLoadState('networkidle').catch(() => {});
  // Let the header's fit pass (a rAF after the last resize) settle.
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const box = (await tabs.boundingBox())!;
  const order = await tabs.getByRole('tab').allTextContents();
  return { box, order: order.map((t) => t.trim()) };
}

function steadyAcross(label: string, use: Parameters<typeof test.use>[0]) {
  test.describe(label, () => {
    test.use(use);
    test(`the mode switcher holds its place on all four Product pages (${label})`, async ({ page }) => {
      test.setTimeout(120_000);
      const seen: { path: string; box: { x: number; y: number; width: number; height: number }; order: string[] }[] = [];
      for (const r of ROUTES) {
        seen.push({ path: r.path, ...(await switcherOn(page, r.path, r.active)) });
        if (shots && label === 'desktop') await page.screenshot({ path: `${shots}/${r.path.replace('/', '-')}.png` });
      }
      const [first] = seen;
      for (const s of seen.slice(1)) {
        expect(s.order, `segment order on #/${s.path}`).toEqual(first.order);
        for (const k of ['x', 'y', 'width', 'height'] as const) {
          expect.soft(Math.abs(s.box[k] - first.box[k]), `switcher ${k} on #/${s.path} vs #/${first.path} (${s.box[k]} vs ${first.box[k]})`).toBeLessThanOrEqual(1);
        }
      }
    });
  });
}

// The phone and tablet profiles run on this project's Chromium (a describe
// can't switch browser engines), with their viewport, touch and DPR.
const strip = ({ defaultBrowserType: _, ...d }: (typeof devices)[string]) => d;
steadyAcross('desktop', { viewport: { width: 1280, height: 800 } });
steadyAcross('tablet', strip(devices['iPad Pro 11']));
steadyAcross('phone', strip(devices['iPhone 14 Pro Max']));

test('Learnings keeps a draft and reveals the saved kind under a filter', async ({ page }) => {
  await page.goto('/#/product/learnings');
  const filters = page.getByRole('group', { name: 'Show learnings' });
  const avoid = filters.getByRole('button', { name: 'Cases to avoid' });
  const follow = filters.getByRole('button', { name: 'Patterns to follow' });
  const open = page.getByRole('button', { name: 'Add learning', exact: true });
  const form = page.locator('.learnings-view .form-card');
  const kind = form.getByLabel('Kind');
  const name = `Keep drafts ${wsId}`;
  const edit = page.getByRole('button', { name: `Edit ${name}`, exact: true });

  await avoid.click();
  await open.click();
  await expect(kind).toHaveValue('avoid');
  await form.getByLabel('Title').fill(name);
  await form.getByRole('button', { name: 'Add reference' }).click();
  await form.getByLabel('Reference', { exact: true }).fill('https://example.org/policy');
  await form.getByRole('button', { name: 'Add reference' }).click();
  await form.getByLabel('Reference', { exact: true }).last().fill('bad-url');
  await expect(form.getByRole('button', { name: 'Add', exact: true })).toBeDisabled();
  await form.getByLabel('Reference', { exact: true }).last().fill('https://example.org/system');
  await form.getByText('Advanced references').click();
  const json = form.getByLabel('References JSON');
  const valid = await json.inputValue();
  await json.fill('[');
  await expect(form.getByText(/Check the JSON syntax/)).toBeVisible();
  await expect(form.getByRole('button', { name: 'Add', exact: true })).toBeDisabled();
  await json.fill(valid);
  await expect(json).toBeFocused();
  if (shots) await page.screenshot({ path: `${shots}/learning-avoid.png` });
  await kind.selectOption('pattern');
  await page.getByRole('button', { name: 'Hide draft' }).click();
  await page.getByRole('button', { name: 'Resume pattern' }).click();
  await expect(kind).toHaveValue('pattern');
  await expect(form.getByLabel('Title')).toHaveValue(name);
  await form.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(follow).toHaveAttribute('aria-pressed', 'true');
  await expect(edit).toBeVisible();

  await edit.click();
  await page.locator('.edit-form').getByLabel('Kind').selectOption('avoid');
  await page.locator('.edit-form').getByRole('button', { name: 'Save' }).click();
  await expect(avoid).toHaveAttribute('aria-pressed', 'true');
  await expect(edit).toBeFocused();

  const card = page.locator('.learning-card').filter({ hasText: name });
  await card.getByRole('checkbox', { name: 'Active' }).uncheck();
  await expect(card.getByRole('checkbox', { name: 'Reactivate' })).toBeVisible();
  await expect(card.getByText(/AI-suggested/)).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Accept', exact: true })).toHaveCount(0);
  await open.click();
  await expect(kind).toHaveValue('avoid');
});
