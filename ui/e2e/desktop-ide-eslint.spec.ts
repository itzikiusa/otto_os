import { test, expect, type Page } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { daemonCall } from './ide-polyglot-fixtures';
import { apiCtx } from './seed';

// ESLint against the REAL vscode-eslint-language-server and the project's own eslint: a
// monorepo with two packages, each with its own flat config (packages/a: prefer-const,
// packages/b: no-var + eqeqeq). OTTO_E2E_ESLINT_MONO names it, with `npm install` already
// run (Otto never installs eslint); without it the spec is skipped.
//   untrusted → the trust notice; Trust project → the server starts; an error shows as you
//   type; ⌥⏎ applies ESLint's fix; each package lints with its own config and its own
//   server; "Fix ESLint problems on save" fixes the file it saves.

const MONO = process.env.OTTO_E2E_ESLINT_MONO ?? '';
const A = 'let total = 1;\nconsole.log(total);\n';
const B = 'const y = 2;\nconsole.log(y);\n';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });
test.describe.configure({ mode: 'serial' });
test.skip(!MONO, 'set OTTO_E2E_ESLINT_MONO to a monorepo with eslint installed');

const fileA = () => join(MONO, 'packages/a/src/index.js');
const fileB = () => join(MONO, 'packages/b/src/index.js');
const editor = (page: Page) => page.locator('.cm-editor').first();
const lintErrors = (page: Page) => editor(page).locator('.cm-lintRange-error');

async function lspServers(): Promise<Array<{ language: string; root: string }>> {
  const { ctx, base, token } = await apiCtx();
  const status = await daemonCall<{ servers: Array<{ language: string; root: string }> }>(ctx, base, token, 'GET', '/ide/lsp/status');
  await ctx.dispose();
  return status.servers;
}
const eslintRoots = async () => (await lspServers()).filter((s) => s.language === 'eslint').map((s) => s.root);

async function openFile(page: Page, file: string, text: string): Promise<void> {
  await page.goto(`/#/ide?root=${encodeURIComponent(MONO)}&file=${encodeURIComponent(file)}`);
  await expect(editor(page).locator('.cm-content')).toContainText(text.split('\n')[0], { timeout: 30_000 });
}

async function typeAtEnd(page: Page, text: string): Promise<void> {
  await editor(page).locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.type(text);
}

test.beforeAll(() => {
  writeFileSync(fileA(), A);
  writeFileSync(fileB(), B);
});

test('untrusted shows the notice; trusting starts ESLint; errors, fixes and two configs', async ({ page }) => {
  test.setTimeout(180_000);
  await page.addInitScript(() => {
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
  });
  await openFile(page, fileA(), A);

  // 1. Untrusted: the daemon refuses lang=eslint and the notice says why.
  const notice = page.getByTestId('ide-lsp-trust-notice');
  await expect(notice).toContainText('ESLint problems are off: ESLint needs to run this project’s ESLint config.', { timeout: 30_000 });
  await expect(lintErrors(page)).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath('1-untrusted-notice.png') });

  // 2. Trust project… → confirm → the server starts and lints the file.
  await notice.getByTestId('ide-lsp-trust-btn').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('its ESLint config');
  await dialog.getByRole('button', { name: 'Trust project' }).click();
  await expect(notice).toHaveCount(0, { timeout: 30_000 });
  await expect(lintErrors(page)).toHaveCount(1, { timeout: 60_000 });
  await editor(page).locator('.cm-lintRange-error').first().hover();
  await expect(page.locator('.cm-tooltip-lint')).toContainText("'total' is never reassigned", { timeout: 10_000 });
  await page.screenshot({ path: test.info().outputPath('2-trusted-error.png') });
  // Package a's own server, beside the JavaScript server.
  await expect.poll(eslintRoots).toEqual([join(MONO, 'packages/a')]);
  expect((await lspServers()).some((s) => s.language === 'javascript' || s.language === 'typescript')).toBe(true);

  // 3. As you type: a second never-reassigned let is reported without a save.
  await typeAtEnd(page, 'let more = 2;\nconsole.log(more);');
  await expect(lintErrors(page)).toHaveCount(2, { timeout: 20_000 });
  await page.locator('button', { hasText: /^\s*Problems/ }).last().click();
  const problems = page.getByTestId('ide-problems-panel');
  await expect(problems).toContainText("'more' is never reassigned", { timeout: 10_000 });

  // 4. ⌥⏎ on line 1 lists ESLint's fix; applying it rewrites the line.
  await editor(page).locator('.cm-line', { hasText: 'let total' }).click();
  await page.keyboard.press('Alt+Enter');
  const option = page.getByTestId('ide-intention-option').filter({ hasText: 'ESLint: Fix this prefer-const problem' });
  await expect(option).toBeVisible({ timeout: 20_000 });
  await page.screenshot({ path: test.info().outputPath('3-quick-fix.png') });
  await option.click();
  await expect(editor(page).locator('.cm-line').first()).toHaveText('const total = 1;', { timeout: 10_000 });
  await expect(lintErrors(page)).toHaveCount(1, { timeout: 20_000 });
  await expect(problems).not.toContainText("'total' is never reassigned", { timeout: 10_000 });
  await expect(problems).toContainText("'more' is never reassigned");

  // 5. packages/b lints with its own config (no-var, eqeqeq; prefer-const is a's rule).
  await openFile(page, fileB(), B);
  await typeAtEnd(page, 'var z = 1;\nif (z == 1) { console.log(z); }');
  await expect(lintErrors(page)).toHaveCount(2, { timeout: 60_000 });
  await expect(problems).toContainText("Expected '===' and instead saw '=='", { timeout: 10_000 });
  await expect(problems).toContainText('Unexpected var, use let or const instead', { timeout: 10_000 });

  await page.screenshot({ path: test.info().outputPath('4-package-b.png') });
  // Package b's own server; a's stopped once no editor used it (idle stop).
  await expect.poll(eslintRoots, { timeout: 15_000 }).toEqual([join(MONO, 'packages/b')]);
  const servers = await lspServers();
  expect(servers.some((s) => s.language === 'javascript' || s.language === 'typescript')).toBe(true);
  test.info().annotations.push({ type: 'lsp-status', description: JSON.stringify(servers) });
});

test('"Fix ESLint problems on save" fixes the file it saves', async ({ page }) => {
  test.setTimeout(120_000);
  writeFileSync(fileA(), A);
  await page.addInitScript(() => {
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    const key = 'otto.ide.preferences.v1';
    const prefs = JSON.parse(localStorage.getItem(key) ?? '{}');
    localStorage.setItem(key, JSON.stringify({ ...prefs, eslintFixOnSave: true, autoSave: false }));
  });
  await openFile(page, fileA(), A);
  await expect(lintErrors(page)).toHaveCount(1, { timeout: 60_000 });
  await typeAtEnd(page, '// saved');
  await page.keyboard.press('Meta+s');
  await expect.poll(() => readFileSync(fileA(), 'utf8'), { timeout: 20_000 }).toBe('const total = 1;\nconsole.log(total);\n// saved');
  await expect(lintErrors(page)).toHaveCount(0, { timeout: 20_000 });
});

test('dark: the off-by-default "Fix ESLint problems on save" switch', async ({ page }) => {
  test.setTimeout(90_000);
  writeFileSync(fileB(), B);
  await page.addInitScript(() => {
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto_scheme', 'dark');
  });
  await openFile(page, fileB(), B);
  await page.keyboard.press('Meta+,');
  const modal = page.getByTestId('ide-settings-modal');
  await expect(modal).toBeVisible({ timeout: 10_000 });
  const sw = modal.getByRole('switch', { name: 'Fix ESLint problems on save' });
  await expect(sw).toBeVisible();
  await expect(sw).toHaveAttribute('aria-checked', 'false');
  await sw.scrollIntoViewIfNeeded();
  await page.screenshot({ path: test.info().outputPath('5-settings-dark.png') });
});
