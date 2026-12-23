import { test, expect } from '@playwright/test';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';

test('a hidden workspace request cannot close a later dialog or change the page', async ({ page }) => {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  const workspace = { id: 'late-local', name: 'First', root_path: '/sample/First', my_role: 'admin' };
  let creates = 0;
  await page.route('**/api/v1/workspaces', async req => {
    if (req.request().method() !== 'POST') return req.fulfill({ json: [] });
    creates++;
    await wait;
    await req.fulfill({ json: workspace });
  });
  await page.route('**/api/v1/workspaces/late-local/**', req => req.fulfill({ json: [] }));
  await page.goto('/#/connections');
  const add = page.locator('#app-content').getByRole('button', { name: 'Add workspace', exact: true });
  await expect(add).toBeVisible();
  await page.getByTestId('nav-ws-switcher').click();
  await page.getByText('Add workspace…', { exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Add workspace' });
  try {
    await dialog.getByLabel('Project directory').fill(workspace.root_path);
    await dialog.getByRole('button', { name: 'Create workspace' }).click();
    await dialog.getByRole('button', { name: 'Hide', exact: true }).click();
    await expect(dialog).toBeHidden();
    await add.click();
    await dialog.getByLabel('Project directory').fill('/sample/Second');
  } finally {
    release();
  }
  await expect(page.getByText('Workspace created', { exact: true })).toBeVisible();
  await expect(dialog.getByLabel('Project directory')).toHaveValue('/sample/Second');
  await expect(page).toHaveURL(/#\/connections$/);
  expect(creates).toBe(1);
});

for (const action of ['Hide', 'Escape', 'move focus', 'leave page']) {
  test(`Connections keeps keyboard focus after a pending workspace request · ${action}`, async ({ page }) => {
    const workspace = { id: 'pending-local', name: 'First', root_path: '/sample/First', my_role: 'admin' };
    let release!: () => void;
    const wait = new Promise<void>(resolve => { release = resolve; });
    let creates = 0;
    await page.route('**/api/v1/workspaces', async route => {
      if (route.request().method() !== 'POST') return route.fulfill({ json: [] });
      creates++;
      await wait;
      await route.fulfill({ json: workspace });
    });
    await page.route('**/api/v1/workspaces/pending-local/**', route => route.fulfill({ json: [] }));
    await page.goto('/#/connections');
    const center = page.locator('#app-content');
    const add = center.getByRole('button', { name: 'Add workspace', exact: true });
    const switcher = page.getByTestId('nav-ws-switcher');
    await add.click();
    const dialog = page.getByRole('dialog', { name: 'Add workspace' });
    try {
      await dialog.getByLabel('Project directory').fill(workspace.root_path);
      await dialog.getByRole('button', { name: 'Create workspace' }).press('Enter');
      const busy = dialog.getByRole('button', { name: 'Creating…' });
      await expect(busy).toBeDisabled();
      await expect.poll(() => creates).toBe(1);
      // A physical second click while the first POST is held must stay inert.
      const box = await busy.boundingBox();
      if (!box) throw new Error('Missing Create workspace button');
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      if (action === 'Hide') await dialog.getByRole('button', { name: 'Hide' }).click();
      else await page.keyboard.press('Escape');
      await expect(add).toBeFocused();
      if (action === 'move focus') await switcher.focus();
      if (action === 'leave page') {
        await page.getByRole('navigation', { name: /^(Modules|Navigator)$/ }).getByRole('button', { name: 'Agents', exact: true }).click();
        await expect(page).toHaveURL(/#\/agents$/);
        await switcher.focus();
      }
    } finally {
      release();
    }
    await expect(page.getByText('Workspace created', { exact: true })).toBeVisible();
    if (action === 'leave page') await expect(page).toHaveURL(/#\/agents$/);
    else {
      await expect(page).toHaveURL(/#\/connections$/);
      const next = center.getByTestId('page-empty').getByRole('button', { name: 'New connection' });
      await expect(next).toBeVisible();
      if (action !== 'move focus') await expect(next).toBeFocused();
    }
    if (action === 'move focus' || action === 'leave page') await expect(switcher).toBeFocused();
    expect(creates).toBe(1);
  });
}

for (const route of ['connections', 'database']) {
  test(`${route} continues setup after creating its first workspace`, async ({ page }) => {
    const workspace = { id: 'setup-local', name: 'Sample', root_path: '/sample/Sample', my_role: 'admin' };
    let creates = 0;
    await page.route('**/api/v1/workspaces', req => {
      if (req.request().method() === 'POST') {
        creates++;
        return req.fulfill({ json: workspace });
      }
      return req.fulfill({ json: creates ? [workspace] : [] });
    });
    await page.route('**/api/v1/workspaces/setup-local/**', req => req.fulfill({ json: [] }));
    await page.goto(`/#/${route}`);
    const center = page.locator('#app-content');
    await center.getByRole('button', { name: 'Add workspace', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Add workspace' });
    await dialog.getByLabel('Project directory').fill(workspace.root_path);
    await dialog.getByRole('button', { name: 'Create workspace' }).click();
    await expect(dialog).toBeHidden();
    // The empty database workbench already opens the connection library.
    await expect(page).toHaveURL(/#\/connections$/);
    await expect(center.getByText('No connections yet', { exact: true })).toBeVisible();
    await expect(center.getByTestId('page-empty').getByRole('button', { name: 'New connection' })).toBeVisible();
    expect(creates).toBe(1);
  });
}

for (const route of ['connections', 'database', 'api']) {
  test(`${route} explains a missing workspace and lets the user return from setup`, async ({ page }, info) => {
    await page.route('**/api/v1/workspaces', (route) => route.fulfill({ json: [] }));
    // A real daemon may already have a fallback workspace from another test.
    // Limit this conflict to Scratch. Real failures must retain Retry.
    if (route === 'api' && !process.env.OTTO_E2E_FRESH_SCRATCH) {
      await page.route('**/api/v1/workspaces/scratch/api-client/**', (route) =>
        route.fulfill({ status: 409, json: { code: 'conflict', message: 'add a workspace to use the API client' } }));
    }
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    for (const [width, colorScheme] of [[375, 'light'], [1280, 'dark']] as const) {
      await page.setViewportSize({ width, height: 812 });
      await page.emulateMedia({ colorScheme });
      await page.goto('about:blank');
      await page.goto(`/#/${route}`);
      const center = page.locator('#app-content');
      const add = center.getByRole('button', { name: 'Add workspace', exact: true });
      await expect(add).toBeVisible();
      await expectFullyInViewport(page, add);
      await expectNoHorizontalOverflow(page);
      await expect(center.getByText(/couldn’t load collections/i)).toHaveCount(0);
      const folder = process.env.OTTO_E2E_SHOTS;
      if (folder) await page.screenshot({ path: `${folder}/${info.project.name}-${route}-${width}.png`, animations: 'disabled' });
      await add.click();
      const dialog = page.getByRole('dialog', { name: 'Add workspace' });
      await expect(dialog).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();
      await expect(add).toBeFocused();
      await expect(page).toHaveURL(new RegExp(`#/${route}$`));
    }
    expect(errors).toEqual([]);
  });
}

test('API keeps Retry and the request draft when Scratch collections are temporarily unavailable', async ({ page }, info) => {
  await page.route('**/api/v1/workspaces', (route) => route.fulfill({ json: [] }));
  let available = false;
  await page.route('**/api/v1/workspaces/scratch/api-client/**', (route) => {
    if (!available && route.request().url().endsWith('/collections')) {
      return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Temporarily unavailable' } });
    }
    return route.fulfill({ json: [] });
  });
  await page.goto('/#/api');
  const center = page.locator('#app-content');
  const retry = center.getByRole('button', { name: 'Retry', exact: true });
  await expect(retry).toBeVisible();
  await expect(center.getByRole('button', { name: 'Add workspace' })).toHaveCount(0);
  const url = page.getByLabel('Request URL', { exact: true });
  const draft = 'https://example.invalid/unsent';
  await url.fill(draft);
  const folder = process.env.OTTO_E2E_SHOTS;
  if (folder) await page.screenshot({ path: `${folder}/${info.project.name}-retry.png`, animations: 'disabled' });
  available = true;
  await retry.click();
  await expect(center.getByText('No saved requests yet')).toBeVisible();
  await expect(url).toHaveValue(draft);
  await expect(retry).toBeHidden();
  if (folder) await page.screenshot({ path: `${folder}/${info.project.name}-recovered.png`, animations: 'disabled' });
});
