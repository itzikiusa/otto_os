import { expect, test, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

export async function taskTheme(page: Page) {
  const theme = process.env.OTTO_TASK_THEME;
  if (theme === 'dark' || theme === 'light') {
    await page.addInitScript(scheme => { if (window.top === window) localStorage.setItem('otto_scheme', scheme); }, theme);
  }
}

export async function taskEvidence(page: Page, name: string, narrow = false) {
  await expectNoHorizontalOverflow(page);
  if (!process.env.OTTO_TASK_SCREENSHOTS) return;
  const screenshot = async (tag: string) => {
    const theme = process.env.OTTO_TASK_THEME;
    if (theme) await expect(page.locator('html')).toHaveAttribute('data-scheme', theme);
    await page.screenshot({ animations: 'disabled', path: test.info().outputPath(tag + '.png') });
  };
  await screenshot(name);
  if (!narrow) return;
  const before = page.viewportSize()!;
  await page.setViewportSize({ width: 390, height: 844 });
  const dialog = page.getByRole('dialog', { name: 'Workspace tasks', exact: true });
  if (await dialog.count()) {
    await expectFullyInViewport(page, dialog);
    expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  }
  await expectNoHorizontalOverflow(page);
  await screenshot(name + '-phone');
  await page.setViewportSize(before);
}

export async function showTasks(page: Page, bar = false) {
  const search = page.getByRole('combobox', { name: bar ? 'Ask Otto or search commands' : 'Search commands', exact: true });
  if (bar) await expect(page.getByTestId('floating-bar')).toBeAttached();
  await page.keyboard.press('Meta+k');
  await expect(search).toBeFocused();
  await search.fill('workspace tasks');
  const list = page.locator(bar ? '#fb-listbox' : '#pal-listbox');
  const item = list.getByRole('option', { selected: true });
  await expect(item).toHaveAttribute('data-cmd', 'core.workspace-tasks');
  await search.press('Enter');
  const picker = page.getByRole('dialog', { name: 'Workspace tasks', exact: true });
  await expectFullyInViewport(page, picker);
  return picker;
}
