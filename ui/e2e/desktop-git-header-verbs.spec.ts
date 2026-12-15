import { test, expect, type Locator, type Page } from '@playwright/test';
import { EXPECT, VERB_BRANCH, VERB_STATES, seedVerbRepos, type VerbState } from './git-header-verbs-fixture';
import { taskEvidence, taskTheme } from './task-evidence';
import { execFileSync } from 'node:child_process';
import { seedCardRepo, stubForge, remoteSubject } from './git-commit-card-fixture';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';

// The core sync and stash actions stay visible before the optional actions.
const VERBS = ['Pull', 'Push', 'Stash', 'Pop'] as const;

test.use({ serviceWorkers: 'block' });
const SHOTS = process.env.OTTO_E2E_SHOTS;
let ids: Record<VerbState, string>;

test.beforeAll(async () => {
  ids = await seedVerbRepos(`hv${Date.now().toString(36)}`);
});

const header = (page: Page): Locator => page.locator('.git-header .ph-actions');
const verb = (page: Page, name: string): Locator => header(page).getByRole('button', { name: new RegExp(`^${name}\\b`) }).first();

async function open(page: Page, state: VerbState, view = 'graph'): Promise<void> {
  // Every repo open as a tab (the strip a daily user has), this one active.
  await page.addInitScript(() => localStorage.setItem('otto_firstrun_dismissed', '1'));
  await page.goto(`/#/git/${ids[state]}${view ? '/' + view : ''}`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  // The views are the page's sections row under the header (design.md §7.14).
  await expect(page.locator('.gitpage .git-views')).toBeVisible({ timeout: 25_000 });
  await expect(page.getByTestId('git-state')).toBeAttached({ timeout: 15_000 });
}

test('the four pinned verbs are visible, labelled and enabled by state at 1440', async ({ page }) => {
  test.setTimeout(120_000);
  await page.addInitScript(() => {
    window.addEventListener('error', (event) => {
      if (/ResizeObserver loop/i.test(event.message)) sessionStorage.setItem('gitResizeError', event.message);
    });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  // Open all four as tabs first.
  for (const s of VERB_STATES) await open(page, s);
  for (const s of VERB_STATES) {
    await open(page, s);
    for (const v of VERBS) await expect(verb(page, v), `${s}: ${v} visible`).toBeVisible({ timeout: 20_000 });
    const xs = await Promise.all(VERBS.map((v) => verb(page, v).boundingBox()));
    for (const [i, v] of VERBS.entries()) {
      const b = verb(page, v);
      // In Pull · Push · Stash · Pop order; Pull and Push always say their word.
      if (v === 'Pull' || v === 'Push') await expect(b, `${s}: ${v} labelled`).not.toHaveClass(/icon-only/);
      if (i > 0) expect(xs[i]!.x, `${v} after ${VERBS[i - 1]}`).toBeGreaterThan(xs[i - 1]!.x);
      const want = EXPECT[s][v];
      if (want.enabled) await expect(b, `${s}: ${v} enabled`).toBeEnabled({ timeout: 15_000 });
      else await expect(b, `${s}: ${v} disabled`).toBeDisabled({ timeout: 15_000 });
      if (!want.enabled) expect(await b.getAttribute('title'), `${s}: disabled ${v} says why`).toBeTruthy();
      if (want.text) await expect(b, `${s}: ${v} count`).toContainText(want.text);
    }
    // Push is the accent only with something to push and nothing to commit.
    await expect(verb(page, 'Push')).toHaveClass(s === 'ahead' ? /primary/ : /ghost/);
    // One row: nothing in ⋯, nothing scrolled off, no page scroll.
    await expect(header(page).locator('[data-ph-hidden]')).toHaveCount(0);
    const row = await page.locator('.git-header .ph-row').boundingBox();
    expect(Math.round(row!.height)).toBeLessThanOrEqual(46);
    expect(await page.locator('.git-header .ph-actions-wrap').evaluate((w) => w.scrollWidth - w.clientWidth)).toBeLessThanOrEqual(1);
    await expectNoHorizontalOverflow(page);
    const strip = await page.locator('.git-header .ph-navigation').boundingBox();
    expect(strip!.y + strip!.height).toBeLessThanOrEqual(row!.y + 1);
    const centers = await header(page).locator('[data-verb] .verb-icon svg:visible, [data-verb] .verb-caption:visible, .split .caret:visible').evaluateAll(icons =>
      icons.map(icon => { const b = icon.getBoundingClientRect(); return b.y + b.height / 2; }));
    expect(centers.length).toBeGreaterThanOrEqual(12);
    expect(Math.max(...centers) - Math.min(...centers)).toBeLessThanOrEqual(1);
    await expect(verb(page, 'Fetch')).toBeEnabled();
    await expect(header(page).getByRole('button', { name: /^Switch branch/ })).toBeVisible();
    await page.locator('.git-header .ph-more').click();
    const menu = page.locator('.ctx-menu');
    await expect(menu.getByRole('menuitemcheckbox', { name: 'Compact view' })).toHaveAttribute('aria-checked', 'true');
    await expect(menu.getByRole('menuitem', { name: 'Fetch', exact: true })).toHaveCount(0);
    await expect(menu.getByRole('menuitem', { name: /^(Pull|Push|Publish|Stash|Pop)$/ })).toHaveCount(0);
    await page.keyboard.press('Escape');
    if (SHOTS) {
      for (const scheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme: scheme });
        await page.screenshot({ animations: 'disabled', path: `${SHOTS}/desktop-${s}-${scheme}.png` });
      }
      await page.emulateMedia({ colorScheme: 'light' });
    }
  }
  // Changes and the graph share the row. Exercise both density transitions
  // even on a fast machine where the initial mount settles in a single frame.
  await open(page, 'dirty');
  await expect(page.locator('.graph-panel.tight')).toBeVisible();
  await page.setViewportSize({ width: 1800, height: 900 });
  await expect(page.locator('.graph-panel:not(.tight)')).toBeVisible();
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(page.locator('.graph-panel.tight')).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('gitResizeError'))).toBeNull();
});

test('a running fetch shows Cancel in the toolbar without breaking the page', async ({ page }) => {
  // The Cancel button once read a removed `busy` and threw on render (G-517).
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.setViewportSize({ width: 1440, height: 900 });
  let requests = 0;
  await page.route(/\/fetch(\?|$)/, () => { requests++; }); // hold the fetch open
  await open(page, 'behind');
  await verb(page, 'Fetch').click();
  const fetch = header(page).locator('[data-verb=fetch]');
  await expect(fetch).toHaveAttribute('aria-busy', 'true');
  await expect(fetch).toBeDisabled();
  await fetch.evaluate(button => (button as HTMLButtonElement).click());
  await expect.poll(() => requests).toBe(1);
  await expect(page.getByTestId('git-cancel-network').first()).toHaveAttribute('title', 'Stop the running fetch');
  expect(errors).toEqual([]);
});

test('Pull keeps its modes on the caret; Pop lists the stashes', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, 'behind');
  const menu = page.locator('.ctx-menu');
  const caret = header(page).getByRole('button', { name: 'Pull options', exact: true });
  await caret.press('Enter');
  await expectFullyInViewport(page, menu);
  const bounds = (await caret.boundingBox())!;
  const popup = (await menu.boundingBox())!;
  expect(popup.y).toBeGreaterThanOrEqual(bounds.y + bounds.height - 1);
  expect(popup.x + popup.width).toBeGreaterThan(bounds.x);
  await expect(menu.getByRole('menuitem', { name: /^Pull \(merge\)/ })).toContainText('default');
  await expect(menu.getByRole('menuitem', { name: /^Pull \(rebase\)/ })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: /^Pull \(fast-forward only\)/ })).toBeVisible();
  await page.keyboard.press('Escape');
  await header(page).getByRole('button', { name: 'Stashes', exact: true }).click();
  await expect(menu.getByRole('menuitem', { name: /wip 1/ })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: /wip 0/ })).toBeVisible();
  await menu.getByRole('menuitem', { name: /wip 1/ }).hover();
  await expect(menu.getByRole('menuitem', { name: 'Apply', exact: true })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: 'Drop…', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
});

test('narrow window: pinned verbs stay in the toolbar as labels collapse', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  for (const s of VERB_STATES) await open(page, s);
  await open(page, 'behind');
  for (const w of [1440, 1280, 1100, 1030]) {
    await page.setViewportSize({ width: w, height: 900 });
    // Where the row can hold the verbs as icons it settles with nothing
    // scrolled off (labels give way first); narrower, the header scrolls.
    if (w >= 1280) await expect.poll(() => page.locator('.git-header .ph-actions-wrap').evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    for (const v of VERBS) await expect(verb(page, v), `${w}: ${v} visible`).toBeVisible();
    // Optional operations may move into More. Every core verb must stay visible.
    await expect(header(page).locator('[data-ph-hidden] :is([data-verb="pull"], [data-verb="pop"]), [data-ph-hidden]:is([data-verb="push"], [data-verb="stash"])')).toHaveCount(0);
    const labelled = await Promise.all(VERBS.map(async (v) => !/icon-only/.test((await verb(page, v).getAttribute('class')) ?? '')));
    const at = Object.fromEntries(VERBS.map((v, i) => [v, labelled[i]]));
    // Stash collapses first, then Pop. Pull and Push keep their labels longest.
    if (!at.Pull || !at.Push) expect(at.Stash || at.Pop, `${w}: both stash verbs collapse before Pull and Push`).toBe(false);
    if (at.Stash) expect(at.Pop, `${w}: Stash collapses before Pop`).toBe(true);
    const row = await page.locator('.git-header .ph-row').boundingBox();
    expect(Math.round(row!.height)).toBeLessThanOrEqual(46);
    await expectNoHorizontalOverflow(page);
  }
});


test('Customize view unpins Fetch, persists it, and restores defaults', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, 'synced');
  const customize = header(page).getByRole('button', { name: 'Customize view' });
  const fetchChoice = page.getByRole('menuitemcheckbox', { name: 'Fetch', exact: true });
  await expect(verb(page, 'Pull')).toBeVisible();
  await expect(verb(page, 'Fetch')).toBeEnabled();
  await customize.click();
  await expect(fetchChoice).toHaveAttribute('aria-checked', 'true');
  await fetchChoice.click();
  await expect(verb(page, 'Fetch')).toHaveCount(0);
  await page.reload();
  await expect(verb(page, 'Pull')).toBeVisible();
  await expect(verb(page, 'Fetch')).toHaveCount(0);
  await customize.click();
  await expect(fetchChoice).toHaveAttribute('aria-checked', 'false');
  await page.getByRole('menuitem', { name: 'Reset to defaults' }).click();
  await expect(verb(page, 'Fetch')).toBeEnabled();
  await expect(verb(page, 'Pull')).toBeVisible();
});

test('phone width: opening a repository lands on the History graph', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_rail_expanded', '0'));
  await open(page, 'synced', '');
  const history = page.getByTestId('git-history');
  await expect(page.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true');
  await expect(history.locator('.graph-row[data-sha]').first()).toBeVisible();
  await expect(history.locator('.refs-panel')).toBeHidden();
  await taskEvidence(page, 'toolbar-phone');
  await page.getByTestId('page-header').getByRole('button', { name: 'Back to Branches' }).click();
  await expect(history.locator('.refs-panel')).toBeVisible();
});


test('compact rows keep the graph, lanes, branches and changes in sync across reloads', async ({ page }) => {
  await page.setViewportSize({width: 1440, height: 720});
  await open(page, 'dirty');
  const graph = page.locator('.graph-panel .graph-row:not(.wip-row)').first();
  const branch = page.locator('.refs-panel .ref-row').first();
  await page.locator('.wip-row').click();
  const file = page.locator('.wp-file').first();
  for (const row of [graph, branch, file]) await expect(row).toBeVisible();
  const heights = () => Promise.all([graph, branch, file].map(row => row.evaluate(el => el.getBoundingClientRect().height)));
  const compact = await heights();
  await expect(graph.locator('.gutter')).toHaveAttribute('height', String(compact[0]));
  const toggle = async () => {
    await page.locator('.git-header .ph-more').click();
    await page.getByRole('menuitemcheckbox', {name: 'Compact view'}).click();
  };
  await toggle();
  await expect.poll(async () => (await heights()).every((h, i) => h > compact[i])).toBe(true);
  const comfortable = await heights();
  await expect(graph.locator('.gutter')).toHaveAttribute('height', String(comfortable[0]));
  await page.reload();
  await page.locator('.wip-row').click();
  await expect(file).toBeVisible();
  await expect.poll(heights).toEqual(comfortable);
  await toggle();
  await expect.poll(heights).toEqual(compact);
  await header(page).getByRole('button', {name: /^Switch branch/}).click();
  await expect(page.locator('.ctx-menu')).toContainText('New branch from HEAD');
  await page.keyboard.press('Escape');
  await header(page).getByRole('button', {name: 'New branch'}).click();
  await expect(page.getByRole('dialog')).toContainText('New branch from');
});

test('push review shows every group, cancels safely and keeps the approved destination on a lease retry', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  const requests: Record<string, unknown>[] = [];
  const checks: Record<string, unknown>[] = [];
  const repo = '**/api/v1/repos/' + ids.ahead;
  await page.route(repo + '/push/preflight', route => {
    checks.push(route.request().postDataJSON());
    return route.fulfill({ json: {
      ok: false, commits_ahead: 5, incomplete: true,
      oversized_patches: ['674c014', 'f45be34', 'db44f9d', '09876ac'],
      secrets: [{ path: 'test/fixtures/sample.ts', line: 24, detail: 'Potential secret', commit: '674c014a' }],
      control_paths: [{ path: '.github/workflows/test.yml', detail: 'Workflow definition', commit: 'f45be349' }],
      large_blobs: Array.from({ length: 8 }, (_, i) => ({
        path: 'artifacts/' + (i ? 'bundle' : 'long-path-'.repeat(10)) + '-' + i + '.zip',
        bytes: (i + 8) * 1024 * 1024, detail: (i + 8) + '.0 MiB (> 5 MiB)', commit: '674c014a',
      })),
    } });
  });
  // Both requests end here. No Git operation reaches a remote.
  await page.route(repo + '/push', route => {
    requests.push(route.request().postDataJSON());
    const message = requests.length === 1 ? 'push rejected: behind' : 'force push refused: changed';
    return route.fulfill({ status: 409, json: { code: 'conflict', message } });
  });
  await open(page, 'ahead');
  const push = header(page).locator('[data-verb="push"]');
  await expect(push).toBeEnabled();
  await expect(page.locator('.graph-row[data-sha]').first()).toBeVisible();
  await taskEvidence(page, 'toolbar');
  await page.setViewportSize({ width: 1060, height: 800 });
  const detail = page.getByRole('dialog', { name: 'Commit detail' });
  await expect(detail).toBeVisible();
  await detail.getByRole('button', { name: 'Close Commit detail' }).click();
  await expect(detail).toBeHidden();
  await expectFullyInViewport(page, push);
  await expectFullyInViewport(page, page.getByRole('tab', { name: 'Review', exact: true }));
  await taskEvidence(page, 'toolbar-narrow');
  await page.setViewportSize({ width: 1440, height: 900 });
  const dialog = page.getByRole('dialog', { name: 'Push safety check found issues' });
  await push.click();
  await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeFocused();
  await expect(dialog).toContainText('origin/' + VERB_BRANCH);
  await expect(dialog).toContainText('Part of this push could not be checked');
  await expect(dialog).toContainText('Patch over 128 MiB');
  await expect(dialog).toContainText('674c014, f45be34, db44f9d and 1 more');
  await expect(dialog).not.toContainText('09876ac');
  await expect(dialog).toContainText('test/fixtures/sample.ts:24');
  await expect(dialog).toContainText('.github/workflows/test.yml');
  await expect(dialog.getByText('8.0 MiB', { exact: true })).toHaveCount(1);
  await expect(dialog.getByRole('heading', { name: /Large files.*8/ })).toBeVisible();
  await taskEvidence(page, 'review');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, dialog);
  await expectFullyInViewport(page, dialog.getByRole('button', { name: 'Push anyway' }));
  expect(await dialog.locator('.sheet-body').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await taskEvidence(page, 'review-phone');
  await dialog.getByRole('button', { name: /Show 2 more/ }).click();
  const finalItem = dialog.getByText('artifacts/bundle-7.zip');
  await finalItem.scrollIntoViewIfNeeded();
  await expect(finalItem).toBeInViewport();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  expect(requests).toHaveLength(0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await push.click();
  await dialog.getByRole('button', { name: 'Push anyway' }).click();
  const retry = page.getByRole('dialog', { name: 'Push rejected' });
  await expect(retry).toBeVisible();
  expect(requests).toHaveLength(1);
  await retry.getByRole('button', { name: 'Force push with lease' }).click();
  await expect.poll(() => requests.length).toBe(2);
  expect(checks).toHaveLength(2);
  expect(checks[1].expected_target).toMatchObject({ remote: 'origin', branch: VERB_BRANCH });
  expect(requests).toEqual([
    { preflight_ack: true, expected_target: checks[1].expected_target },
    { preflight_ack: true, expected_target: checks[1].expected_target, force_with_lease: true },
  ]);
});

test('a refused commit separates the full report from the draft, and only a deliberate retry resubmits', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  const submitted: string[] = [];
  const report = ['git commit failed (exit 1):', 'Formatting check failed', 'src/' + 'long-path-'.repeat(18) + 'index.ts:17', 'Review the marked lines.'].join('\n');
  await page.route('**/api/v1/repos/*/commit', route => {
    submitted.push(route.request().postDataJSON().message);
    return route.fulfill({ status: 400, json: { code: 'bad_request', message: report } });
  });
  await open(page, 'dirty');
  await page.locator('.wip-row').click();
  const card = page.getByTestId('commit-card');
  const summary = card.getByLabel('Commit summary');
  const body = card.getByLabel('Commit description (optional)');
  const subject = 'feat: preserve this draft';
  await summary.fill(subject);
  await body.fill('Draft description');
  const submit = card.locator('.wc-commit');
  await submit.click();
  const failure = card.getByTestId('commit-failure');
  await expect(failure).toContainText('Formatting check failed');
  await expect(failure).not.toContainText('index.ts:17');
  await taskEvidence(page, 'commit-blocked');
  const reportButton = failure.getByRole('button', { name: 'View report' });
  await reportButton.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Commit failed', exact: true });
  await expect(dialog).toContainText(report);
  await taskEvidence(page, 'report');
  await dialog.getByRole('button', { name: 'Back to draft' }).click();
  await expect(summary).toHaveValue(subject);
  await expect(body).toHaveValue('Draft description');
  expect(submitted).toEqual([subject + '\n\nDraft description']);
  await failure.getByRole('button', { name: 'Dismiss the commit failure' }).click();
  await expect(page.locator('.toast.error').filter({ hasText: 'Couldn’t commit the changes' })).toHaveCount(0);
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('dialog', { name: 'Changes' })).toBeVisible();
  await expect(summary).toHaveValue(subject);
  await expect(body).toHaveValue('Draft description');
  await summary.fill('feat: retry');
  await submit.click();
  await expect(failure).toContainText('Formatting check failed');
  expect(submitted).toEqual([subject + '\n\nDraft description', 'feat: retry\n\nDraft description']);
  await expect(summary).toHaveValue('feat: retry');
  await taskEvidence(page, 'commit-blocked-phone');
  await reportButton.click();
  await expect(dialog).toContainText(report);
  await expectFullyInViewport(page, dialog);
  await expectFullyInViewport(page, dialog.getByRole('button', { name: 'Back to draft' }));
  expect(await dialog.locator('.sheet-body').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await taskEvidence(page, 'report-phone');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(summary).toHaveValue('feat: retry');
  expect(submitted).toHaveLength(2);
});

for (const push of [false, true]) {
  test(`cancel keeps a draft and a deliberate ${push ? 'Commit and push opens just one review' : 'Commit only never pushes'}`, async ({ page }) => {
    await taskTheme(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    const repo = await seedCardRepo('hv-' + Date.now());
    // A branch without an upstream allows Publish even before the commit.
    execFileSync('git', ['-C', repo.dir, 'branch', '--unset-upstream']);
    await stubForge(page);
    const path = '**/api/v1/repos/' + repo.id;
    const requests: Record<string, unknown>[] = [];
    let checks = 0, pushes = 0;
    await page.route(path + '/commit', route => {
      const body = route.request().postDataJSON();
      requests.push(body);
      if (body.allow_secrets) return route.continue();
      return route.fulfill({ status: 409, json: { code: 'conflict', message: 'commit refused: staged patch exceeds 128 MiB' } });
    });
    // Pause before review so a second gesture could race the first one.
    let resume!: () => void;
    const gate = new Promise<void>(resolve => { resume = resolve; });
    await page.route(path + '/push/preflight', async route => {
      checks++;
      if (push) await gate;
      await route.fulfill({ json: { ok: false, commits_ahead: 1, incomplete: true, oversized_patches: ['674c014'], secrets: [], control_paths: [], large_blobs: [] } });
    });
    await page.route(path + '/push', route => { pushes++; return route.abort(); });
    await openPage(page, 'git/' + repo.id + '/changes');
    const card = page.getByTestId('commit-card');
    const summary = card.getByLabel('Commit summary');
    const body = card.getByLabel('Commit description (optional)');
    const subject = 'feat: review the draft';
    await summary.fill(subject);
    await body.fill('Keep this description');
    const action = card.locator(push ? '.wc-commit' : '.wc-commit-only');
    await expect(action).toHaveText(push ? 'Commit and push' : 'Commit only');
    const large = page.getByRole('dialog', { name: 'Large commit · check incomplete' });
    const toolbar = header(page).locator('[data-verb=push]');
    await expect(toolbar).toBeEnabled();
    await action.click();
    await expect(large).toBeVisible();
    await expect(toolbar).toBeDisabled();
    await large.getByRole('button', { name: 'Cancel' }).click();
    await expect(large).toBeHidden();
    await expect(action).toBeEnabled();
    await expect(toolbar).toBeEnabled();
    await expect(summary).toHaveValue(subject);
    await expect(body).toHaveValue('Keep this description');
    await expect(card.getByTestId('commit-failure')).toHaveCount(0);
    await expect(page.locator('.toast.error')).toHaveCount(0);
    const original = { message: subject + '\n\nKeep this description', amend: false };
    expect(requests).toEqual([original]);
    expect([checks, pushes]).toEqual([0, 0]);
    if (!push) await taskEvidence(page, 'commit-canceled');
    await action.click();
    await large.getByRole('button', { name: 'Commit anyway' }).click();
    await expect(page.locator('.detail-subject')).toHaveText(subject);
    expect(requests).toEqual([original, original, { ...original, allow_secrets: true }]);
    if (push) {
      await expect.poll(() => checks).toBe(1);
      await expect(toolbar).toBeDisabled();
      await toolbar.evaluate(button => (button as HTMLButtonElement).click());
      resume();
      const dialog = page.getByRole('dialog', { name: 'Push safety check found issues' });
      await expect(dialog).toHaveCount(1);
      await taskEvidence(page, 'single-push-review');
      await dialog.getByRole('button', { name: 'Cancel' }).click();
      await expect(dialog).toBeHidden();
    }
    await expect(toolbar).toBeEnabled();
    await expect(page.locator('.toast.error')).toHaveCount(0);
    expect([checks, pushes]).toEqual([push ? 1 : 0, 0]);
    expect(remoteSubject(repo)).toBe('init');
  });
}
