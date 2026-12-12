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
      await expect(page.locator('#usage-chart-title')).toBeVisible();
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
          if (!phone) await expect(page.locator('nav[aria-label="Modules"],nav[aria-label="Navigator"]').first()).toBeVisible();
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
