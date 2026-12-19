import { test, expect, devices, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

// Keep the app's real navigation, but make the grants independent of the
// isolated daemon's root account. No real voices, synthesis or external calls.
test.use({ serviceWorkers: 'block' });
let workspace = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  try {
    workspace = await seedWorkspace(ctx, base, 'Design and audio permissions');
  } finally {
    await ctx.dispose();
  }
});

async function member(page: Page, product: 'none' | 'view' | 'edit' | 'admin', viewer = false) {
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  const user = { id: 'member', username: 'member', display_name: 'Member', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', r => r.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', r => r.fulfill({ json: { capabilities: { design: 'admin', product } } }));
  if (viewer) await page.route('**/api/v1/workspaces', async r => {
    const response = await r.fetch();
    const rows: { my_role: string }[] = await response.json();
    await r.fulfill({ response, json: rows.map(row => ({ ...row, my_role: 'viewer' })) });
  });
  const requests: string[] = [];
  await page.route(/\/api\/v1\/product\/(tts|audio)\//, async r => {
    const path = new URL(r.request().url()).pathname;
    requests.push(path);
    if (product === 'none' || r.request().method() !== 'GET') return r.fulfill({ status: 403, json: { message: 'not granted' } });
    if (path.endsWith('/providers')) return r.fulfill({ json: [{
      id: 'macos-say', name: 'Test provider', kind: 'macos_say', enabled: true, ready: true,
      default_voice: 'Samantha', supported_formats: ['wav'], builtin: true,
    }] });
    if (path.endsWith('/voices')) return r.fulfill({ json: [{ id: 'Samantha', name: 'Samantha', locale: 'en-US' }] });
    if (path.endsWith('/engine')) return r.fulfill({ json: { state: 'ready' } });
    return r.fulfill({ json: [] });
  });
  return requests;
}

const tabs = (page: Page) => page.getByRole('tablist', { name: 'View' });
const shots = process.env.OTTO_E2E_SHOTS;
const { defaultBrowserType: _, ...phone } = devices['iPhone 14 Pro Max'];
for (const size of ['desktop', 'phone']) {
  test.describe(size, () => {
    if (size === 'phone') test.use(phone);
    test('Design alone keeps 3D, hides audio actions and explains saved Voice links', async ({ page }) => {
      const requests = await member(page, 'none');
      await page.goto('/#/design/create/kinds');
      await expect(page.getByTestId('create-kind-character')).toBeVisible({ timeout: 30_000 });
      await expect(tabs(page).getByRole('tab')).toHaveText(['Create', 'Designs']);
      await expect(page.getByTestId('create-kind-voice')).toHaveCount(0);
      await expect(page.getByTestId('create-kind-sound')).toHaveCount(0);
      await page.goto('/#/product/design/tts');
      await expect(page).toHaveURL(/#\/design\/tts$/);
      await expect(page.getByText('Voice Studio needs Product view access')).toBeVisible();
      await expect(page.getByTestId('tts-studio-page')).toHaveCount(0);
      for (const colorScheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme });
        await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
        await expectNoHorizontalOverflow(page);
        if (shots) await page.screenshot({ path: `${shots}/voice-access-${size}-${colorScheme}.png` });
      }
      await page.getByRole('button', { name: 'Browse designs' }).click();
      await expect(page.getByTestId('design-lobby')).toBeVisible();
      if (size === 'desktop') {
        await page.keyboard.press('Meta+k');
        const input = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
        await input.fill('Go to Brand Kit');
        await expect(page.locator('[data-cmd="design.brand"]')).toBeVisible();
        await input.fill('Go to Voice Studio');
        await expect(page.locator('[data-cmd="design.brand"]')).toHaveCount(0);
        await expect(page.locator('[data-cmd="design.tts"]')).toHaveCount(0);
        await page.keyboard.press('Escape');
      }
      for (const kind of ['voice', 'sound']) {
        await page.goto('/#/design/create/' + kind);
        await expect(page.getByText('Creating audio needs Product edit access')).toBeVisible();
      }
      expect(requests).toEqual([]);
    });
  });
}

for (const [product, viewer] of [['view', false], ['edit', true], ['edit', false], ['admin', false]] as const) {
  test(`Design admin with Product ${product} and workspace ${viewer ? 'viewer' : 'editor'} sees permitted Voice controls`, async ({ page }) => {
    await member(page, product, viewer);
    const writable = product !== 'view' && !viewer;
    await page.goto('/#/design/create/kinds');
    await expect(tabs(page).getByRole('tab')).toHaveText(['Create', 'Designs', 'Voice'], { timeout: 30_000 });
    await expect(page.locator('[data-nav-id="product"]')).toHaveCount(0);
    await expect(page.getByTestId('create-kind-voice')).toHaveCount(writable ? 1 : 0);
    await tabs(page).getByRole('tab', { name: 'Voice' }).click();
    await expect(page.getByTestId('tts-voice-select')).toHaveValue('Samantha');
    await page.getByTestId('tts-script-input').fill('Preview only');
    await expect(page.getByTestId('tts-generate-btn')).toBeEnabled({ enabled: writable });
    await expect(page.getByRole('button', { name: 'Preview voice' })).toHaveCount(writable ? 1 : 0);
    await page.getByTestId('tts-manage-providers').click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await expect(page.getByTestId('tts-add-provider')).toHaveCount(product === 'admin' ? 1 : 0);
  });
}
