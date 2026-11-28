import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';

// Switching projects in the IDE starts no shell (owner, 0.7.1-rc.2: "every time
// I switch project on IDE, a new shell is being opened in Agents"). Opening the
// Terminal tab starts ONE shell for the project showing, and coming back to that
// project shows the same shell again. While the Terminal tab stays open across a
// switch, a project without a shell shows the calm "No open terminal" state with
// its New terminal button, like every other dock tab (nothing runs on a switch).

const names = ['term-alpha', 'term-beta', 'term-gamma'] as const;
const roots: Record<string, string> = {};
let wsAlpha = '';
let fixtureDir = '';

interface Row { id: string; cwd?: string | null; meta?: { ide_terminal?: boolean } | null }

/** Every IDE terminal shell in this spec's folders, in any workspace (other specs share the daemon). */
async function ideShells(): Promise<Row[]> {
  const { ctx, base } = await apiCtx();
  const wss = (await (await ctx.get(`${base}/api/v1/workspaces`)).json()) as { id: string }[];
  const out: Row[] = [];
  for (const id of [...wss.map((w) => w.id), 'scratch']) {
    const r = await ctx.get(`${base}/api/v1/workspaces/${id}/sessions`);
    if (!r.ok()) continue;
    const body = (await r.json()) as Row[] | { sessions?: Row[] };
    const rows = Array.isArray(body) ? body : (body.sessions ?? []);
    for (const s of rows) if (s.meta?.ide_terminal === true && (s.cwd ?? '').startsWith(fixtureDir) && !out.some((o) => o.id === s.id)) out.push(s);
  }
  await ctx.dispose();
  return out;
}

test.beforeAll(async () => {
  fixtureDir = tempDir('otto-e2e-ide-term-');
  const { ctx, base: api } = await apiCtx();
  for (const n of names) {
    roots[n] = join(fixtureDir, n);
    mkdirSync(roots[n], { recursive: true });
    writeFileSync(join(roots[n], `${n}.txt`), `${n}\n`);
    const r = await ctx.post(`${api}/api/v1/workspaces`, { data: { name: n, root_path: roots[n] } });
    expect(r.ok()).toBe(true);
    if (n === 'term-alpha') wsAlpha = ((await r.json()) as { id: string }).id;
  }
  await ctx.dispose();
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop IDE');
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.addInitScript((wsId) => {
    if (sessionStorage.getItem('e2e-seeded')) return;
    sessionStorage.setItem('e2e-seeded', '1');
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto.ide.dockOpen', '1');
    localStorage.setItem('otto.ide.dockTab', 'run');
  }, wsAlpha);
});

const switcher = (page: Page) => page.getByTestId('ide-target-switcher');
const popover = (page: Page) => page.getByTestId('ide-workspace-popover');
const termPanel = (page: Page) => page.getByTestId('ide-terminal-panel');

async function pick(page: Page, name: string): Promise<void> {
  if (!(await popover(page).isVisible())) await switcher(page).click();
  await popover(page).getByTestId('ide-workspace-option').filter({ hasText: name }).first().click();
  await expect(switcher(page)).toContainText(name);
  await expect(page.getByTestId('ide-project-tree').getByText(`${name}.txt`)).toBeVisible({ timeout: 15_000 });
}

/** The count holds for a while (a spawn is async: give it time to show up). */
async function expectShellCount(n: number, why: string): Promise<Row[]> {
  await expect.poll(async () => (await ideShells()).length, { message: why, timeout: 5_000 }).toBe(n);
  await new Promise((r) => setTimeout(r, 1_500));
  const rows = await ideShells();
  expect(rows.length, why).toBe(n);
  return rows;
}

test('switching projects starts no shell; the Terminal tab starts one per project and reuses it', async ({ page }) => {
  test.setTimeout(120_000);
  await page.goto('/#/ide');
  await expect(switcher(page)).toContainText('term-alpha', { timeout: 20_000 });
  const before = (await ideShells()).length;
  expect(before).toBe(0);

  // Terminal not showing: switching creates nothing.
  for (const n of ['term-beta', 'term-gamma', 'term-alpha', 'term-beta', 'term-alpha']) await pick(page, n);
  await expectShellCount(0, 'switching with the Run tab showing');

  // The person opens Terminal on alpha: exactly one shell, in alpha.
  await page.getByTestId('ide-tab-terminal').click();
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible({ timeout: 15_000 });
  const [alphaShell] = await expectShellCount(1, 'opening Terminal on alpha');
  expect(alphaShell.cwd).toBe(roots['term-alpha']);

  // Terminal stays open while switching: no shell for beta / gamma, a calm state instead.
  for (const n of ['term-beta', 'term-gamma']) {
    await pick(page, n);
    await expect(termPanel(page)).toContainText('No open terminal');
    await expect(termPanel(page).getByRole('button', { name: 'New terminal' }).first()).toBeVisible();
  }
  await expectShellCount(1, 'switching with the Terminal tab open');

  // Back to alpha: its shell again, not a new one.
  await pick(page, 'term-alpha');
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible();
  await page.getByTestId('ide-tab-run').click();
  await page.getByTestId('ide-tab-terminal').click();
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible();
  expect((await expectShellCount(1, 'back on alpha')).map((s) => s.id)).toEqual([alphaShell.id]);

  // Opening Terminal on beta starts beta's one shell; leaving and coming back reuses it.
  await pick(page, 'term-beta');
  await page.getByTestId('ide-tab-run').click();
  await page.getByTestId('ide-tab-terminal').click();
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible({ timeout: 15_000 });
  const two = await expectShellCount(2, 'opening Terminal on beta');
  expect(two.find((s) => s.id !== alphaShell.id)?.cwd).toBe(roots['term-beta']);
  for (const n of ['term-alpha', 'term-gamma', 'term-beta']) await pick(page, n);
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible();

  // A reload with Terminal open adopts the shells it already has.
  await page.reload();
  await expect(switcher(page)).toContainText(/term-(alpha|beta)/, { timeout: 20_000 });
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible({ timeout: 15_000 });
  for (const n of ['term-gamma', 'term-alpha', 'term-beta', 'term-gamma']) await pick(page, n);
  await expectShellCount(2, 'after a reload and more switching');
});
