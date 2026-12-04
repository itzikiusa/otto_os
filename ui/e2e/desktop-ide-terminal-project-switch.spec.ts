import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';

// The IDE never starts a shell on its own (owner, 0.7.1-rc.2: "I still see a
// shell tab open up when I switch projects on IDE ... No shell tabs should be
// opened at all!"). Not on a project switch, not when the Terminal tab is or
// becomes visible, not on a reload or a return to the IDE with Terminal
// remembered. Only New terminal starts one, in the project showing; that
// project's shell is shown again when you come back to it.

const names = ['term-alpha', 'term-beta', 'term-gamma'] as const;
const roots: Record<string, string> = {};
let wsAlpha = '';
const wsIds: Record<string, string> = {};
let fixtureDir = '';

interface Row { id: string; cwd?: string | null; status?: string; meta?: { ide_terminal?: boolean; show_in_agents?: boolean } | null }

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

// One daemon state across both tests: the shell counts above are exact.
test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  fixtureDir = tempDir('otto-e2e-ide-term-');
  const { ctx, base: api } = await apiCtx();
  for (const n of names) {
    roots[n] = join(fixtureDir, n);
    mkdirSync(roots[n], { recursive: true });
    writeFileSync(join(roots[n], `${n}.txt`), `${n}\n`);
    const r = await ctx.post(`${api}/api/v1/workspaces`, { data: { name: n, root_path: roots[n] } });
    expect(r.ok()).toBe(true);
    wsIds[n] = ((await r.json()) as { id: string }).id;
    if (n === 'term-alpha') wsAlpha = wsIds[n];
  }
  await ctx.dispose();
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop IDE');
  await page.setViewportSize({ width: 1280, height: 800 });
  // The owner's state: the dock open on a remembered Terminal tab.
  await page.addInitScript((wsId) => {
    if (sessionStorage.getItem('e2e-seeded')) return;
    sessionStorage.setItem('e2e-seeded', '1');
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto.ide.dockOpen', '1');
    localStorage.setItem('otto.ide.dockTab', 'terminal');
  }, wsAlpha);
});

const switcher = (page: Page) => page.getByTestId('ide-target-switcher');
const popover = (page: Page) => page.getByTestId('ide-workspace-popover');
const termPanel = (page: Page) => page.getByTestId('ide-terminal-panel');

async function pick(page: Page, name: string): Promise<void> {
  if (!(await popover(page).isVisible())) await switcher(page).click();
  await popover(page).getByTestId('ide-workspace-option').filter({ hasText: name }).first().click();
  await expect(switcher(page)).toContainText(name);
  // New project roots start collapsed by default; expand the root to confirm its file loaded.
  const rootItem = page.getByTestId('ide-project-tree').getByRole('treeitem').filter({ hasText: name }).first();
  await expect(rootItem).toBeVisible({ timeout: 15_000 });
  if ((await rootItem.getAttribute('aria-expanded')) === 'false') await rootItem.click();
  await expect(page.getByTestId('ide-project-tree').getByText(`${name}.txt`)).toBeVisible({ timeout: 15_000 });
}

/** The count holds for a while (a spawn is async: give it time to show up). */
async function expectShellCount(n: number, why: string): Promise<Row[]> {
  await expect.poll(async () => (await ideShells()).length, { message: why, timeout: 5_000 }).toBe(n);
  await new Promise((r) => setTimeout(r, 1_500));
  const rows = await ideShells();
  expect(rows.length, `${why}: ${rows.map((s) => s.cwd).join(', ')}`).toBe(n);
  return rows;
}

async function expectNoTerminal(page: Page): Promise<void> {
  await expect(termPanel(page)).toContainText('No open terminal', { timeout: 15_000 });
  await expect(termPanel(page).getByRole('button', { name: 'New terminal' }).last()).toBeVisible();
}

async function leaveAndReturn(page: Page): Promise<void> {
  await page.goto('/#/agents');
  await expect(termPanel(page)).toHaveCount(0);
  await page.goto('/#/ide');
  await expect(termPanel(page)).toBeVisible({ timeout: 20_000 });
}

test('the IDE starts no shell on its own; New terminal starts one in the project showing and it is reused', async ({ page }) => {
  test.setTimeout(150_000);
  await page.goto('/#/ide');
  await expect(switcher(page)).toContainText('term-alpha', { timeout: 20_000 });

  // Opening the IDE on a remembered Terminal tab starts nothing.
  await expectNoTerminal(page);
  await expectShellCount(0, 'IDE opened with Terminal remembered');

  // Switching projects with Terminal open starts nothing.
  for (const n of ['term-beta', 'term-gamma', 'term-alpha', 'term-beta', 'term-gamma']) {
    await pick(page, n);
    await expectNoTerminal(page);
  }
  await expectShellCount(0, 'switching projects with Terminal open');

  // Terminal becoming the open tab again starts nothing.
  await page.getByTestId('ide-tab-run').click();
  await page.getByTestId('ide-tab-terminal').click();
  await expectNoTerminal(page);
  await expectShellCount(0, 'opening the Terminal tab');

  // Leaving the IDE and coming back (the panel mounts on the last project) starts nothing.
  await leaveAndReturn(page);
  await expectNoTerminal(page);
  await expectShellCount(0, 'returning to the IDE with Terminal remembered');

  // A reload with Terminal remembered starts nothing.
  await page.reload();
  await expect(switcher(page)).toContainText(/term-/, { timeout: 20_000 });
  await expectNoTerminal(page);
  await expectShellCount(0, 'a reload with Terminal remembered');

  // New terminal starts exactly one shell, in THAT project's folder.
  await pick(page, 'term-beta');
  await termPanel(page).getByRole('button', { name: 'New terminal' }).last().click();
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible({ timeout: 15_000 });
  const [betaShell] = await expectShellCount(1, 'pressing New terminal on beta');
  expect(betaShell.cwd).toBe(roots['term-beta']);

  // Other projects stay without a shell; coming back to beta shows the same one.
  for (const n of ['term-alpha', 'term-gamma']) {
    await pick(page, n);
    await expectNoTerminal(page);
  }
  await pick(page, 'term-beta');
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible();
  expect((await expectShellCount(1, 'back on beta')).map((s) => s.id)).toEqual([betaShell.id]);

  // A reload and a return to the IDE re-show beta's shell and add none.
  await page.reload();
  await expect(switcher(page)).toContainText(/term-/, { timeout: 20_000 });
  await pick(page, 'term-beta');
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible({ timeout: 15_000 });
  await leaveAndReturn(page);
  for (const n of ['term-alpha', 'term-gamma', 'term-beta']) await pick(page, n);
  await expect(termPanel(page).getByRole('button', { name: 'Terminal 1' })).toBeVisible();
  expect((await expectShellCount(1, 'after a reload, a return and more switching')).map((s) => s.id)).toEqual([betaShell.id]);
});

// An IDE terminal stays out of Agents (owner, rc.3: "the terminal from the IDE
// should be excluded from the Agents tab, unless the user manually does 'Show
// in Agents'. By default it is false, always."). The daemon keeps listing it;
// a shell started from Agents is not affected.
test('an IDE terminal is hidden from Agents unless Show in Agents is on', async ({ page }) => {
  test.setTimeout(150_000);
  const { ctx, base } = await apiCtx();
  const api = `${base}/api/v1`;
  const session = async (id: string): Promise<Row> => (await (await ctx.get(`${api}/sessions/${id}`)).json()) as Row;
  const busy = async (id: string): Promise<void> => {
    expect((await ctx.post(`${api}/sessions/${id}/input`, { data: { text: 'while :; do echo $RANDOM; sleep 0.3; done\r' } })).ok()).toBe(true);
    await expect.poll(async () => (await session(id)).status, { message: `${id} working`, timeout: 20_000 }).toBe('working');
  };

  // A shell the person starts in Agents.
  const r = await ctx.post(`${api}/workspaces/${wsIds['term-gamma']}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Agents shell gamma', cwd: roots['term-gamma'] },
  });
  expect(r.ok()).toBe(true);
  const agentsShell = (await r.json()) as Row;

  await page.goto('/#/ide');
  await expect(switcher(page)).toContainText('term-alpha', { timeout: 20_000 });
  await pick(page, 'term-gamma');
  await termPanel(page).getByRole('button', { name: 'New terminal' }).last().click();
  const tab = termPanel(page).getByRole('button', { name: 'Terminal 1' });
  await expect(tab).toBeVisible({ timeout: 15_000 });
  await expect.poll(async () => (await ideShells()).filter((x) => x.cwd === roots['term-gamma']).length).toBe(1);
  const ideShell = (await ideShells()).find((x) => x.cwd === roots['term-gamma'])!;
  expect(ideShell.meta?.show_in_agents ?? false).toBe(false);
  await busy(ideShell.id);
  await busy(agentsShell.id);

  const agentsList = (p: Page) => p.getByTestId('agents-list');
  // The Navigator's Agents entry: its badge's words are in the row's name.
  const badge = (p: Page) => p.locator('button[data-nav-id="agents"]:visible').first();
  async function expectAgents(shown: boolean, why: string): Promise<void> {
    await page.goto('/#/agents');
    await expect(agentsList(page), why).toContainText('Agents shell gamma', { timeout: 20_000 });
    if (shown) await expect(agentsList(page), why).toContainText('IDE · term-gamma');
    else await expect(agentsList(page), why).not.toContainText('IDE · term-gamma');
    await expect(badge(page), why).toContainText(new RegExp(`, ${shown ? 2 : 1} working`));
  }
  async function toggleShow(checked: boolean): Promise<void> {
    await page.goto('/#/ide');
    await expect(switcher(page)).toBeVisible({ timeout: 20_000 });
    await pick(page, 'term-gamma');
    await expect(badge(page)).toContainText(new RegExp(`, ${checked ? 2 : 1} working`));
    await expect(tab).toBeVisible({ timeout: 20_000 });
    await tab.click({ button: 'right' });
    const item = page.getByRole('menuitemcheckbox', { name: 'Show in Agents' });
    await expect(item).toHaveAttribute('aria-checked', String(checked));
    await item.click();
    await expect.poll(async () => (await session(ideShell.id)).meta?.show_in_agents === true).toBe(!checked);
  }

  // Default: the daemon has it, Agents and its badge do not.
  await expectAgents(false, 'an IDE terminal by default');
  // Show in Agents: it appears, and stays after a reload.
  await toggleShow(false);
  await expectAgents(true, 'after Show in Agents');
  await page.reload();
  await expect(agentsList(page)).toContainText('IDE · term-gamma', { timeout: 20_000 });
  // Choosing it again hides it again.
  await toggleShow(true);
  await expectAgents(false, 'after Show in Agents is turned off');

  for (const id of [ideShell.id, agentsShell.id]) await ctx.post(`${api}/sessions/${id}/input`, { data: { text: '\u0003' } });
  await ctx.dispose();
});
