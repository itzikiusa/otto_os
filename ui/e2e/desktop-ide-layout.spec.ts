import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { bootPolyglotIde, createPolyglotSeed, openPolyglotFile, type PolyglotWorkspaceSeed } from './ide-polyglot-fixtures';

// The IDE's frame: one header (project, branch, search, run group, icons), the explorer's
// views as icons, one bottom row of tool panels with the file's state on its right, and a
// panel with a title and ✕.

let seed: PolyglotWorkspaceSeed;

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (!dir) return;
  mkdirSync(join(dir, 'ide-layout'), { recursive: true });
  await page.screenshot({ path: join(dir, 'ide-layout', name + '.png') });
}

const setRun = (page: Page, status: 'running' | 'passed') =>
  page.evaluate(async (status) => {
    // @ts-expect-error Vite serves the module in the browser
    const { ide } = await import('/src/modules/ide/ideStore.svelte.ts');
    ide.activeRun = { id: 'run_layout', title: 'go run ./app', runner: 'go', status, output: ['listening'], tests: [] };
  }, status);

test.describe('IDE layout', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ viewport: { width: 1440, height: 900 } });

  test.beforeAll(async () => {
    test.setTimeout(60_000);
    seed = await createPolyglotSeed();
  });
  test.afterAll(() => {
    if (seed?.workspaceRoot) rmSync(seed.workspaceRoot, { recursive: true, force: true });
  });
  test.beforeEach(async ({}, info) => {
    test.skip(info.project.name !== 'desktop-browser', 'desktop layout');
  });

  for (const scheme of ['light', 'dark'] as const) {
    test(`one header, one bottom row, a panel with a title (${scheme})`, async ({ page }) => {
      test.setTimeout(90_000);
      await bootPolyglotIde(page, seed, scheme);
      await openPolyglotFile(page, 'app', 'main.go');
      const header = page.getByTestId('page-header').first();

      // Project, branch, search, target, Run, then icons: in that order on one row.
      const ids = ['ide-target-switcher', 'ide-status-branch', 'ide-search-field', 'ide-run-config-select', 'ide-run-btn', 'ide-debug-btn', 'ide-toggle-agent', 'ide-more-btn'];
      let x = -1;
      for (const id of ids) {
        const el = header.getByTestId(id);
        await expect(el, id).toBeVisible({ timeout: 15_000 });
        const box = (await el.boundingBox())!;
        expect(box.x, `${id} follows the one before`).toBeGreaterThan(x);
        x = box.x;
      }
      await expect(header.getByTestId('ide-search-field')).toContainText('Files, symbols, actions');
      await expect(header.getByRole('button', { name: 'Security', exact: true })).toBeVisible();

      // The project button starts where the other pages have their title.
      const start = await header.locator('.ph-row').first().evaluate((el) => el.getBoundingClientRect().left + parseFloat(getComputedStyle(el).paddingInlineStart));
      expect(Math.abs((await header.getByTestId('ide-target-switcher').boundingBox())!.x - start)).toBeLessThanOrEqual(1);

      // The explorer's views are icons that keep their names.
      for (const name of ['Files', 'Structure', 'Breakpoints']) {
        await expect(page.getByTestId('ide-project-tree').getByRole('tab', { name })).toBeVisible();
      }

      // The bottom row spans the page and opens panels; ✕ closes the panel, not the row.
      const row = page.getByTestId('ide-status-strip');
      const [rowBox, pageBox] = [(await row.boundingBox())!, (await page.getByTestId('ide-page').boundingBox())!];
      expect(Math.abs(rowBox.width - pageBox.width)).toBeLessThanOrEqual(1);
      await expect(row.getByTestId('ide-status-cursor')).toContainText('Ln 1');
      await expect(row.getByTestId('ide-status-language')).toHaveText('Go');
      const dock = page.getByTestId('ide-bottom-dock');
      await row.getByTestId('ide-tab-problems').click();
      await expect(dock.getByRole('heading', { name: 'Problems', exact: true })).toBeVisible();
      await expect(row.getByTestId('ide-tab-problems')).toHaveAttribute('aria-selected', 'true');
      await shot(page, `problems-${scheme}`);
      await dock.getByRole('button', { name: 'Close panel' }).click();
      await expect(dock).toBeHidden();
      await expect(row.getByTestId('ide-tab-problems')).toHaveAttribute('aria-selected', 'false');
      await row.getByTestId('ide-tab-problems').click();
      await expect(dock).toBeVisible();
      await expectNoHorizontalOverflow(page);
    });
  }

  test('Stop takes the place of Run while something runs, and another run can still start', async ({ page }) => {
    await bootPolyglotIde(page, seed);
    await openPolyglotFile(page, 'app', 'main.go');
    await expect(page.getByTestId('ide-run-btn')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByTestId('ide-stop-btn')).toHaveCount(0);
    await setRun(page, 'running');
    await expect(page.getByTestId('ide-stop-btn')).toHaveText('Stop');
    await expect(page.getByTestId('ide-run-btn')).toHaveCount(0);
    await page.getByTestId('ide-run-config-select').click();
    await expectFullyInViewport(page, page.getByTestId('ide-run-another-btn'), 'Run another');
    await expect(page.getByTestId('ide-edit-configs-btn')).toBeVisible();
    await page.keyboard.press('Escape');
    await setRun(page, 'passed');
    await expect(page.getByTestId('ide-run-btn')).toBeVisible();
  });

  test('+ opens a panel that is not on the row, and it comes back after a reload', async ({ page }) => {
    await bootPolyglotIde(page, seed);
    await openPolyglotFile(page, 'app', 'main.go');
    await expect(page.getByTestId('ide-tab-sql')).toHaveCount(0);
    await page.getByRole('button', { name: 'More panels' }).click();
    await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'SQL', exact: true }).click();
    await expect(page.getByTestId('ide-tab-sql')).toHaveAttribute('aria-selected', 'true');
    await page.reload();
    await expect(page.getByTestId('ide-tab-sql')).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
    await expect(page.getByTestId('ide-bottom-dock').getByRole('heading', { name: 'SQL', exact: true })).toBeVisible();
  });

  test('one row of files and tools over the code, the path in the bottom row, one line per problem', async ({ page }) => {
    await bootPolyglotIde(page, seed);
    await openPolyglotFile(page, 'app', 'main.go');
    const subbar = page.getByTestId('ide-editor-subbar'), tabs = page.getByTestId('ide-tabs-strip');
    await expect(subbar.getByTestId('ide-editor-more-btn')).toBeVisible({ timeout: 15_000 });
    const [toolsBox, tabsBox] = [(await subbar.boundingBox())!, (await tabs.boundingBox())!];
    expect(Math.abs(toolsBox.y + toolsBox.height / 2 - tabsBox.y - tabsBox.height / 2), 'the tools share the tabs row').toBeLessThanOrEqual(2);
    await expect(page.getByTestId('ide-status-strip').getByTestId('ide-crumb-file')).toHaveText('main.go');
    // The line with the cursor is a band.
    const band = page.locator('.ide-editor-area .cm-activeLine').first();
    await expect(band).toHaveCount(1);
    expect(await band.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toMatch(/, 0\)$|transparent/);

    // Breakpoints and ▶ stand before the line numbers; only folds, warnings and changes are
    // between them and the code, which stays where it is when a mark appears.
    const editor = page.locator('.ide-editor-area .cm-editor').first();
    const box = async (sel: string) => (await editor.locator(sel).first().boundingBox())!;
    const [marks, numbers, code] = [await box('.cm-ide-bp-gutter'), await box('.cm-lineNumbers'), await box('.cm-line')];
    expect(marks.x + marks.width).toBeLessThanOrEqual(numbers.x + 1);
    expect(code.x - numbers.x - numbers.width).toBeLessThanOrEqual(44);
    const third = editor.locator('.cm-lineNumbers .cm-gutterElement').filter({ hasText: /^3$/ }).first();
    await third.click();
    await expect(editor.locator('.cm-ide-bp-gutter .cm-ide-bp-marker:not(.cm-ide-bp-preview)')).toHaveCount(1);
    expect((await box('.cm-line')).x).toBe(code.x);
    await shot(page, 'breakpoint');
    await third.click();

    await page.getByTestId('ide-tab-problems').click();
    await page.evaluate(async () => {
      // @ts-expect-error Vite serves the module in the browser
      const { ide } = await import('/src/modules/ide/ideStore.svelte.ts');
      // Not in main.go: its language server's own report would replace them.
      const path = ide.target.root + '/notes/roadmap.md';
      const at = (line: number, severity: string, message: string) => ({ path, line, column: 1, severity, message, source: 'vet' });
      ide.problems = [at(3, 'error', 'missing value'), at(5, 'warning', 'unused result')];
    });
    const dock = page.getByTestId('ide-bottom-dock'), panel = page.getByTestId('ide-problems-panel');
    await expect(panel.getByText('roadmap.md:3')).toBeVisible();
    // The row's actions wait for the pointer or the keyboard, and its ⋯ has them too.
    const fix = panel.getByTestId('ide-problem-apply-quickfix').first();
    const shown = () => fix.evaluate((el) => getComputedStyle(el.parentElement!).opacity);
    await page.getByTestId('ide-status-cursor').hover();
    await expect.poll(shown).toBe('0');
    await panel.getByRole('button', { name: /missing value/ }).focus();
    await page.keyboard.press('Tab');
    await expect(panel.getByRole('button', { name: 'Copy diagnostic message' }).first()).toBeFocused();
    await expect.poll(shown).toBe('1');
    await panel.getByRole('button', { name: 'More quick fix options' }).first().click();
    await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Ask Agent to fix…' })).toBeVisible();
    await page.keyboard.press('Escape');
    await shot(page, 'problem-actions');
    // The title row's funnel brings the filters; ⋯ has the rest.
    await expect(panel.getByRole('searchbox', { name: 'Filter problems' })).toHaveCount(0);
    await dock.getByTestId('ide-problems-filter-btn').click();
    await panel.getByRole('button', { name: /^Errors/ }).click();
    await expect(panel.getByText('unused result')).toHaveCount(0);
    await dock.getByTestId('ide-problems-filter-btn').click();
    await expect(panel.getByText('unused result')).toBeVisible();
    await dock.getByTestId('ide-problems-more').click();
    await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Group by file' }).click();
    await expect(panel.getByRole('button', { name: /notes\/roadmap\.md/ })).toHaveAttribute('aria-expanded', 'true');
    await dock.getByTestId('ide-problems-more').click();
    await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Clear diagnostics' }).click();
    await expect(panel).toContainText('No reported problems');
  });

  test('a narrow window keeps every header control on the row, with search as an icon', async ({ page }) => {
    await page.setViewportSize({ width: 960, height: 800 });
    await bootPolyglotIde(page, seed);
    await openPolyglotFile(page, 'app', 'main.go');
    for (const id of ['ide-target-switcher', 'ide-search-field', 'ide-run-config-select', 'ide-run-btn', 'ide-debug-btn', 'ide-toggle-agent', 'ide-more-btn']) {
      await expect(page.getByTestId(id), id).toBeVisible({ timeout: 15_000 });
      await expectFullyInViewport(page, page.getByTestId(id), id);
    }
    await expect(page.getByTestId('ide-search-field')).not.toContainText('Files');
    await page.getByTestId('ide-search-field').click();
    await expect(page.getByTestId('ide-quick-open')).toBeVisible();
  });
});
