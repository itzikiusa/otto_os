import { test, expect, type Page, type Locator, type TestInfo } from '@playwright/test';
import { standIn as jenkins } from './jenkins-console-fixture';
import { standIn as actions } from './gha-console-fixture';
import { audit } from './accessibility';
import { mockContainersApi } from './containers-mock';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';

test.use({ serviceWorkers: 'block', actionTimeout: 12_000, viewport: { width: 1280, height: 830 } });

const names = ['compare-orders-across-active-inventory-sources', 'import-orders', 'validate-inventory'];
const library = names.map((name, i) => ({
  name, body: '# ' + name + '\n\nValidate order quantities against available stock.',
  category: 'Inventory', description: 'Validate order quantities against available stock.',
  body_hash: String(i + 1).repeat(64),
}));
const providers = library.slice(0, 2).map((s, i) => ({
  ...s, provider: 'codex', body_hash: i === 0 ? '4'.repeat(64) : s.body_hash,
}));

async function setup(page: Page, scheme: 'light' | 'dark') {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(({ workspace, scheme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_rail_expanded', '0');
  }, { workspace, scheme });
  await page.route('**/api/v1/library/**', route => {
    const path = new URL(route.request().url()).pathname;
    const [, , , , action, name, tail] = path.split('/');
    const skill = library.find(s => s.name === name);
    const json = action === 'provider-skills' ? providers : action !== 'skills' ? [] :
      !name ? library : tail === 'files' ? [{ path: 'SKILL.md', size_bytes: 84 }] :
      tail === 'file' ? { path: 'SKILL.md', content: skill?.body } : skill;
    return route.fulfill({ json });
  });
  await mockContainersApi(page, { initialOffline: false });
}

async function capture(page: Page, info: TestInfo, name: string) {
  await expectNoHorizontalOverflow(page);
  const overflow = await page.getByTestId('containers-list').evaluateAll(lists => lists.flatMap(list =>
    [list, ...list.querySelectorAll('*')].filter(el => ['auto', 'scroll'].includes(getComputedStyle(el).overflowX) &&
      el.scrollWidth > el.clientWidth + 1).map(el => [el.className, el.clientWidth, el.scrollWidth])));
  expect(overflow).toEqual([]);
  // Native theme tokens are sRGB. CSSOM serializes alpha < 1 with rgba().
  await expect(page.locator('[data-shell-center]')).toHaveCSS('background-color', /^rgb\(/);
  await page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
}

async function sameRow(first: Locator, last: Locator) {
  await expect(first).toBeVisible();
  await expect(last).toBeVisible();
  const a = (await first.boundingBox())!;
  const b = (await last.boundingBox())!;
  expect(Math.abs((a.y + a.height / 2) - (b.y + b.height / 2))).toBeLessThan(5);
}

async function enlarged(page: Page) {
  await page.emulateMedia({ reducedMotion: 'reduce', contrast: 'more' });
  await page.addStyleTag({ content: ':root { --fs-xs: 14px !important; --fs-s: 15px !important; --fs-m: 16px !important; --fs-l: 19px !important; }' });
  await page.setViewportSize({ width: 1070, height: 780 });
  expect(await page.evaluate(() => matchMedia('(prefers-reduced-motion: reduce)').matches)).toBeTruthy();
}

for (const scheme of ['light', 'dark'] as const) {
  test('Skills Lab toolbar and sync states in ' + scheme, async ({ page }, info) => {
    await setup(page, scheme);
    await page.goto('/#/skills-eval');
    const list = page.getByTestId('skills-list');
    const detail = page.getByTestId('skill-detail');
    await expect(list.getByTestId('skill-row')).toHaveCount(3);
    await expect(detail.getByTestId('skill-name')).toHaveText(names[0]);
    await expect(detail).toContainText('Drifted');
    await sameRow(page.getByRole('heading', { name: 'Skills Lab', exact: true }), page.getByTestId('lab-tabs'));
    for (const [i, state] of ['drifted', 'in_sync', 'single'].entries()) {
      const row = list.getByTestId('skill-row').nth(i);
      await expect(row.locator('[data-sync]')).toHaveAttribute('data-sync', state);
      await expect(row).toHaveAccessibleName(new RegExp(['Drifted', 'In sync', 'One copy'][i]));
    }
    await capture(page, info, 'skills-' + scheme);
    await enlarged(page);
    const more = detail.getByRole('button', { name: 'More actions for ' + names[0] });
    await sameRow(detail.getByTestId('review-skill'), more);
    await capture(page, info, 'skills-large-' + scheme);
    await more.press('Enter');
    await expect(page.getByRole('menuitem', { name: 'Evaluate', exact: true })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Delete from library…' }).press('Enter');
    const confirm = page.getByRole('dialog', { name: 'Delete skill' });
    await expect(confirm).toContainText(names[0]);
    await audit(page, info, 'confirm-delete-skill');
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    await list.getByTestId('skills-list-more').click();
    await expect(page.getByRole('menuitem', { name: 'Import a skill (.zip)…' })).toBeVisible();
    await page.keyboard.press('Escape');
    const drift = list.getByRole('button', { name: /Drifted 1/ });
    await drift.press('Enter');
    await expect(list.getByTestId('skill-row')).toHaveCount(1);
    await drift.press('Enter');
    await list.getByTestId('skill-row').nth(1).click();
    await expect(detail.locator('[data-sync]')).toHaveText('In sync');
    await list.getByTestId('skill-row').nth(2).press('Enter');
    await expect(detail.locator('[data-sync]')).toHaveText('One copy');
    await page.getByTestId('tab-skills').press('ArrowRight');
    await expect(page.getByTestId('tab-review')).toBeFocused();
    await page.getByTestId('tab-review').press('ArrowRight');
    await expect(page.getByTestId('eval-tabs')).toBeVisible();
    await expect(page.locator('.se-main')).toBeVisible();
    await capture(page, info, 'skills-evaluator-' + scheme);
  });

  test('Containers list and details in ' + scheme, async ({ page }, info) => {
    await setup(page, scheme);
    await page.goto('/#/containers');
    const rows = page.getByTestId('container-row');
    await expect(rows).toHaveCount(3);
    await expect(page.getByTestId('container-detail')).toContainText('payments-api');
    const row = rows.filter({ hasText: 'payments-api' });
    await expect(row.getByTestId('container-state')).toHaveAttribute('data-tone', 'ok');
    await expect(row.getByTestId('container-health')).toHaveText('Healthy');
    const detail = page.getByTestId('container-detail');
    await expect(detail.locator('.badge[data-tone=ok]')).toHaveText(['Running', 'Healthy']);
    await expect(rows.filter({ hasText: 'payments-db' }).getByTestId('container-state')).toHaveText('Stopped');
    await capture(page, info, 'containers-' + scheme);
    await enlarged(page);
    const filters = page.getByRole('group', { name: 'Filter by state' });
    for (const filter of await filters.getByRole('button').all()) {
      expect(await filter.evaluate(e => e.scrollHeight <= e.clientHeight + 1)).toBeTruthy();
    }
    await capture(page, info, 'containers-large-' + scheme);
    await row.press('Shift+F10');
    const menu = page.getByRole('menu');
    await expectFullyInViewport(page, menu, 'Container actions');
    await audit(page, info, 'container-menu');
    await menu.getByRole('menuitem', { name: 'Remove container…' }).click();
    const confirm = page.getByRole('dialog', { name: 'Remove container' });
    await expect(confirm).toContainText('payments-api');
    await audit(page, info, 'confirm-remove-container');
    await confirm.getByRole('button', { name: 'Cancel' }).press('Enter');
    await page.getByTestId('containers-list-more').press('Enter');
    await expect(page.getByRole('menuitem', { name: 'Refresh', exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await filters.getByRole('button', { name: /^Stopped/ }).click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('payments-db');
  });
}

test.describe('touch controls', () => {
  test.use({ hasTouch: true, viewport: { width: 375, height: 812 } });

  test('Containers on a phone', async ({ page }, info) => {
    await setup(page, 'dark');
    await page.goto('/#/containers');
    await expect(page.getByTestId('container-row')).toHaveCount(3);
    await capture(page, info, 'containers-phone');
    await page.getByRole('button', { name: 'payments-api actions' }).tap();
    await expect(page.getByRole('menuitem', { name: 'Remove container…' })).toBeVisible();
    await page.keyboard.press('Escape');
    await page.getByTestId('container-row').filter({ hasText: 'payments-api' }).tap();
    await expect(page.getByTestId('container-detail')).toBeVisible();
    await page.getByTestId('container-more').tap();
    await expect(page.getByRole('menuitem', { name: 'Remove container…' })).toBeVisible();
  });

  test('Skills Lab on a phone', async ({ page }, info) => {
    await setup(page, 'light');
    await page.goto('/#/skills-eval');
    await expect(page.getByTestId('skill-row')).toHaveCount(3);
    await capture(page, info, 'skills-phone');
    await page.getByRole('button', { name: 'More actions', exact: true }).tap();
    await expect(page.getByRole('menuitem', { name: 'Import a skill (.zip)…' })).toBeVisible();
    await page.keyboard.press('Escape');
    await page.getByTestId('skill-row').first().tap();
    await expect(page.getByTestId('skill-detail')).toContainText('Drifted');
    await capture(page, info, 'skill-detail-phone');
    await expectFullyInViewport(page, page.getByTestId('sync-providers-btn'), 'Sync providers');
    await page.getByRole('button', { name: 'More actions for ' + names[0] }).tap();
    await expect(page.getByRole('menuitem', { name: 'Evaluate', exact: true })).toBeVisible();
  });

  test('a connected empty runtime leaves the module title readable', async ({ page }, info) => {
    await setup(page, 'light');
    await page.route('**/api/v1/containers/status', route => route.fulfill({ json: {
      available: true, active_context: 'desktop-linux', engine_kind: 'docker_desktop', containers_running: 0,
    } }));
    await page.route(/\/api\/v1\/containers(\?|$)/, route => route.fulfill({ json: { containers: [], stacks: [] } }));
    await page.goto('/#/containers');
    const title = page.locator('.ph-title-text');
    await expect(page.getByText('No containers yet')).toBeVisible();
    await expect(title).toHaveText('Containers');
    expect(await title.evaluate(e => e.scrollWidth <= e.clientWidth + 1)).toBeTruthy();
    await expect(page.getByTestId('container-count')).toHaveAttribute('data-tone', 'neutral');
    await expect(page.getByTestId('container-count')).toHaveText('0 running');
    await capture(page, info, 'containers-empty-phone');
    await expect(page.getByText(/Run an image or start.*Docker Desktop/)).toBeVisible();
    await page.getByRole('button', { name: 'More actions', exact: true }).tap();
    await expect(page.getByRole('menuitem', { name: /Switch context/ })).toBeVisible();
  });
});

// The same matrix failure and success should read alike across CI providers.
// Keep both native provider fixtures. All writes are intercepted and counted.
async function ciPage(page: Page, scheme: 'light' | 'dark', github: boolean, touch: boolean) {
  const fixture = await (github ? actions : jenkins)(page);
  await page.addInitScript(({ scheme, github }) => {
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_rail_expanded', '0');
    if (!github) localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1');
  }, { scheme, github });
  await page.goto('/#/ci');
  if (touch) await page.getByTestId(github ? 'gha-waiting-row' : 'jk-job-team/app').tap();
  await expect(page.getByTestId('jk-loglist')).toContainText(github ? 'Process completed' : 'script returned');
  await expect(page.getByTestId('page-header')).toHaveCount(1);
  const badge = page.getByTestId(github ? 'gha-run-status' : 'jk-build-status');
  await expect(badge).toHaveText(github ? 'Waiting for approval' : 'Failed');
  const primary = github && touch
    ? page.getByTestId('jk-input-banner').getByRole('button', { name: 'Review approval…' })
    : page.getByTestId(github ? 'gha-review-btn' : 'jk-build-btn');
  return { fixture, primary };
}

async function ciTree(page: Page) {
  const tree = page.getByRole('tree', { name: 'Jobs' });
  const selection = tree.getByRole('treeitem', { selected: true });
  const recent = page.getByTestId('jk-recent-team/app').locator('[data-side-row]');
  const app = page.getByTestId('jk-job-team/app').locator('[data-side-row]');
  const folder = page.getByTestId('jk-job-team').locator('[data-side-row]');
  await expect(selection).toHaveCount(1);
  await recent.click();
  await expect(recent).toHaveAttribute('aria-current', 'true');
  await expect(selection).toHaveCount(1);
  const group = page.getByTestId('jk-group-recent');
  await group.press('ArrowLeft');
  await expect(recent).toBeHidden();
  await expect(app).toHaveAttribute('aria-current', 'true');
  await expect(selection).toHaveCount(1);
  await app.press('ArrowLeft');
  await expect(folder).toBeFocused();
  await folder.press('ArrowRight');
  await expect(app).toBeFocused();
  await app.press('Enter');
  await group.press('ArrowRight');
  await expect(recent).toBeVisible();
  await expect(app).toHaveAttribute('aria-current', 'true');
  await expect(selection).toHaveCount(1);
}

async function ciGraph(page: Page, github: boolean, touch: boolean) {
  const toggle = page.locator('.graph-toggle');
  if (touch && !github) await toggle.tap();
  for (const [key, word, tone] of [['failed', 'Failed', 'danger'], ['succeeded', 'Succeeded', 'success']]) {
    const box = github
      ? page.locator(`[data-testid="gha-node"][data-status="${key}"] .head`)
      : page.locator(`[data-testid="jk-stage"][data-status="${key}"][data-stage="Build"]`);
    await expect(box).toHaveAccessibleName(new RegExp(word));
    const icon = box.locator('svg').first();
    await expect(icon).toHaveAttribute('width', '12');
    const actual = await icon.evaluate((el, token) => {
      const expected = document.createElement('span');
      expected.style.color = 'var(--' + token + ')';
      el.parentElement!.append(expected);
      const ok = getComputedStyle(el).color === getComputedStyle(expected).color;
      expected.remove();
      return ok;
    }, tone);
    expect(actual, word + ' uses its semantic token').toBeTruthy();
  }
  if (touch && !github) await toggle.tap();
  if (github) {
    const matrix = page.locator('[data-testid="gha-node"][data-node="test"] .head');
    if (touch) await matrix.tap();
    else await matrix.press('Enter');
    await expect(page.getByTestId('gha-job')).toHaveCount(2);
    await expect(page.getByTestId('gha-step')).toHaveCount(2);
  }
}

async function ciConfirm(page: Page, info: TestInfo, github: boolean, touch: boolean, scheme: 'light' | 'dark') {
  const { fixture, primary } = await ciPage(page, scheme, github, touch);
  const name = (github ? 'actions-' : 'jenkins-') + scheme + (touch ? '-phone' : '');
  await expect(primary).toHaveClass(/primary/);
  await expect(page.getByTestId('jenkins-page').locator('.btn.primary:visible')).toHaveCount(1);
  await capture(page, info, name);
  if (!touch) await enlarged(page);
  await ciGraph(page, github, touch);
  if (!github && !touch) await ciTree(page);
  const pick = page.getByTestId(github ? 'gha-run-pick' : 'jk-build-pick');
  if (touch) await pick.tap();
  else await pick.press('Enter');
  await expectFullyInViewport(page, page.getByRole('menu'), 'CI run menu');
  await expect(page.getByRole('menuitemcheckbox', { name: /^#/, checked: true })).toContainText(github ? '#101' : '#7');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toBeHidden();
  await audit(page, info, name + '-log');
  await expectFullyInViewport(page, primary, 'CI primary action');
  if (touch) await primary.tap();
  else await primary.press('Enter');
  const dialog = github ? page.getByRole('dialog').filter({ has: page.getByTestId('gha-review') }) : page.getByRole('dialog', { name: 'Build?' });
  await expect(dialog).toContainText(github ? 'production' : 'team/app');
  if (github) await expect(page.getByTestId('gha-review-approve')).toBeDisabled();
  const cancel = dialog.getByRole('button', { name: github ? 'Later' : 'Cancel' });
  await expectFullyInViewport(page, cancel, 'Cancel action');
  await capture(page, info, name + '-confirmation');
  if (touch) await cancel.tap();
  else await cancel.click();
  await expect(dialog).toBeHidden();
  expect(fixture.posts).toEqual([]);
}

for (const github of [false, true]) {
  const provider = github ? 'GitHub Actions' : 'Jenkins';
  for (const scheme of ['light', 'dark'] as const) {
    test('CI toolbar · ' + provider + ' · ' + scheme, async ({ page }, info) => {
      await ciConfirm(page, info, github, false, scheme);
    });
  }
  test.describe('CI touch · ' + provider, () => {
    test.use({ hasTouch: true, viewport: { width: 375, height: 812 } });
    test('the selected run keeps the confirmation reachable', async ({ page }, info) => {
      await ciConfirm(page, info, github, true, github ? 'light' : 'dark');
    });
  });
}
