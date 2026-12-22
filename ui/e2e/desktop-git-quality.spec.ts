import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';
import { seedCardRepo, stubForge } from './git-commit-card-fixture';

test.use({ serviceWorkers: 'block' });
async function mockGit(page: Page, path: string): Promise<void> {
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto' + path);
}

test('only the selected file and its hunks appear in a demo', async ({ page }) => {
  await page.setViewportSize({ width: 1360, height: 840 });
  await mockGit(page, '/changes');
  const wip = page.locator('.wip-panel');
  await expect(wip.locator('.wp-name').first()).toBeVisible();
  await expect(page.locator('.graph-panel.tight')).toBeVisible();
  await expect(page.locator('.graph-row .ci-meta .ci-sha').first()).toBeVisible();
  await expect(page.locator('.graph-panel.tight .branch-cell:not(:has(> *))').first()).toBeHidden();
  for (const name of ['diff.ts', 'DiffViewer.svelte', 'ChangesView.svelte']) {
    const row = wip.locator('.wp-name').filter({ hasText: name }).first();
    if (await row.getAttribute('aria-expanded') !== 'true') await row.click();
    const diff = wip.locator('.wp-diff');
    await expect(diff).toContainText(name);
    if (name === 'ChangesView.svelte') {
      await expect(diff).toContainText('No textual diff');
      await expect(diff.locator('.dfile-head')).toHaveCount(0);
    } else {
      await expect(diff.locator('.dfile-head')).toHaveCount(1);
      await expect(diff.locator('.dfile-head')).toContainText(name);
      await expect(diff.getByRole('button', { name: 'Unstage hunk' })).toHaveCount(1);
      if (name === 'diff.ts' && process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-narrow-history.png` });
    }
  }
});

test('narrow history shows both lines for subjects that diverge late', async ({ page }) => {
  const r = await seedCardRepo('git-history-subjects');
  const subjects = ['checkout', 'publish'].map((action) => 'Recheck the repository destination and branch before ' + action);
  for (const subject of subjects) execFileSync('git', ['-C', r.dir, 'commit', '--allow-empty', '-qm', subject]);
  await page.setViewportSize({ width: 1360, height: 840 });
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  await expect(page.locator('.wip-panel')).toBeVisible();
  for (const subject of subjects) {
    const text = page.locator('.graph-panel.tight .ci-subject').filter({ hasText: subject });
    await expect(text).toBeInViewport({ ratio: 0.99 });
    await expect.poll(() => text.evaluate((el) => el.clientHeight > 20 && el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth)).toBe(true);
  }
});

test('Git destinations stay visible before pinned commands', async ({ page }) => {
  await mockGit(page, '/pr/51');
  for (const width of [1360, 834]) {
    await page.setViewportSize({ width, height: 844 });
    for (const name of ['History', 'Review', 'Pull requests']) {
      const tab = page.locator('.git-views').getByRole('tab', { name, exact: true });
      await tab.click();
      await expect(tab).toHaveAttribute('aria-selected', 'true');
      await expectFullyInViewport(page, tab);
      await expect.poll(() => tab.evaluate((el) => {
        const { left, right, y, height } = el.getBoundingClientRect();
        return [left + 4, right - 4].every((x) => el.contains(document.elementFromPoint(x, y + height / 2)));
      })).toBeTruthy();
    }
    if (width === 834) {
      // The menu lists what is there when it opens, and the toolbar loads after the page.
      await expect(async () => {
        await page.keyboard.press('Escape');
        await page.locator('.gitpage').getByRole('button', { name: 'More actions', exact: true }).click({ timeout: 2_000 });
        for (const name of ['Stash', 'Pop']) await expect(page.getByRole('menuitem', { name, exact: true })).toBeVisible({ timeout: 1_000 });
      }).toPass({ timeout: 20_000 });
      await page.keyboard.press('Escape');
    }
    await expectNoHorizontalOverflow(page);
  }
});

test('keyboard commit is scoped to its branch, with drafts on two branches', async ({ page }) => {
  const r = await seedCardRepo('git-composer-branches');
  const git = (...args: string[]) => execFileSync('git', ['-C', r.dir, ...args], { encoding: 'utf8' }).trim();
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  const summary = page.locator('.subject-input');
  const draftState = () => page.evaluate((id) => JSON.parse(localStorage.getItem('otto_commit_composer:' + id) ?? '{}'), r.id);
  await summary.fill('On branch A');
  await expect.poll(async () => (await draftState()).branch).toBe(r.branch);
  const copy = page.getByRole('button', { name: /Copy draft from/ });
  git('checkout', '-q', '-b', 'other');
  await page.reload();
  await expect(summary).toHaveValue('');
  await expect(copy).toContainText(r.branch);
  await summary.fill('On branch B');
  await expect.poll(async () => (await draftState()).branch).toBe('other');
  await expect.poll(async () => (await draftState()).subject).toBe('On branch B');
  git('checkout', '-q', r.branch);
  await page.reload();
  await expect(summary).toHaveValue('On branch A');
  await expect.poll(async () => (await draftState()).others[0].subject).toBe('On branch B');
  git('checkout', '-q', 'other');
  await page.reload();
  await expect(summary).toHaveValue('On branch B');
  const desc = page.locator('.body-input');
  const hint = page.locator('.wc-shortcut');
  for (const field of [summary, desc]) {
    await field.focus();
    await expect(hint).toBeVisible();
    await expect(hint).toContainText('Commit and push');
    await expect(page.locator('.wc-commit')).toHaveAttribute('aria-keyshortcuts', 'Meta+Enter Control+Enter');
  }
  const sent = page.waitForRequest((req) => req.url().endsWith('/push') && req.method() === 'POST');
  const scan = page.waitForRequest((req) => req.url().endsWith('/push/preflight'));
  await desc.press('Control+Enter');
  const target = (await scan).postDataJSON().expected_target;
  expect(target.branch).toBe('other');
  expect(target.source_sha).toBe(git('rev-parse', 'HEAD'));
  expect((await sent).postDataJSON().expected_target).toEqual(target);
  await expect.poll(async () => (await draftState()).subject).toBe('On branch A');
  expect((await draftState()).others).toEqual([]);
});

test('without a remote, the editing hint and shortcut only commit', async ({ page }) => {
  const r = await seedCardRepo('git-composer-no-remote');
  execFileSync('git', ['-C', r.dir, 'remote', 'remove', 'origin']);
  await stubForge(page);
  let pushes = 0;
  page.on('request', (req) => { if (/\/push(-target)?$/.test(req.url())) pushes++; });
  await openPage(page, 'git/' + r.id + '/changes');
  const summary = page.locator('.subject-input');
  await summary.fill('Local commit');
  for (const field of [summary, page.locator('.body-input')]) {
    await field.focus();
    await expect(page.locator('.wc-shortcut')).toBeVisible();
    await expect(page.locator('.wc-shortcut')).toHaveText(/Enter\s*Commit$/);
  }
  await summary.press('Meta+Enter');
  await expect.poll(() => execFileSync('git', ['-C', r.dir, 'log', '-1', '--format=%s'], { encoding: 'utf8' }).trim()).toBe('Local commit');
  expect(pushes).toBe(0);
});

test('review-first borrows the graph width and returns it to the commit list', async ({ page }) => {
  await page.setViewportSize({ width: 1360, height: 840 });
  await page.addInitScript(() => localStorage.setItem('otto_git_review_first', '1'));
  await mockGit(page, '/changes');
  const bar = page.locator('.review-bar');
  await expect(bar).toBeVisible();
  await expect(page.locator('.graph-panel')).toBeHidden();
  await expect(page.locator('.wp-diff')).toContainText('ChangesView.svelte');
  await bar.getByRole('button', { name: 'Next unstaged file' }).click();
  await expect(page.locator('.wp-diff .dfile-head')).toContainText('parse.rs');
  const before = (await page.locator('.wp-diff').boundingBox())!.width;
  await bar.getByRole('button', { name: 'Finish review and edit commit message' }).click();
  await expect(page.locator('.subject-input')).toBeFocused();
  await expect(page.locator('.graph-panel')).toBeVisible();
  expect((await page.locator('.wip-panel').boundingBox())!.width).toBeLessThan(before);
});
