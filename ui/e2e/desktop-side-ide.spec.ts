import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { daemonCall, seedPolyglotFiles } from './ide-polyglot-fixtures';
import { apiCtx } from './seed';

test.use({ serviceWorkers: 'block' });

let seed: { workspaceId: string; root: string } | null = null;
async function getSeed(): Promise<{ workspaceId: string; root: string }> {
  if (seed) return seed;
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-side-ide-')));
  seedPolyglotFiles(root);
  writeFileSync(join(root, 'notes', 'explore.ipynb'), JSON.stringify({ cells: [{ cell_type: 'code', source: ['x = 1'], metadata: {}, outputs: [], execution_count: null }], metadata: {}, nbformat: 4, nbformat_minor: 5 }));
  const c = await apiCtx();
  try {
    const ws = await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: `Side IDE ${Date.now()}`, root_path: root });
    seed = { workspaceId: ws.id, root };
    return seed;
  } finally {
    await c.ctx.dispose();
  }
}

async function bootIde(page: Page, pane = 'files'): Promise<void> {
  const s = await getSeed();
  await page.addInitScript(
    ({ wsId, root, pane }) => {
      if (sessionStorage.getItem('__side_ide_init')) return;
      sessionStorage.setItem('__side_ide_init', '1');
      sessionStorage.setItem('otto.ide.stackPane', pane);
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem('otto_direction', 'ltr');
      localStorage.setItem('otto.ide.agent.provider', 'claude');
      localStorage.setItem('otto.ide.namedProjects.v1', JSON.stringify([{ id: 'proj-side', name: 'otto-web', folders: [{ path: root, name: 'otto-web' }], updatedAt: Date.now() }]));
    },
    { wsId: s.workspaceId, root: s.root, pane },
  );
  await page.goto('/#/ide');
  await expect(page.getByTestId('ide-page')).toBeVisible({ timeout: 20_000 });
}

async function shot(page: Page, name: string): Promise<void> {
  const out = process.env.OTTO_E2E_SHOTS;
  if (!out) return;
  mkdirSync(out, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
    await page.screenshot({ path: join(out, `${name}-${scheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

const tree = (page: Page) => page.getByTestId('ide-project-tree');
const row = (page: Page, rel: string) => tree(page).locator(`button.tree-item[title="${rel}"]`).first();

// The IDE's side surfaces on a desktop (design.md §3, §7): the explorer is a
// ListPane whose views are its header (Files | Structure | Breakpoints · + ·
// ⋯); ⋯ starts with "Hide Files ⌘B"; while hidden "Show Files" sits in the
// page header; ⌘B toggles it; its width persists under otto.pane.ide.list.w
// (the old otto.ide.treeW is read once). The agent is the Detail pane
// (⌥⌘B / its ✕ / Esc).

test.use({ viewport: { width: 1440, height: 900 } });

test('explorer pane header, hide / show, ⌘B, width key; agent Detail pane', async ({ page }) => {
  test.setTimeout(120_000);
  await page.addInitScript(() => { if (!localStorage.getItem('otto.pane.ide.list.w')) localStorage.setItem('otto.ide.treeW', '300'); });
  await bootIde(page, 'editor');
  await expect(tree(page)).toBeVisible({ timeout: 20_000 });
  await expect(tree(page).getByTestId('ide-tree-tab-files')).toBeVisible();
  await expect.poll(() => page.evaluate(() => localStorage.getItem('otto.pane.ide.list.w'))).toBe('300');
  const root = tree(page).getByTestId('ide-tree-root-node').getByRole('treeitem');
  await expect(root).toBeVisible();
  if ((await root.getAttribute('aria-expanded')) !== 'true') await root.click();
  await expect(root).toHaveAttribute('aria-expanded', 'true');
  const dir = row(page, 'app');
  await expect(dir).toBeVisible({ timeout: 15_000 });
  if ((await dir.getAttribute('aria-expanded')) !== 'true') await dir.click();
  await row(page, 'app/main.go').click();
  await expect(row(page, 'app/main.go')).toHaveAttribute('aria-selected', 'true');
  await shot(page, 'ide-desktop');

  // ⋯ › Hide Files; "Show Files" in the page header brings it back.
  await page.getByTestId('ide-project-tree-more').click();
  await page.getByRole('menuitem', { name: /Hide Files/ }).click();
  await expect(tree(page)).toBeHidden();
  await expect(page.getByTestId('show-list-pane')).toBeVisible();
  await page.getByTestId('show-list-pane').click();
  await expect(tree(page)).toBeVisible();
  // With the caret in the code ⌘B is the editor's (Go to Definition): the pane
  // stays. From the page it toggles that pane, and it is remembered.
  await page.locator('.ide-editor-area .cm-content').first().click();
  await page.keyboard.press('Meta+b');
  await row(page, 'app/main.go').focus();
  await expect(tree(page)).toBeVisible();
  await page.keyboard.press('Meta+b');
  await expect(tree(page)).toBeHidden();
  await expect.poll(() => page.evaluate(() => localStorage.getItem('otto.pane.ide.list.hidden'))).toBe('1');
  await page.keyboard.press('Meta+b');
  await expect(tree(page)).toBeVisible();

  // The agent: the Detail pane, inline at 1440.
  await page.getByTestId('ide-toggle-agent').click();
  const agent = page.getByTestId('ide-agent');
  await expect(agent).toBeVisible();
  await expect(agent.getByTestId('ide-agent-sessions')).toBeVisible();
  await shot(page, 'ide-desktop-agent');
  await page.getByTestId('ide-agent-close').click();
  await expect(agent).toBeHidden();
  // Structure view.
  await tree(page).getByTestId('ide-tree-tab-structure').click();
  await expect(page.locator('.struct-row').first()).toBeVisible({ timeout: 20_000 });
  await shot(page, 'ide-desktop-structure');

  // The notebook's kernel variables: a Detail pane beside the cells.
  await tree(page).getByTestId('ide-tree-tab-files').click();
  const notes = row(page, 'notes');
  if ((await notes.getAttribute('aria-expanded')) !== 'true') await notes.click();
  await row(page, 'notes/explore.ipynb').click();
  await page.getByTestId('ide-nb-vars-toggle').click();
  const vars = page.getByTestId('ide-nb-vars-pane');
  await expect(vars).toBeVisible();
  await expect(vars.getByRole('heading', { name: 'Kernel variables' })).toBeVisible();
  await shot(page, 'ide-desktop-notebook-vars');
  await page.getByTestId('ide-nb-vars-pane-close').click();
  await expect(vars).toBeHidden();
});

test('IDE agent uses the available editor row and a clamped divider responds to the first pixel', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 980 });
  await bootIde(page, 'editor');
  await expect(tree(page)).toBeVisible();
  await page.getByTestId('ide-toggle-agent').click();
  const agent = page.getByTestId('ide-agent');
  const splitter = page.getByRole('separator', { name: 'Resize AI coding agent' });
  await expect(splitter).toBeVisible();
  const width = () => agent.evaluate(el => Math.round(el.getBoundingClientRect().width));
  const max = () => splitter.evaluate(el => Number(el.getAttribute('aria-valuemax')));
  const start = await width();
  const grip = (await splitter.boundingBox())!;
  await page.mouse.move(grip.x + grip.width / 2, grip.y + 80);
  await page.mouse.down();
  await page.mouse.move(grip.x + grip.width / 2 - 400, grip.y + 80, { steps: 8 });
  await page.mouse.up();
  await expect.poll(width).toBe(start + 400);
  await shot(page, 'ide-stretched');
  await page.setViewportSize({ width: 1320, height: 900 });
  await expect.poll(width).toBeLessThan(start + 400);
  await expect.poll(width).toBe(await max());
  await expect(splitter).toHaveAttribute('aria-valuenow', String(await width()));
  expect(await page.locator('.ide-center-col').evaluate(el => el.clientWidth)).toBeGreaterThanOrEqual(480);
  await page.setViewportSize({ width: 1920, height: 980 });
  await expect.poll(width).toBe(start + 400);
  await page.setViewportSize({ width: 1320, height: 900 });
  await expect.poll(width).toBeLessThan(start + 400);
  const visible = await width();
  await splitter.press('ArrowRight');
  await expect.poll(width).toBe(visible - 10);
  await page.getByTestId('ide-agent-close').click();
  // Move focus as soon as the divider mounts, before the queued composer
  // autofocus frame. Enter must still go to the divider, even on a busy frame.
  await page.getByTestId('ide-toggle-agent').evaluate(button => {
    if (!(button instanceof HTMLButtonElement)) throw new Error('Expected the Agent toggle button');
    const observer = new MutationObserver(() => {
      const grip = document.querySelector<HTMLElement>('[role="separator"][aria-label="Resize AI coding agent"]');
      if (!grip) return;
      observer.disconnect();
      grip.focus();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    button.click();
  });
  await expect.poll(width).toBe(visible - 10);
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await expect(splitter).toBeFocused({ timeout: 1000 });
  await splitter.press('Enter');
  await expect.poll(width).toBe(Math.min(start, visible));
  await page.setViewportSize({ width: 1920, height: 980 });
  await expect.poll(width).toBe(start);
  // The shared divider must also move for a real touch sequence.
  const touch = await page.context().newCDPSession(page);
  await touch.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
  const handle = (await splitter.boundingBox())!;
  const x = handle.x + handle.width / 2, y = handle.y + 80;
  await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
  await touch.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x - 80, y }] });
  await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
  await expect.poll(width).toBe(start + 80);
  await touch.detach();
});
