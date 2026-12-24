// MCP approvals on a phone: a waiting request is one card with 44 px
// Approve / Deny, and its raw arguments open in place.
import { test, expect } from '@playwright/test';
import { apiCtx, seedGitRepo, seedWorkspace } from './seed';
import { enableMcpFixtureCatalog } from './mcp-catalog-fixture';
import { expectFingerSized, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('an approval card has finger-sized actions and opens its arguments in place', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await enableMcpFixtureCatalog(ctx, base);
  const { repoId } = await seedGitRepo(ctx, base, ws);
  const title = `Phone approval ${Date.now()}`;
  const r = await ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
    data: { tool: 'otto.create_pr', arguments: { repo_id: repoId, title, description: 'Body', source_branch: `e2e/phone-${Date.now()}`, target_branch: 'main' } },
  });
  expect(((await r.json()) as { decision: string }).decision).toBe('pending_approval');
  await ctx.dispose();
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id as string), ws);
  await page.goto('/#/mcp');
  const row = page.getByTestId('mcp-approval').filter({ hasText: title });
  await expect(row).toBeVisible({ timeout: 30_000 });
  test.skip(!(await page.evaluate(() => window.innerWidth <= 640)), 'phone layouts only');
  // The section tabs take a finger (design review 2, H8).
  await expectFingerSized(...(await page.locator('[data-testid^="mcp-nav-"]').all()));
  await expectNoHorizontalOverflow(page);
  const raw = row.locator('details.raw');
  await expectFingerSized(raw.locator('summary'));
  for (const name of [/^Approve$/, /^Deny$/]) {
    const b = (await row.getByRole('button', { name }).boundingBox())!;
    expect(b.height, `${name} is finger-sized`).toBeGreaterThanOrEqual(44);
  }
  await raw.locator('summary').tap();
  await expect(raw.locator('pre')).toContainText(title);
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: test.info().outputPath('mcp-approval-card.png') });
  // An older link to this request (a notification) lands on the same card.
  await page.goto(`/#/mcp/home/${await row.getAttribute('data-approval-id')}`);
  await expect(page).toHaveURL(/#\/mcp\/requests$/);
  await expect(row).toBeInViewport();
  await row.getByRole('button', { name: 'Approve', exact: true }).tap();
  await expect(row).toHaveCount(0);
});

test('what a call leads to is readable to its end on a phone', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await enableMcpFixtureCatalog(ctx, base);
  const made = await ctx.post(`${base}/api/v1/mcp/auto-approve`, {
    data: { scope: 'workspace', workspace_id: ws, target_kind: 'tool', target: 'otto.comment_pr', name: 'Phone rule' },
  });
  expect(made.ok(), await made.text()).toBeTruthy();
  const { id } = (await made.json()) as { id: string };
  try {
    await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);
    await page.goto('/#/mcp/access');
    test.skip(!(await page.evaluate(() => window.innerWidth <= 640)), 'phone layouts only');
    await page.getByText('All tools', { exact: true }).first().tap();
    await page.getByRole('searchbox', { name: 'Search tools' }).fill('otto.comment_pr');
    const what = page.locator('[data-tool="otto.comment_pr"]').getByTestId('mcp-tool-what');
    await expect(what).toHaveText(/^Runs in \d+ workspaces?$/);
    for (const width of [page.viewportSize()!.width, 320]) {
      await page.setViewportSize({ width, height: 740 });
      expect(await what.evaluate((el) => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight + 1), `${width} px`).toBe(true);
      await expectNoHorizontalOverflow(page);
    }
    await page.screenshot({ path: test.info().outputPath('mcp-tool-line.png') });
  } finally {
    await ctx.delete(`${base}/api/v1/mcp/auto-approve/${id}`);
    await ctx.dispose();
  }
});
