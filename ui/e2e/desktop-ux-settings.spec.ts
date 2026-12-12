import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

test.use({ serviceWorkers: 'block' });
test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop audit with explicit responsive viewports');
});

test('MCP arrow keys move focus together with the selected tab', async ({ page }) => {
  await page.goto('/#/mcp');
  // MCP opens on its Overview; Otto's own tools are the next section.
  const overview = page.getByRole('tab', { name: /^Overview/ });
  const tools = page.getByRole('tab', { name: 'Tools', exact: true });
  const profiles = page.getByRole('tab', { name: 'Profiles', exact: true });
  await overview.focus();
  await page.keyboard.press('ArrowRight');
  await expect(tools).toHaveAttribute('aria-selected', 'true');
  await expect(tools).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(profiles).toHaveAttribute('aria-selected', 'true');
  await expect(profiles).toBeFocused();
  await page.keyboard.press('End');
  // Activity is a legacy deep link. Audit is the last visible tab on the default route.
  await expect(page.getByRole('tab', { name: 'Audit', exact: true })).toBeFocused();
  await page.keyboard.press('Home');
  await expect(overview).toBeFocused();
});

test('By-user membership load failure blocks role edits and offers Retry', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  await seedWorkspace(ctx, base);
  const user = await ctx.post(`${base}/api/v1/users`, { data: {
    username: `audit-${Date.now()}`, display_name: 'Audit user', password: 'audit-password-123',
  }});
  expect(user.ok()).toBeTruthy();
  let fail = true;
  await page.route('**/api/v1/workspaces/*/members', async route => {
    if (fail && route.request().method() === 'GET') {
      await route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Membership temporarily unavailable' }) });
    } else await route.continue();
  });
  await page.goto('/#/settings/users');
  await page.getByRole('button', { name: 'By user', exact: true }).click();
  const error = page.getByTestId('load-error');
  await expect(error).toContainText('workspace memberships');
  await expect(page.getByRole('group', { name: 'Set the role in every workspace' })).toHaveCount(0);
  fail = false;
  await error.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.getByRole('group', { name: 'Set the role in every workspace' })).toBeVisible();
  await ctx.dispose();
});

test('holding Enter creates just one personal access token', async ({ page }) => {
  let posts = 0;
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/auth/tokens', async route => {
    if (route.request().method() !== 'POST') return route.continue();
    posts++;
    await held;
    await route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Audit unavailable' }) });
  });
  await page.goto('/#/settings/tokens');
  const label = page.getByLabel('Label (optional)');
  await label.fill('Audit token');
  await label.press('Enter');
  const review = page.getByRole('dialog', { name: 'Review token access' });
  await expect(review).toContainText('10 years');
  expect(posts).toBe(0);
  await review.getByRole('button', { name: 'Create token' }).click();
  await expect(page.getByRole('button', { name: 'Pending…' })).toBeDisabled();
  await expect.poll(() => posts).toBe(1);
  await label.press('Enter');
  await label.press('Enter');
  try { expect(posts).toBe(1); } finally { release(); }
});

test('Plugins load failure recovers with Retry on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  let fail = true;
  await page.route('**/api/v1/plugin-admin', route => fail
    ? route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Temporarily unavailable' }) })
    : route.fulfill({ json: [] }));
  await page.goto('/#/settings/plugins');
  const error = page.getByTestId('load-error');
  await expect(error).toBeVisible();
  await expect(page.getByRole('button', { name: 'Refresh plugins' })).toHaveCount(0);
  fail = false;
  await error.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByText('No plugins installed', { exact: true })).toBeVisible();
  await expect(page.getByLabel('Plugin source')).toBeVisible();
  await page.screenshot({ path: '/tmp/otto-ux-settings-plugins-phone.png' });
});

test('Settings sections remain reachable and titled at desktop and phone widths', async ({ page }) => {
  test.setTimeout(120_000);
  await page.goto('/#/settings/appearance');
  const nav = page.locator('.settings-nav');
  await expect(nav.locator('.settings-nav-item').first()).toBeVisible();
  const labels = await nav.locator('.settings-nav-label').allTextContents();
  for (const width of [1440, 375]) {
    await page.setViewportSize({ width, height: 900 });
    // The shell switches layout on the matchMedia change, a moment after the
    // resize: wait for it, or the desktop list is still on screen at 375 px.
    await expect(page.locator(width <= 640 ? '.shell.bnav' : '.shell:not(.mobile)')).toBeVisible();
    for (const label of labels) {
      // Phone width is a two-level list: an open section hides the list, so
      // go back to it before filtering for the next section.
      const back = page.getByRole('button', { name: 'Back to Settings' });
      const search = page.getByRole('searchbox', { name: 'Filter settings' });
      if (width <= 640) {
        // Phone: an open section is pushed over the list with ‹ Settings in
        // its header; go back to the list (the layout switches a moment after
        // the resize, so wait for one of the two).
        await expect(back.or(search)).toBeVisible();
        if (await back.isVisible()) await back.click();
        await expect(search).toBeVisible();
      }
      await search.fill(label);
      await nav.getByRole('button', { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`) }).first().click();
      // The list's hidden body already titles Appearance: wait for the section itself.
      // A phone pushes the section with ‹ Settings in its header row; a section
      // that holds its own list (Access groups, Context library) shows that
      // list's name there, so the title is checked where it always shows.
      if (width <= 640) await expect(back).toBeVisible();
      else await expect(page.locator('.settings h1.ph-title .ph-title-text')).toHaveText(label);
    }
  }
});

test('Skills Lab search opens a library skill and its Files tab', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const name = `ux-audit-${Date.now()}`;
  const created = await ctx.post(`${base}/api/v1/library/skills`, { data: {
    name, category: 'review', description: 'Audit skill for browser navigation',
    body: '---\ndescription: Audit skill for browser navigation\n---\n\n## Audit workflow\n\nReview the supplied content.',
  }});
  expect(created.ok()).toBeTruthy();
  await page.goto('/#/skills-eval');
  await page.getByRole('searchbox', { name: 'Filter skills' }).fill(name);
  const row = page.getByTestId('skill-row');
  await expect(row).toHaveCount(1);
  await row.click();
  await expect(page.getByTestId('skill-name')).toHaveText(name);
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await expect(page.getByTestId('skill-editor')).toContainText('Audit workflow');
  await expect(page.getByTestId('save-skill')).toBeDisabled();
  await ctx.dispose();
});
