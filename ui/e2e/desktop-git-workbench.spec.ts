import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';
import { seedCardRepo, stubForge } from './git-commit-card-fixture';
import { settle } from './perf';

test.use({ serviceWorkers: 'block' });

async function visit(page: Page, path = '', width = 1440, scheme = 'light') {
  await page.addInitScript((theme) => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_scheme', theme);
    localStorage.setItem('otto_rail_expanded', '0');
  }, scheme);
  await page.setViewportSize({ width, height: width < 500 ? 844 : 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto('/#/git/rep_otto' + path);
}

async function capture(page: Page, name: string) {
  await expectNoHorizontalOverflow(page);
  const dir = process.env.OTTO_E2E_SHOTS;
  if (!dir) return;
  mkdirSync(dir, { recursive: true });
  await settle(page);
  await page.screenshot({ path: join(dir, name + '.png'), animations: 'disabled', caret: 'hide', scale: 'css' });
}

for (const theme of ['light', 'dark']) {
  test('preview a branch by keyboard, return to HEAD without checking out · ' + theme, async ({ page }) => {
    await visit(page, '', 1440, theme);
    const current = page.locator('.history-target');
    await expect(current).toContainText('feat/diff-viewer');
    await expect(page.locator('.graph-row-head.graph-row-selected')).toBeVisible();
    await expect(page.locator('.center').getByText('initial commit')).toBeVisible();
    for (const selector of ['.gsb-input', '.cf-search input']) {
      const ratio = await page.locator(selector).evaluate(field => {
        const placeholder = getComputedStyle(field, '::placeholder');
        const ctx = document.createElement('canvas').getContext('2d')!;
        const layers: string[] = [];
        for (let el: Element | null = field; el; el = el.parentElement) {
          layers.unshift(getComputedStyle(el).backgroundColor);
        }
        function luminance() {
          const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, v => {
            const c = v / 255;
            return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
          });
          return 0.2126 * r + 0.7152 * g + 0.0722 * b;
        }
        for (const color of layers) {
          ctx.fillStyle = color;
          ctx.fillRect(0, 0, 1, 1);
        }
        const bg = luminance();
        ctx.fillStyle = placeholder.color;
        ctx.globalAlpha = Number(placeholder.opacity);
        ctx.fillRect(0, 0, 1, 1);
        const fg = luminance();
        return (Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05);
      });
      if (process.env.OTTO_E2E_SHOTS) console.log(theme, selector, ratio);
      expect(ratio, theme + ' placeholder ' + selector).toBeGreaterThanOrEqual(4.5);
    }
    await capture(page, theme);
    const filter = page.getByTestId('git-refs-filter');
    await filter.fill('palette');
    await filter.press('ArrowDown');
    const branch = page.locator('.ref-row').filter({ hasText: 'palette-focus' }).first();
    await expect(branch).toBeFocused();
    await branch.press('Enter');
    await expect(page.locator('.graph-row-selected')).toContainText('shell: right panel');
    await expect(current).toContainText('feat/diff-viewer');
    await filter.press('Escape');
    await expect(filter).toHaveValue('');
    await page.getByRole('button', { name: 'Jump to HEAD' }).click();
    await expect(page.locator('.graph-row-head.graph-row-selected')).toBeVisible();
  });
}

test('a filtered list discloses all hidden included paths and scopes bulk inclusion', async ({ page }) => {
  await visit(page, '/changes', 1440, 'dark');
  const panel = page.locator('.wip-panel');
  const filter = panel.getByRole('searchbox', { name: 'Filter changed files' });
  await panel.locator('.wp-name').filter({ hasText: 'diff.ts' }).click();
  await expect(panel.locator('.dfile-head')).toBeVisible();
  await filter.fill('diff.ts');
  await expect(panel.locator('.wp-hidden')).toContainText('1 included file hidden');
  const includeShown = async () => {
    await panel.getByRole('button', { name: 'Commit options', exact: true }).click();
    return page.locator('.ctx-menu').getByRole('menuitem', { name: 'Include shown', exact: true });
  };
  await expect(await includeShown()).toBeDisabled();
  await page.keyboard.press('Escape');
  await filter.focus();
  await filter.press('ArrowDown');
  const firstFile = panel.locator('.wp-name').first();
  await expect(firstFile).toBeFocused();
  await firstFile.press('/');
  await expect(filter).toBeFocused();
  await filter.fill('parse.rs');
  await expect(panel.locator('.wp-hidden')).toContainText('2 included files hidden');
  await expect(await includeShown()).toBeEnabled();
  await page.keyboard.press('Escape');
  await expect(panel.locator('.wp-diff')).toBeHidden();
  await expect(panel.locator('.wp-name')).toHaveCount(1);
  await capture(page, 'filtered');
  await panel.getByRole('button', { name: 'Show all' }).click();
  await expect(filter).toHaveValue('');
  await expect(filter).toBeFocused();
  await expect(panel.locator('.wp-file .wp-check:checked')).toHaveCount(2);
  await expect(panel.locator('.wp-diff')).toBeVisible();
  await capture(page, 'changes');
});

test('narrow history keeps the subject and branch on separate lines', async ({ page }) => {
  await visit(page, '', 390);
  const row = page.locator('.graph-row-head');
  await expectFullyInViewport(page, row, 'HEAD');
  const subject = await row.locator('.ci-subject').boundingBox();
  const ref = await row.locator('.head-badge').boundingBox();
  expect(ref!.y).toBeGreaterThanOrEqual(subject!.y + subject!.height - 1);
  await capture(page, 'narrow');
});

test('narrow a PR queue to drafts or failing checks and use search by keyboard', async ({ page }) => {
  await visit(page, '/pr/51');
  const list = page.getByTestId('pr-list');
  await expect(page.getByRole('region', { name: 'Needs you' }).locator('.pr-row')).toHaveCount(2);
  const drafts = list.getByRole('button', { name: 'Drafts' });
  await drafts.click();
  await expect(list.locator('.pr-row')).toHaveCount(1);
  await expect(list.locator('.pr-row')).toHaveAttribute('data-pr', '49');
  await drafts.click();
  const failing = list.getByRole('button', { name: /^Failing/ });
  await failing.click();
  await expect(list.locator('.pr-row')).toHaveCount(2);
  await capture(page, 'prs');
  await failing.click();
  const search = list.locator('.pr-search');
  const review = list.getByRole('button', { name: /^To review/ });
  await review.click();
  await expect(list.locator('.pr-row')).toHaveCount(3);
  await search.fill('is:merged');
  await expect(review).toBeDisabled();
  await expect(review).toHaveAttribute('aria-pressed', 'false');
  await search.press('Escape');
  await expect(review).toHaveAttribute('aria-pressed', 'true');
  await expect(list.locator('.pr-row')).toHaveCount(3);
  await review.click();
  await expect(list.locator('.pr-row')).toHaveCount(5);
  await search.fill('#50');
  await search.press('ArrowDown');
  await expect(list.locator('[data-pr="50"] .tr-main')).toBeFocused();
  await search.press('Escape');
  await expect(list.locator('.pr-row')).toHaveCount(5);
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await expect(page.locator('.dfile-head')).toHaveCount(23);
  await capture(page, 'files');
});

test('the remote check follows the URL being edited, even if an older check completes later', async ({ page }) => {
  const repo = await seedCardRepo('git-remote-check');
  await stubForge(page);
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/remote-check', async route => {
    if (route.request().postDataJSON().url.includes('first')) {
      await held;
      await route.fulfill({ json: { result: 'reachable' } });
    } else {
      await route.fulfill({ json: { result: 'not_found' } });
    }
  });
  await openPage(page, 'git/' + repo.id);
  await page.locator('.git-header .ph-more').click();
  await page.getByRole('menuitem', { name: 'Remotes…' }).click();
  const modal = page.getByRole('dialog', { name: 'Remotes' });
  await expect(modal.locator('.rp-endpoint')).toHaveCount(2);
  const input = modal.getByRole('textbox', { name: 'Fetch URL' });
  await modal.getByRole('textbox', { name: 'Remote name' }).fill('upstream');
  await input.fill('https://git.example/first.git');
  const first = page.waitForRequest('**/remote-check');
  const check = modal.getByRole('button', { name: 'Test', exact: true });
  await check.click();
  await first;
  await input.fill('https://git.example/second.git');
  await check.click();
  await expect(modal.locator('.rp-check')).toHaveText('Repository not found');
  const finished = page.waitForEvent('requestfinished', r => r.url().endsWith('/remote-check') && r.postDataJSON().url.includes('first'));
  release();
  await finished;
  await settle(page);
  await expect(modal.locator('.rp-check')).toHaveText('Repository not found');
  await capture(page, 'remotes');
});

test('a whole untracked directory has a name and an explicit inclusion scope', async ({ page }) => {
  const repo = await seedCardRepo('git-untracked-folder');
  mkdirSync(join(repo.dir, 'assets'));
  writeFileSync(join(repo.dir, 'assets', 'index.txt'), 'new asset');
  await stubForge(page);
  await openPage(page, 'git/' + repo.id + '/changes');
  const row = page.locator('.wp-file').filter({ hasText: 'assets/' });
  await expect(row.locator('.wp-fname')).toHaveText('assets/');
  await expect(row).toContainText('Entire folder');
  await expect(row.getByRole('checkbox', { name: /entire folder assets\// })).toBeChecked();
});

test('Included counts nested files even when a filter hides them', async ({ page }) => {
  const repo = await seedCardRepo('changes-summary');
  mkdirSync(join(repo.dir, 'guides'));
  writeFileSync(join(repo.dir, 'guides', 'setup.md'), 'Setup\n\nInstall\n');
  writeFileSync(join(repo.dir, 'guides', 'usage.md'), 'Usage\nExamples');
  writeFileSync(join(repo.dir, 'guides', 'image.bin'), Buffer.from([0, 10]));
  await stubForge(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await openPage(page, 'git/' + repo.id + '/changes');
  const lines = page.getByTestId('wip-section-lines');
  await expect(lines).toHaveText(/\+7\s*−1/);
  await expect(page.locator('.wp-name', { hasText: 'guides/' })).toContainText('+5');
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await capture(page, 'changes-' + scheme);
  }
  const filter = page.getByRole('searchbox', { name: 'Filter changed files' });
  await filter.fill('notes.txt');
  await expect(page.locator('.wp-hidden')).toContainText('2 included files hidden');
  await expect(lines).toHaveText(/\+7\s*−1/);
  await filter.press('Escape');
  await expect(filter).toBeFocused();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(lines).toBeVisible();
  await capture(page, 'changes-phone');
});
