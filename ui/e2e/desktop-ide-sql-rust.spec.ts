import { test, expect, type Page } from '@playwright/test';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { daemonCall } from './ide-polyglot-fixtures';
import { apiCtx } from './seed';

// rc.7 should #7 and #8 against real tools. Needs:
//   OTTO_E2E_SQL_PROJECT=<throwaway folder>  OTTO_E2E_SQL_MYSQL_PORT=<a throwaway MySQL on
//   127.0.0.1, user otto / ottopw, database shopdb>
//   OTTO_E2E_RUST_PROJECT=<throwaway Cargo workspace: app/ using a local #[derive(Hello)]
//   proc macro, with `v.len() == 0` in app/src/main.rs>; rust-analyzer and cargo-clippy
//   on the daemon's PATH, HOME a throwaway home.
// Without them every test skips (CI has neither).

const SQL_PROJECT = process.env.OTTO_E2E_SQL_PROJECT ?? '';
const MYSQL_PORT = Number(process.env.OTTO_E2E_SQL_MYSQL_PORT ?? 0);
const RUST_PROJECT = process.env.OTTO_E2E_RUST_PROJECT ?? '';

const SQL = [
  'CREATE TABLE IF NOT EXISTS orders (id INT PRIMARY KEY, item VARCHAR(40));',
  "INSERT IGNORE INTO orders VALUES (1, 'apple'), (2, 'pear');",
  'SELECT id, item FROM orders ORDER BY id;',
  'DELETE FROM orders WHERE id = 1;',
  '',
].join('\n');

async function boot(page: Page, root: string, file: string, scheme: 'dark' | 'light', conns: { name: string; environment: string; readOnly?: boolean }[] = []): Promise<void> {
  const c = await apiCtx();
  let wsId = '';
  try {
    wsId = (await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: `w1 ${Date.now()}`, root_path: root })).id;
    for (const conn of conns) {
      await daemonCall(c.ctx, c.base, c.token, 'POST', `/workspaces/${wsId}/connections`, {
        name: conn.name, kind: 'mysql', environment: conn.environment, read_only: conn.readOnly ?? false,
        params: { host: '127.0.0.1', port: MYSQL_PORT, user: 'otto', db: 'shopdb' }, secret: 'ottopw',
      });
    }
  } finally {
    await c.ctx.dispose();
  }
  await page.addInitScript(({ wsId, root, scheme }) => {
    if (sessionStorage.getItem('__ide_w1_init')) return;
    sessionStorage.setItem('__ide_w1_init', '1');
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
    localStorage.setItem('otto.ide.namedProjects.v1', JSON.stringify([{ id: 'proj-w1', name: 'W1', folders: [{ path: root, name: 'proj' }], updatedAt: Date.now() }]));
  }, { wsId, root, scheme });
  await page.goto(`/#/ide?root=${encodeURIComponent(root)}&file=${encodeURIComponent(join(root, file))}`);
  await expect(page.getByTestId('ide-tabs-strip').locator('.ide-tab.active')).toContainText(file.split('/').pop()!, { timeout: 30_000 });
}

/** Put the caret on the line containing `text`, then pick `item` from the editor's ⋯ menu. */
async function moreAt(page: Page, text: string, item: string, left = 0): Promise<void> {
  await page.locator('.cm-line', { hasText: text }).first().click();
  await page.keyboard.press('End');
  for (let i = 0; i < left; i += 1) await page.keyboard.press('ArrowLeft');
  await page.getByTestId('ide-editor-more-btn').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: item }).click();
}

const dialog = (page: Page) => page.getByRole('dialog');
const grid = (page: Page) => page.getByTestId('ide-sql-panel');
const result = (page: Page) => page.getByTestId('ide-sql-result');

/** Run the statement on the line containing `text` and wait until the tab shows it ran. */
async function runLine(page: Page, text: string): Promise<void> {
  await moreAt(page, text, 'Run SQL statement');
  await expect(page.getByTestId('ide-sql-statement')).toContainText(text, { timeout: 30_000 });
}

test.describe('Run a .sql file on a saved connection', () => {
  test.skip(!SQL_PROJECT || !MYSQL_PORT, 'set OTTO_E2E_SQL_PROJECT and OTTO_E2E_SQL_MYSQL_PORT');

  test('choose the connection once, see rows, and the production guard stops a DELETE', async ({ page }, info) => {
    test.setTimeout(180_000);
    const root = realpathSync(SQL_PROJECT);
    writeFileSync(join(root, 'orders.sql'), SQL);
    await boot(page, root, 'orders.sql', 'dark', [{ name: 'w1-dev', environment: 'dev' }, { name: 'w1-prod', environment: 'prod' }, { name: 'w1-ro', environment: 'dev', readOnly: true }]);

    // First run of the file: asked which connection, once.
    await moreAt(page, 'CREATE TABLE', 'Run SQL statement');
    await expect(dialog(page)).toContainText('Run this file on which connection?');
    await dialog(page).getByRole('button', { name: 'w1-dev', exact: true }).click();
    await expect(page.getByTestId('ide-tab-sql')).toBeVisible();
    await expect(grid(page).getByTestId('ide-sql-connection')).toContainText('w1-dev');
    await expect(page.getByTestId('ide-sql-statement')).toContainText('CREATE TABLE', { timeout: 30_000 });
    await expect(result(page)).not.toContainText('Running', { timeout: 30_000 });
    await runLine(page, 'INSERT IGNORE');
    await expect(dialog(page)).toHaveCount(0);
    await expect(result(page)).toContainText('2 row(s) affected', { timeout: 30_000 });
    await runLine(page, 'SELECT id, item');
    await expect(result(page)).toContainText('apple', { timeout: 30_000 });
    await expect(result(page)).toContainText('pear');
    await page.screenshot({ path: info.outputPath('1-sql-rows-dark.png') });

    // The same file on the production connection: a write is refused there (this daemon
    // enforces access on production, so it needs an approved reviewed change — the
    // Explorer's path, unchanged); reads still run.
    await grid(page).getByTestId('ide-sql-connection').click();
    await dialog(page).getByRole('button', { name: 'w1-prod · Production' }).click();
    await expect(grid(page).getByTestId('ide-sql-connection')).toContainText('w1-prod');
    await runLine(page, 'DELETE FROM orders');
    await expect(result(page)).toContainText(/review_required|confirm/i, { timeout: 30_000 });
    await page.screenshot({ path: info.outputPath('2-prod-guard-dark.png') });
    if (await dialog(page).count()) await dialog(page).getByRole('button', { name: 'Cancel' }).click();
    await runLine(page, 'SELECT id, item');
    await expect(result(page)).toContainText('apple', { timeout: 30_000 });

    // A Read-only connection refuses the write outright.
    await grid(page).getByTestId('ide-sql-connection').click();
    await dialog(page).getByRole('button', { name: 'w1-ro · Read-only' }).click();
    await runLine(page, 'DELETE FROM orders');
    await expect(result(page)).toContainText(/read-only connection/i, { timeout: 30_000 });
    await page.emulateMedia({ colorScheme: 'light' });
    await page.screenshot({ path: info.outputPath('3-read-only-refused.png') });
    await runLine(page, 'SELECT id, item');
    await expect(result(page)).toContainText('apple', { timeout: 30_000 });
    await page.screenshot({ path: info.outputPath('4-rows-still-there.png') });
  });
});

test.describe('Rust: Clippy on save and Expand macro recursively', () => {
  test.skip(!RUST_PROJECT, 'set OTTO_E2E_RUST_PROJECT');

  test('Clippy lints reach Problems after the switch, and a derive expands', async ({ page }, info) => {
    test.setTimeout(300_000);
    const root = realpathSync(RUST_PROJECT);
    // What the editor and rust-analyzer say to each other (the evidence the switch reached it).
    const frames: string[] = [];
    page.on('websocket', (ws) => {
      if (!/lsp/.test(ws.url())) return;
      const keep = (dir: string) => (f: { payload: string | Buffer }) => {
        const s = String(f.payload);
        if (/didChangeConfiguration|"check"|publishDiagnostics|expandMacro|showMessage|serverStatus/.test(s)) frames.push(`${dir} ${s.slice(0, 600)}`);
      };
      ws.on('framesent', keep('>>'));
      ws.on('framereceived', keep('<<'));
    });
    const dump = () => writeFileSync(info.outputPath('lsp-frames.txt'), frames.join('\n'));
    page.on('close', dump);
    await boot(page, root, 'app/src/main.rs', 'light');
    // rust-analyzer answered initialize (with `check`): the switch below changes a running server.
    await expect(page.getByTestId('ide-status-language')).toHaveAttribute('title', 'Rust: rust-analyzer is running', { timeout: 120_000 });

    await page.keyboard.press('Meta+,');
    const modal = page.getByTestId('ide-settings-modal');
    await expect(modal).toBeVisible({ timeout: 10_000 });
    await modal.getByTestId('ide-settings-nav-lang.rust').click();
    const sw = modal.getByRole('switch', { name: 'Check with Clippy on save' });
    await expect(sw).toHaveAttribute('aria-checked', 'false');
    await sw.click();
    await page.screenshot({ path: info.outputPath('5-clippy-setting-light.png') });
    await page.getByTestId('ide-settings-ok').click();
    await expect(modal).toHaveCount(0);

    // Save: rust-analyzer's check on save is now cargo clippy (saved again while it still loads the workspace).
    await page.getByTestId('ide-tab-problems').click();
    const problems = page.getByTestId('ide-problems-panel');
    await expect(async () => {
      await page.locator('.cm-line', { hasText: 'fn main()' }).first().click();
      await page.keyboard.press('End');
      await page.keyboard.type(' ');
      await page.keyboard.press('Meta+s');
      await expect(problems).toContainText('length comparison to zero', { timeout: 25_000 });
    }).toPass({ timeout: 200_000 });
    await page.screenshot({ path: info.outputPath('6-clippy-problems-light.png') });

    // The derive's name: rust-analyzer's recursive expansion in the Macro Expansion tab.
    await moreAt(page, '#[derive(Debug, Hello)]', 'Expand macro recursively', 3);
    await expect(page.getByTestId('ide-macro-expansion')).toContainText('impl Point', { timeout: 30_000 });
    await expect(page.getByTestId('ide-macro-panel')).toContainText('Hello');
    await page.screenshot({ path: info.outputPath('7-macro-expansion-light.png') });
    dump();
  });
});
