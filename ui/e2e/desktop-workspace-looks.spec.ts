import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { workspaceLooks, isTopNavigation } from '../src/lib/workspaceLooks';
import { expectNoHorizontalOverflow } from './helpers';
import { routeUsage } from './usage-page-fixture';
import { apiCtx, seedWorkspace } from './seed';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

type Examples = {
  seed: (row: Record<string, unknown>) => void;
  exchange: (id: string, prompt: string, reply: string) => void;
};

async function seedThreads(page: Page) {
  await page.goto('/#/settings/appearance');
  await page.waitForFunction(() => !!(window as unknown as { __mockRuntime?: Examples }).__mockRuntime?.exchange);
  await page.evaluate(() => {
    const mock = (window as unknown as { __mockRuntime: Examples }).__mockRuntime;
    const id = 'rt_layout';
    mock.seed({ id: 'rt_search', title: 'Index older conversations', status: 'working', provider: 'claude' });
    mock.seed({ id: 'rt_read', title: 'Keep the selected line in view', provider: 'codex', status: 'awaiting_permission' });
    mock.seed({ id: 'rt_sync', title: 'Restore the draft after reconnect', last_turn_status: 'completed' });
    mock.seed({ id, title: 'Make file previews open in place', provider: 'codex', last_turn_status: 'completed' });
    mock.exchange(id, 'Why does a file link open the folder first?',
      'Two views handle the same click. The file opens in the conversation, then the workspace browser covers it. Closing the browser reveals the file underneath.');
    mock.exchange(id, 'Keep the file beside the conversation and preserve my place.',
      '## File previews\n\nThe first click now opens the file in the inspector. Returning to the conversation restores your draft and reading position.\n\n' +
      '| Action | Result |\n| --- | --- |\n| Open a link | Show the selected line |\n| Open a second file | Keep both tabs |\n| Press Escape | Return focus to the link |\n\n' +
      'The folder tree stays available in **Files**. On a phone, the preview opens in a full-width sheet.');
    location.hash = '#/threads/' + id;
  });
  await expect(page.getByTestId('runtime-thread-rt_layout').getByText('File previews', { exact: true })).toBeVisible({ timeout: 20000 });
}

async function showInspector(page: Page) {
  // Leave space for the full reader, the 600 px conversation minimum and every navigation style.
  await page.setViewportSize({ width: 1680, height: 1050 });
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Harbor');
  await ctx.dispose();
  const id = 'harbor-review';
  await mockThread(page, workspace, id, ITEMS, TURNS);
  await page.route('**/api/v1/fs/resolve', (route) => {
    const { candidates } = route.request().postDataJSON() as { candidates: string[] };
    return route.fulfill({ json: { results: candidates.map((candidate) => ({
      candidate, path: '/tmp/harbor/src/sync/queue.ts', exists: true, is_dir: false,
    })) } });
  });
  await page.route('**/api/v1/fs/read?*', (route) => route.fulfill({ json: {
    path: '/tmp/harbor/src/sync/queue.ts', language: 'typescript', truncated: false,
    content: `import { db } from "../db";
import { sync } from "./client";
import type { Note } from "../notes";

// Keep edits on disk until the server confirms receipt.
export async function enqueue(note: Note) {
  await db.pending.put(note);
  if (navigator.onLine) await drain();
}

let sending = false;

export async function drain() {
  if (sending) return;
  sending = true;
  try {
    for await (const edit of db.pending.inOrder()) {
      const saved = await sync(edit);
      await db.pending.confirm(edit.id, saved.revision);
    }
  } finally {
    sending = false;
  }
}

window.addEventListener("online", drain);
`,
  } }));
  await page.goto('/#/threads/' + id);
  await page.locator('a.file-ref').filter({ hasText: 'queue.ts' }).last().click();
  await expect(page.getByTestId('inspector-files-tab').locator('.cm-content')).toContainText('enqueue');
  await expect(page.locator('.rpanel')).toBeHidden();
}

const directory = process.env.OTTO_LOOK_SHOTS;
test('layout is keyboard selectable and persists without changing the base theme', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/settings/appearance');
  const choice = page.locator('[data-look-choice]');
  await expect(choice).toHaveCount(10);
  await choice.first().focus();
  await choice.first().press('ArrowDown');
  await expect(choice.nth(1)).toBeFocused();
  await expect(page.locator('html')).toHaveAttribute('data-look', 'atlas');
  const apply = page.getByRole('button', { name: 'Apply layout' });
  await apply.click();
  await expect(page.locator('.shell-main.top-nav')).toBeVisible();
  await page.getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(page.locator('html')).toHaveAttribute('data-look', 'atlas');
  await choice.nth(1).click();
  await apply.click();
  await page.reload();
  await expect(choice.nth(1)).toHaveAttribute('aria-checked', 'true');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'native');
  await page.getByRole('group', { name: 'Preview page' }).getByText('Git').click();
  await page.getByRole('group', { name: 'Preview scheme' }).getByText('Light').click();
  const img = page.locator('.looks img');
  for (const look of workspaceLooks) {
    await page.locator(`[data-look-choice="${look.id}"]`).click();
    await expect(img).toHaveAttribute('src', `/looks/${look.id}-git-desktop-light.webp`);
    await expect.poll(() => img.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(1200);
    await expect(page.locator('html')).toHaveAttribute('data-look', 'horizon');
  }
  await choice.nth(1).click();
  await page.getByRole('button', { name: 'Enlarge Git preview' }).click();
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('dialog')).toContainText('Paper');
  await page.keyboard.press('Escape');
  await expect(choice.nth(2)).toBeFocused();
  await choice.nth(1).click();
  const before = await page.locator('.looks').boundingBox();
  await page.getByLabel('Layout palette').selectOption('paper');
  await apply.click();
  await expect(page.locator('html')).toHaveAttribute('data-palette', 'paper');
  expect(await page.locator('.looks').boundingBox()).toEqual(before);
  await page.getByLabel('Corner style').selectOption('soft');
  await apply.click();
  await expect(page.locator('html')).toHaveAttribute('data-corners', 'soft');
  await page.getByRole('group', { name: 'Preview device' }).getByText('Phone').click();
  await page.getByRole('group', { name: 'Preview scheme' }).getByText('Dark').click();
  await expect(img).toHaveAttribute('src', '/looks/horizon-git-phone-dark.webp');
  await expect.poll(() => img.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(390);
  await choice.last().click();
  await page.setViewportSize({ width: 390, height: 750 });
  await expect(page.locator('.shell-main.top-nav')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});

test('task layouts preview, restore and retain independent panel tabs and widths', async ({ page, context }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop side panel');
  test.setTimeout(60_000);
  await page.addInitScript(() => {
    if (sessionStorage.getItem('seeded')) return;
    sessionStorage.setItem('seeded', '1');
    Object.assign(localStorage, {
      otto_mock: '1', otto_workspace: 'wsp_otto', otto_workspace_look: 'paper',
      otto_theme: 'warm', otto_scheme: 'light', otto_workspace_palette: 'prism',
      otto_rail_width: '282', 'otto_rail_expanded.paper': '1',
      otto_right_width: '374', otto_right_open: '1', otto_right_tab: 'notes',
      otto_right_open_tabs: '["notes","info"]', otto_sidebar_favorites: '["git"]',
      otto_sidebar_hidden: '["usage"]', otto_sidebar_order: '["ide","git","home"]',
    });
  });
  await page.goto('/#/settings/appearance');
  const select = page.getByLabel('Task layout', { exact: true });
  const layout = page.locator('html');
  const panel = page.locator('.rpanel');
  const tabs = page.getByTestId('rpanel-tabs').getByRole('tab');
  const active = page.getByTestId('rpanel-tabs').getByRole('tab', { selected: true });
  const rail = page.getByRole('separator', { name: 'Resize the navigator' });
  const apply = page.getByRole('button', { name: 'Apply layout' });
  const choose = async (id: string) => {
    await select.selectOption(id);
    await apply.focus();
    await apply.press('Enter');
    await expect(apply).toBeDisabled();
  };
  const personal = () => page.evaluate(() => Object.fromEntries(Object.entries(localStorage).filter(
    ([key]) => /^otto_(workspace_|rail_|right_|sidebar_|theme|scheme)/.test(key) && !key.includes('.task.'))));
  await expect(select).toHaveValue('');
  await expect(active).toHaveAccessibleName('Notes');
  await expect(rail).toHaveAttribute('aria-valuenow', '282');
  const original = await personal();
  await select.selectOption('develop');
  await expect(layout).toHaveAttribute('data-look', 'paper');
  await expect(panel).toHaveCSS('width', '374px');
  await page.locator('.looks').getByRole('button', { name: 'Cancel' }).click();
  await expect(select).toHaveValue('');
  await choose('develop');
  await expect(layout).toHaveAttribute('data-look', 'atlas');
  await expect(panel).toHaveCSS('width', '420px');
  await expect(active).toHaveAccessibleName('Files');
  await expect(tabs).toHaveCount(2);
  await page.getByTestId('rpanel-add-tab').click();
  await page.getByRole('menuitemcheckbox', { name: /^Notes( |$)/ }).click();
  await expect(tabs).toHaveCount(3);
  await tabs.filter({ hasText: 'Git' }).click();
  await panel.getByRole('separator', { name: /Resize the Side panel/ }).press('ArrowLeft');
  await rail.press('ArrowRight');
  const width = await panel.evaluate(el => el.clientWidth);
  const left = await rail.getAttribute('aria-valuenow');
  expect(width).toBeGreaterThan(420);
  expect(left).not.toBe('220');
  await select.scrollIntoViewIfNeeded();
  await info.attach('develop', { body: await page.screenshot(), contentType: 'image/png' });
  await choose('focus');
  await expect(panel).toBeHidden();
  await expect(layout).toHaveAttribute('data-look', 'focus');
  await page.locator('.looks').getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(active).toHaveAccessibleName('Git');
  await expect(tabs).toHaveCount(3);
  await expect.poll(() => panel.evaluate(el => el.clientWidth)).toBe(width);
  await expect(rail).toHaveAttribute('aria-valuenow', left!);
  for (const [task, tab] of [['supervise', 'Info'], ['investigate', 'Git'], ['plan', 'Notes']]) {
    await choose(task);
    await expect(active).toHaveAccessibleName(tab);
    await expectNoHorizontalOverflow(page);
  }
  await choose('develop');
  await page.locator('[data-look-choice="prism"]').click();
  await apply.click();
  await page.reload();
  await expect(select).toHaveValue('develop');
  await expect(layout).toHaveAttribute('data-look', 'prism');
  await expect(active).toHaveAccessibleName('Git');
  await expect(tabs).toHaveCount(3);
  await page.locator('[data-look-choice="atlas"]').click();
  await apply.click();
  await expect(rail).toHaveAttribute('aria-valuenow', left!);
  await expect.poll(() => panel.evaluate(el => el.clientWidth)).toBe(width);
  const other = await context.newPage();
  try {
    await other.goto('/#/settings/appearance');
    await expect(other.getByLabel('Task layout', { exact: true })).toHaveValue('');
    await expect(other.locator('html')).toHaveAttribute('data-look', 'paper');
  } finally {
    await other.close();
  }
  await choose('');
  await expect(active).toHaveAccessibleName('Notes');
  await expect(tabs).toHaveCount(2);
  await expect(rail).toHaveAttribute('aria-valuenow', '282');
  await expect(panel).toHaveCSS('width', '374px');
  await expect(layout).toHaveAttribute('data-look', 'paper');
  await expect(layout).toHaveAttribute('data-palette', 'prism');
  await expect(layout).toHaveAttribute('data-theme', 'warm');
  expect(await personal()).toEqual(original);
  await page.getByRole('group', { name: 'Scheme', exact: true }).getByRole('button', { name: 'Dark' }).click();
  await choose('focus');
  await page.getByRole('group', { name: 'Preview scheme' }).getByText('Dark').click();
  await select.scrollIntoViewIfNeeded();
  await expect(layout).toHaveAttribute('data-scheme', 'dark');
  await info.attach('focus', { body: await page.screenshot(), contentType: 'image/png' });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'Right-to-left', exact: true }).click();
  await choose('plan');
  await expect(layout).toHaveAttribute('dir', 'rtl');
  await expect(panel).toBeHidden();
  await expectNoHorizontalOverflow(page);
  await select.evaluate(el => el.closest('.page-body')?.scrollTo({ top: 0, behavior: 'instant' }));
  await expect(select).toBeInViewport();
  await expect(page.locator('[data-look-choice="index"]')).toBeInViewport({ ratio: 0.99 });
  await info.attach('task-rtl', { body: await page.screenshot(), contentType: 'image/png' });
});

for (const example of ['threads', 'files', 'git', 'usage']) {
  test(`all layouts keep ${example} reachable and fit the window`, async ({ page }) => {
    test.setTimeout(100000);
    if (example === 'files') await showInspector(page);
    else if (example === 'usage') await routeUsage(page);
    else await page.addInitScript(() => {
      localStorage.setItem('otto_mock', '1');
      localStorage.setItem('otto_workspace', 'wsp_otto');
    });
    if (example === 'threads') await seedThreads(page);
    if (example === 'git') {
      await page.goto('/#/git/rep_otto/pr/51');
      await expect(page.locator('.prd-title')).toBeVisible();
      await page.getByRole('tab', { name: 'Files', exact: true }).click();
      await page.locator('.dfile-head').first().click();
      await expect(page.locator('.diff-body .vrow.dline.add').first()).toBeVisible();
    }
    if (example === 'usage') {
      await page.goto('/#/usage');
      await expect(page.getByTestId('usage-where')).toBeVisible();
      await expect(page.locator('.daily-svg')).toBeVisible();
    }
    if (directory && (example === 'threads' || example === 'git')) {
      const notice = page.locator('.toast').filter({ hasText: 'Mock mode' });
      if (await notice.isVisible()) await notice.getByLabel('Dismiss', { exact: true }).click();
      await expect(notice).toHaveCount(0);
    }
    const desktop = page.viewportSize()!;
    for (const phone of [false, true]) {
      await page.setViewportSize(phone ? { width: 390, height: 844 } : desktop);
      for (const scheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme: scheme, reducedMotion: 'reduce' });
        await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
        for (const look of workspaceLooks) {
          await page.evaluate((id) => {
            const key = 'otto_workspace_look';
            localStorage.setItem(key, id);
            window.dispatchEvent(new StorageEvent('storage', { key, newValue: id, storageArea: localStorage }));
          }, look.id);
          await expect(page.locator('html')).toHaveAttribute('data-look', look.id);
          await expect(page.locator('html')).toHaveAttribute('data-palette', look.id);
          await expect(page.locator('.shell-main.top-nav')).toHaveCount(!phone && isTopNavigation(look) ? 1 : 0);
          await expectNoHorizontalOverflow(page);
          if (example === 'files') {
            await expect(page.getByTestId('inspector-files-tab').locator('.cm-content')).toContainText('enqueue');
            if (!phone) await expect(page.getByTestId('threads-inspector')).toHaveCSS('width', '520px');
          }
          const center = page.locator('[data-shell-center]');
          await expect(center).toBeVisible();
          expect((await center.boundingBox())!.height).toBeGreaterThan(700);
          // Both sidebars stay mounted; exactly one of them shows.
          if (!phone) await expect(page.locator('nav[aria-label="Modules"],nav[aria-label="Navigator"]').filter({ visible: true })).toHaveCount(1);
          if (directory) {
            await page.mouse.move(0, 0);
            // Mock event reconnects can enqueue another notice during a long capture.
            await expect(page.locator('.toast')).toHaveCount(0);
            await page.evaluate(async () => {
              await document.fonts.ready;
              await new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));
            });
            const file = join(directory, `${look.id}-${example}-${phone ? 'phone' : 'desktop'}-${scheme}`);
            await page.screenshot({ path: file + '.png', animations: 'disabled' });
            execFileSync('cwebp', ['-quiet', '-q', '86', '-resize', phone ? '390' : '1200', '0', file + '.png', '-o', file + '.webp']);
          }
        }
      }
    }
    await page.setViewportSize(desktop);
    if (example === 'threads') {
      await page.evaluate(() => { location.hash = '#/settings/appearance'; });
      await expect(page.locator('[data-look-choice="studio"]')).toHaveAttribute('aria-checked', 'true');
      await expect(page.locator('.shell-main.top-nav')).toBeVisible();
    }
  });
}
