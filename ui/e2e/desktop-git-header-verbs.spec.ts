import { test, expect, type Locator, type Page } from '@playwright/test';
import { EXPECT, VERB_STATES, seedVerbRepos, type VerbState } from './git-header-verbs-fixture';
import { expectNoHorizontalOverflow } from './helpers';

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
    const centers = await header(page).locator('[data-verb] .verb-icon svg:visible').evaluateAll(icons =>
      icons.map(icon => { const b = icon.getBoundingClientRect(); return b.y + b.height / 2; }));
    expect(centers.length).toBeGreaterThanOrEqual(5);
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
  await page.route(/\/fetch(\?|$)/, () => {}); // hold the fetch open
  await open(page, 'behind');
  await verb(page, 'Fetch').click();
  await expect(page.getByTestId('git-cancel-network').first()).toHaveAttribute('title', 'Stop the running fetch');
  expect(errors).toEqual([]);
});

test('Pull keeps its modes on the caret; Pop lists the stashes', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, 'behind');
  const menu = page.locator('.ctx-menu');
  await header(page).getByRole('button', { name: 'Pull options', exact: true }).click();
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
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_rail_expanded', '0'));
  await open(page, 'synced', '');
  const history = page.getByTestId('git-history');
  await expect(page.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true');
  await expect(history.locator('.graph-row[data-sha]').first()).toBeVisible();
  await expect(history.locator('.refs-panel')).toBeHidden();
  await page.getByTestId('page-header').getByRole('button', { name: 'Back to Branches' }).click();
  await expect(history.locator('.refs-panel')).toBeVisible();
});


test('compact rows keep the graph, lanes, branches and changes in sync across reloads', async ({ page }) => {
  await page.setViewportSize({width: 1440, height: 720});
  await open(page, 'dirty');
  const graph = page.locator('.graph-panel .graph-row:not(.wip-row)').first();
  const branch = page.locator('.refs-panel .ref-row').first();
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
