import { test, expect } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';

for (const { theme, host, label } of [
  { theme: 'light', host: 'auto', label: 'Ask Otto or search commands' },
  { theme: 'dark', host: 'hidden', label: 'Search commands' },
]) {
  test(`⌘K opens the shell folder in IDE and returns to the same session (${theme}, bar ${host})`, async ({ page }, info) => {
    test.setTimeout(120_000);
    const { ctx, base } = await apiCtx();
    const cwd = tempDir('otto-bar & folder-');
    writeFileSync(join(cwd, 'palette-example.txt'), 'example');
    const wsId = await seedWorkspace(ctx, base);
    const response = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title: 'Palette example', cwd, meta: { origin: 'e2e' } },
    });
    expect(response.ok(), await response.text()).toBeTruthy();
    const { id } = await response.json();
    await ctx.dispose();
    await page.addInitScript(({ workspaceId, scheme, pref }) => {
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_bar_pref', pref);
      localStorage.setItem('otto_workspace', workspaceId);
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_orch_fallback', '0');
    }, { workspaceId: wsId, scheme: theme, pref: host });
    await page.goto(`/#/agents/${id}`);
    await expect(page.getByText('Palette example').first()).toBeVisible({ timeout: 30_000 });

    async function select(query: string, command: string) {
      await page.keyboard.press('Meta+k');
      const bar = page.getByRole('combobox', { name: label, exact: true });
      await expect(bar).toBeFocused();
      await bar.fill(query);
      const list = page.locator(host === 'hidden' ? '#pal-listbox' : '#fb-listbox');
      const selected = list.getByRole('option', { selected: true });
      await expect(selected).toHaveAttribute('data-cmd', command);
      await expect(selected).toContainText(basename(cwd));
      if (process.env.OTTO_PALETTE_SCREENSHOTS) {
        await list.screenshot({ path: info.outputPath(`${theme}-${query}.png`), animations: 'disabled' });
      }
      await bar.press('Enter');
    }
    await select('session folder', `session-folder.${id}`);
    await expect(page.getByText('palette-example.txt', { exact: true }).first()).toBeVisible({ timeout: 30_000 });
    await select('active session', `session.${id}`);
    await expect(page).toHaveURL(new RegExp(`#/agents/${id}$`));
  });
}
