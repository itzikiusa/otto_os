import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { daemonCall, expandTreeRoot } from './ide-polyglot-fixtures';
import { apiCtx, daemonInfo } from './seed';

// rc.7 should #5: the Python console on real kernels. Needs two throwaway projects:
//   OTTO_E2E_CONSOLE_JUPYTER=<project whose .venv has ipykernel>
//   OTTO_E2E_CONSOLE_BUILTIN=<project whose .venv has no ipykernel> (the built-in kernel)
// and the daemon run with HOME pointing at a throwaway home. Without them every test
// skips (CI has no kernels).

const PROJECTS = {
  jupyter: process.env.OTTO_E2E_CONSOLE_JUPYTER ?? '',
  builtin: process.env.OTTO_E2E_CONSOLE_BUILTIN ?? '',
} as const;

async function boot(page: Page, kind: keyof typeof PROJECTS, scheme: 'dark' | 'light'): Promise<string> {
  const root = realpathSync(PROJECTS[kind]);
  writeFileSync(join(root, 'calc.py'), 'a = 6\nb = 7\nprint(a * b)\n');
  const c = await apiCtx();
  let wsId = '';
  try {
    wsId = (await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: `Console ${kind} ${Date.now()}`, root_path: root })).id;
  } finally {
    await c.ctx.dispose();
  }
  await page.addInitScript(
    ({ wsId, root, scheme }) => {
      if (sessionStorage.getItem('__ide_console_init')) return;
      sessionStorage.setItem('__ide_console_init', '1');
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_direction', 'ltr');
      localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
      localStorage.setItem('otto.ide.namedProjects.v1', JSON.stringify([{ id: 'proj-console', name: 'Console', folders: [{ path: root, name: 'proj' }], updatedAt: Date.now() }]));
    },
    { wsId, root, scheme },
  );
  await page.goto('/#/ide');
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  await expandTreeRoot(page);
  const f = page.getByTestId('ide-project-tree').locator('button.tree-item[title$="calc.py"], button.tree-item[title="calc.py"]').first();
  await expect(f).toBeVisible({ timeout: 15_000 });
  await f.dblclick();
  await expect(page.getByTestId('ide-tabs-strip').locator('.ide-tab.active')).toContainText('calc.py', { timeout: 15_000 });
  await expect(page.locator('.cm-content')).toContainText('print(a * b)');
  return root;
}

const entries = (page: Page) => page.getByTestId('ide-console-entry');
const input = (page: Page) => page.getByTestId('ide-console-input');

/** Run typed code once the previous run has finished (a run while one runs is refused). */
async function send(page: Page, code: string): Promise<void> {
  if (await entries(page).count()) await expect(entries(page).last()).not.toContainText('In [*]:', { timeout: 60_000 });
  await input(page).fill(code);
  await input(page).press('Enter');
}

/** Python processes the test daemon started (a framework Python re-execs as Python.app, so
 *  match the daemon's children, not the venv path). */
function kernelPids(): string[] {
  const port = new URL(daemonInfo().base).port;
  const daemon = execFileSync('lsof', ['-nP', `-iTCP:${port}`, '-sTCP:LISTEN', '-t']).toString().trim().split('\n')[0];
  let kids: string[] = [];
  try {
    kids = execFileSync('pgrep', ['-P', daemon]).toString().trim().split('\n').filter(Boolean);
  } catch {
    return [];
  }
  return kids.filter((pid) => /python/i.test(execFileSync('ps', ['-o', 'command=', '-p', pid]).toString()));
}

for (const [kind, scheme] of [['jupyter', 'dark'], ['builtin', 'light']] as const) {
  test.describe(`Python console on the ${kind} kernel`, () => {
    test.skip(!PROJECTS[kind], `set OTTO_E2E_CONSOLE_${kind.toUpperCase()} to a throwaway project`);

    test(`run a selection, a line, typed code, variables, history and stop (${kind}, ${scheme})`, async ({ page }, info) => {
      test.setTimeout(180_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await boot(page, kind, scheme);
      expect(kernelPids(), 'nothing runs before code is sent').toEqual([]);

      // Execute Selection in Python Console from the editor's context menu.
      await page.locator('.cm-content').click();
      await page.keyboard.press('Meta+a');
      await page.locator('.cm-content .cm-line').first().click({ button: 'right' });
      await page.getByRole('menuitem', { name: 'Execute Selection in Python Console' }).click();
      await expect(page.getByTestId('ide-python-console')).toBeVisible();
      const kernel = page.getByTestId('ide-console-kernel');
      const chosen = await kernel.evaluate((el) => (el as HTMLSelectElement).selectedOptions[0]?.textContent ?? '');
      console.log(`${kind} console kernel: ${chosen}`);
      expect(chosen).toMatch(kind === 'jupyter' ? /ipykernel/ : /built-in/);
      await expect(entries(page).first()).toContainText('42', { timeout: 60_000 });
      await expect(entries(page).first()).toContainText('In [1]:');

      // ⌥⇧E with no selection runs the current line.
      await page.locator('.cm-content .cm-line').nth(2).click();
      await page.keyboard.press('Alt+Shift+KeyE');
      await expect(entries(page)).toHaveCount(2);
      await expect(entries(page).nth(1)).toContainText('print(a * b)');
      await expect(entries(page).nth(1)).toContainText('42', { timeout: 30_000 });

      // Typed code; the last expression's value shows.
      await send(page, 'c = a + b');
      await expect(entries(page)).toHaveCount(3);
      await send(page, 'c * 2');
      await expect(entries(page).nth(3)).toContainText('26', { timeout: 30_000 });
      // A multi-line block (⇧⏎ adds a line).
      await expect(entries(page).last()).not.toContainText('In [*]:', { timeout: 60_000 });
      await input(page).fill('');
      await input(page).type('for i in range(2):');
      await input(page).press('Shift+Enter');
      await input(page).type('    print("row", i)');
      await input(page).press('Enter');
      await expect(entries(page).nth(4)).toContainText('row 1', { timeout: 30_000 });
      // A traceback.
      await send(page, '1 / 0');
      await expect(entries(page).nth(5)).toContainText('ZeroDivisionError', { timeout: 30_000 });

      // Variables pane.
      await page.getByTestId('ide-console-vars-toggle').click();
      const vars = page.getByTestId('ide-console-var');
      await expect(vars.filter({ hasText: /^\s*c\b/ })).toHaveCount(1, { timeout: 15_000 });
      for (const name of ['a', 'b', 'c']) await expect(page.getByTestId('ide-console-vars')).toContainText(name);
      console.log(`${kind} variables: ${(await vars.allInnerTexts()).map((t) => t.replace(/\s+/g, ' ')).join(' | ')}`);

      // ↑ recalls the last input.
      await input(page).fill('');
      await input(page).press('ArrowUp');
      await expect(input(page)).toHaveValue('1 / 0');
      await input(page).fill('');

      if (kind === 'jupyter') {
        // input() asks in the console; Interrupt stops a long cell.
        await send(page, "name = input('who? ')");
        const ask = page.getByTestId('ide-console-log').locator('input').last();
        await expect(ask).toBeVisible({ timeout: 15_000 });
        await ask.fill('otto');
        await ask.press('Enter');
        await send(page, 'print("hi", name)');
        await expect(entries(page).last()).toContainText('hi otto', { timeout: 30_000 });
        await send(page, 'import time\ntime.sleep(30)');
        await expect(page.getByTestId('ide-console-status')).toHaveText('busy', { timeout: 15_000 });
        await page.getByRole('button', { name: 'Interrupt' }).click();
        await expect(entries(page).last()).toContainText('KeyboardInterrupt', { timeout: 15_000 });
      }

      await page.screenshot({ path: info.outputPath(`console-${kind}-${scheme}.png`) });

      // Restart: the variables go.
      await page.getByRole('button', { name: 'Restart kernel' }).click();
      await expect(page.getByTestId('ide-console-vars')).not.toContainText('int', { timeout: 30_000 });
      await send(page, 'a');
      await expect(entries(page).last()).toContainText('NameError', { timeout: 60_000 });
      expect(kernelPids().length).toBeGreaterThan(0);

      // ⋯ › Stop kernel ends the kernel process.
      await page.getByTestId('ide-console-more').click();
      await page.getByRole('menuitem', { name: 'Stop kernel' }).click();
      await expect.poll(() => kernelPids(), { timeout: 15_000 }).toEqual([]);
    });
  });
}
