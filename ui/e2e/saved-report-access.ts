import { expect, type Locator, type Page, type TestInfo } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { writeFileSync } from 'node:fs';
import { reportContrast } from './saved-report-contrast';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// The shared baseline is empty. Require zero serious or critical violations
// directly for these saved-report states, including out-of-tree overlays.
export async function checkSavedReportAccess(page: Page, info: TestInfo) {
  const panel = page.getByTestId('ide-security-page');
  const rules = panel.getByTestId('security-review-rules');
  const evidence = process.env.OTTO_E2E_REPORT_VISUALS;
  async function audit(state: string, anchor: Locator, selector = '[data-testid="ide-security-page"]') {
    await expect(anchor).toBeVisible();
    await anchor.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await expectNoHorizontalOverflow(page);
    if (evidence) await page.screenshot({ animations: 'disabled', path: info.outputPath('access-' + state + '.png') });
    const result = await new AxeBuilder({ page }).include(selector)
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
    const violations = result.violations.map(({ id, impact, nodes }) => ({
      id, impact, issues: nodes.map(({ target, failureSummary }) => ({ target, failureSummary })),
    }));
    const contrastTargets = result.incomplete.find(rule => rule.id === 'color-contrast')?.nodes ?? [];
    const computedContrast = evidence
      ? await reportContrast(page, contrastTargets.map(node => node.target.join(' '))) : [];
    const report = { state, selector, computedContrast, version: result.testEngine.version, passed: result.passes.length,
      incomplete: result.incomplete.map(rule => ({
        id: rule.id, nodes: rule.nodes.map(({ target, failureSummary }) => ({ target, failureSummary })),
      })), violations };
    if (evidence) writeFileSync(info.outputPath('access-' + state + '.json'), JSON.stringify(report, null, 2));
    expect(result.passes.length, state + ' checked elements').toBeGreaterThan(0);
    expect.soft(violations.filter(v => v.impact === 'critical' || v.impact === 'serious'), state).toEqual([]);
  }
  const more = page.getByRole('button', { name: 'More actions', exact: true }).first();
  const rows = panel.getByTestId('security-finding-group');
  await expect(rows).toHaveCount(1);
  await audit('initial', rows);
  await more.press('Enter');
  const menu = page.getByRole('menu');
  await expectFullyInViewport(page, menu);
  await audit('menu', menu, '[role="menu"]');
  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await expect(more).toBeFocused();

  await rules.locator('summary').press('Enter');
  const add = rules.getByRole('button', { name: 'New view' });
  await add.press('Enter');
  const name = rules.getByRole('textbox', { name: 'View name' });
  await expect(name).toBeFocused();
  await name.fill('Team examples');
  await page.keyboard.press('Tab');
  await expect(rules.getByRole('combobox', { name: 'View severity' })).toBeFocused();
  await expect(rules.getByRole('status')).toContainText('Choose at least one condition');
  await rules.getByRole('button', { name: 'More conditions' }).press('Space');
  const packageName = rules.getByLabel('Package name');
  const value = 'example-' + 'a'.repeat(130);
  await packageName.fill(value);
  await expect(rules.getByRole('status')).toContainText('2 open');
  await audit('editor', packageName);
  await rules.getByRole('button', { name: 'Save view' }).press('Enter');
  await expect(add).toBeFocused();
  const exportViews = rules.getByRole('button', { name: 'Export views' });
  await exportViews.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Export saved views?' });
  await expectFullyInViewport(page, dialog);
  await audit('dialog', dialog, '[role="dialog"]');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(exportViews).toBeFocused();

  await rules.getByRole('button', { name: 'Show Team examples' }).press('Enter');
  const active = panel.getByRole('button', { name: 'Remove filter Package · ' + value });
  await audit('applied', active);
  const search = panel.getByRole('searchbox', { name: 'Search findings' });
  await search.fill('nothing-matches');
  await expect(panel).toContainText('No matching findings');
  const status = panel.getByRole('status', { name: 'Matching findings' });
  await expect(status).toHaveText('0 findings in 0 groups');
  await audit('empty', search);
  await panel.getByRole('button', { name: 'Clear search', exact: true }).press('Enter');
  await expect(search).toBeFocused();
  await expect(status).toHaveText('2 findings in 1 group');
  await expect(rows).toHaveCount(1);
  const expand = rows.getByRole('button', { name: 'Expand locations' });
  await expect(expand).toHaveAccessibleName(/^Expand locations.*Example terms/);
  await expand.press('Space');
  await expect(rows.getByRole('button', { name: 'Hide locations' })).toHaveAttribute('aria-expanded', 'true');
  const location = rows.locator('.sec-location').first();
  await location.press('Enter');
  const failure = rows.getByRole('alert');
  await expect(failure).toContainText('moved');
  await audit('missing', failure);
  const retry = failure.getByRole('button', { name: 'Retry' });
  const response = page.waitForResponse(res => res.status() === 404 && res.url().includes('/ide/fs/file'));
  await retry.press('Enter');
  await response;
  await expect(retry).toBeFocused({ timeout: 2000 });
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
  await page.setViewportSize({ width: 780, height: 1120 });
  await panel.evaluate(node => { node.setAttribute('dir', 'rtl'); node.style.zoom = '2'; });
  const overflow = await panel.locator('.sec-toolbar, .sec-active-chips, .sec-detail, .sec-occ, .sec-row, .review-rules, .sec-count-row')
    .evaluateAll(nodes => nodes.filter(n => n.scrollWidth > n.clientWidth + 1).map(n => [n.className, n.scrollWidth, n.clientWidth]));
  expect.soft(overflow).toEqual([]);
  await expect(active.locator('span')).toHaveCSS('direction', 'ltr');
  await expect(rows.getByRole('region', { name: 'Review guidance' })).toHaveCSS('direction', 'ltr');
  await expect(page.getByText('View saved', { exact: true })).toBeHidden();
  await audit('zoom-rtl', active);
  await active.press('Enter');
  await expect(panel.getByRole('button', { name: /^Filters/ })).toBeFocused();
}
