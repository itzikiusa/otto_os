import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace, seedVaultDir } from './seed';
import { openPage } from './helpers';

for (const width of [1360, 820, 390]) {
  test(`Split brings the lazy editor to the recovered Vault passage at ${width}px`, async ({ page }) => {
    const { ctx, base } = await apiCtx();
    const ws = await seedWorkspace(ctx, base);
    const { vaultId } = await seedVaultDir(ctx, base, ws);
    const count = width === 820 ? 4200 : 240; // The larger note also exercises the preview worker.
    const paragraphs = Array.from({ length: count }, (_, i) => i === count / 2 ? 'Follow [[auth-api]] for details.' : `Paragraph ${i}.`);
    const response = await ctx.put(`${base}/api/v1/workspaces/${ws}/vault/vaults/${vaultId}/note`, {
      data: { path: 'Checklist.md', content: '# Checklist\n\n' + paragraphs.join('\n\n'), if_hash: '' },
    });
    expect(response.ok()).toBeTruthy();
    await ctx.dispose();
    await page.addInitScript(({ ws, id }) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem(`otto_vault_last:${ws}`, String(id));
      localStorage.setItem('otto_rail_expanded', '0');
    }, { ws, id: vaultId });
    await page.setViewportSize({ width, height: 844 });
    await openPage(page, 'vault');
    await page.locator('.tree').getByText('Checklist', { exact: true }).click();
    const read = page.locator('.note-view .read');
    const link = read.locator('[data-path="services/auth-api.md"]').first();
    await link.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await link.click();
    await expect(link).toHaveCount(0);
    await page.getByTestId('vault-nav-back').click();
    await expect(link).toBeFocused();
    const mode = (name: string) => page.getByTestId('vault-view-mode').getByRole('button', { name, exact: true });
    await mode('Split').click();
    const cm = page.locator('.note-view .cm-scroller');
    const raw = cm.getByText(/Follow .* for details\./);
    await expect(cm).toBeVisible();
    await expect(page.locator('.note-view .note-body')).toHaveAttribute('aria-busy', 'false');
    await expect(raw).toBeInViewport();
    await expect(link).toBeInViewport();
    await cm.evaluate(el => { el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.75; });
    const ratio = (el: Element) => el.scrollTop / (el.scrollHeight - el.clientHeight);
    await expect.poll(() => read.evaluate(ratio)).toBeCloseTo(0.75, 2);
    await read.evaluate(el => { el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.42; });
    await expect.poll(() => cm.evaluate(ratio)).toBeCloseTo(0.42, 2);
    await mode('Edit').click();
    await cm.evaluate(el => { el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.3; });
    await mode('Split').click();
    await expect.poll(() => read.evaluate(ratio)).toBeCloseTo(0.3, 2);
    await mode('Read').click();
    await expect.poll(() => read.evaluate(ratio)).toBeCloseTo(0.3, 2);
  });
}
