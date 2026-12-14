import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { tmpdir } from 'node:os';
import { expectFullyInViewport } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 820 } });
test.beforeEach(async ({page}, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop browsers');
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base);
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);
  } finally { await ctx.dispose(); }
});

async function create(page: Page, dir: string) {
  await page.getByTestId('ide-target-switcher').press('Enter');
  await page.getByTestId('ide-popover-top-new-project').press('Enter');
  const input = page.getByTestId('ide-bulk-parent-input');
  await input.fill(dir);
  await input.press('Enter');
}

async function save(page: Page, root: string) {
  const request = page.waitForRequest(r => r.method() === 'POST' && r.url().endsWith('/ide/projects'));
  await page.getByTestId('ide-bulk-confirm-btn').press('Enter');
  const project = (await request).postDataJSON();
  expect(project).toMatchObject({ name: basename(root), primary_root: root, folders: [root] });
  await expect(page.getByTestId('ide-bulk-repo-modal')).toHaveCount(0);
  await expect(page.getByTestId('ide-target-switcher')).toContainText(project.name);
  return project as { id: string; name: string; primary_root: string };
}

test('a late list cannot remove a hidden unverified project saved from beyond 1024 entries', async ({ page }) => {
  const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-stale-')));
  const name = '.zz unverified ' + basename(parent).slice(-6);
  const root = join(parent, name);
  const offsets: number[] = [];
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  let waiting = false;
  try {
    for (let i = 0; i < 1071; i++) mkdirSync(join(parent, '.item-' + i));
    mkdirSync(root);
    await page.route('**/api/v1/ide/projects', async route => {
      if (route.request().method() !== 'GET' || waiting) return route.continue();
      waiting = true;
      await delayed;
      await route.fulfill({ json: { projects: [] }, headers: { 'x-fixture': 'stale-projects' } });
    });
    await page.route('**/ide/projects/scan-repos', route =>
      route.fulfill({ status: 500, json: { message: 'Project discovery unavailable' } }));
    await page.route('**/ide/fs/tree?*', async route => {
      const url = new URL(route.request().url());
      if (url.searchParams.get('root') !== parent) return route.continue();
      expect(url.searchParams.get('show_hidden')).toBe('true');
      const offset = Number(url.searchParams.get('offset'));
      offsets.push(offset);
      url.searchParams.set('limit', '256');
      const response = await route.fetch({ url: url.href });
      const entries = (await response.json()).entries as {name:string}[];
      expect(entries.some(entry => entry.name === name)).toBe(offset === 1024);
      await route.fulfill({ response });
    });
    expect((await page.goto('/#/ide'))?.status(), 'IDE application document').toBe(200);
    await expect.poll(() => waiting).toBe(true);
    await create(page, parent);
    const modal = page.getByTestId('ide-bulk-repo-modal');
    await expect(modal.getByRole('button', { name: 'Retry' })).toBeVisible();
    await modal.getByRole('checkbox', { name: /All folders/ }).press('Space');
    await expect(modal.getByTestId('ide-bulk-select-visible')).toContainText('1072');
    await modal.getByTestId('ide-bulk-repo-filter').fill(name);
    const target = modal.getByTestId('ide-bulk-repo-row').filter({ hasText: name });
    await target.getByRole('checkbox').press('Space');
    await expect(target.getByRole('checkbox')).toBeChecked();
    await modal.getByRole('button', { name: 'Refresh', exact: true }).press('Enter');
    await expect(modal.getByTestId('ide-bulk-select-visible')).toBeEnabled();
    await expect(target.getByRole('checkbox')).toBeChecked();
    expect(offsets).toEqual([0, 256, 512, 768, 1024, 0, 256, 512, 768, 1024]);
    await taskEvidence(page, 'late-unverified');
    const project = await save(page, root);
    const received = page.waitForResponse(response => response.headers()['x-fixture'] === 'stale-projects');
    release();
    await (await received).finished();
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    const stored = () => page.evaluate(() => ({
      active: localStorage.getItem('otto.ide.activeProjectId.v1'),
      projects: JSON.parse(localStorage.getItem('otto.ide.projects.v1') || '[]'),
    }));
    const selected = async () => {
      await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
      const state = await stored();
      expect(state.active).toBe(project.id);
      expect(state.projects).toContainEqual(expect.objectContaining({ id: project.id, name }));
    };
    await selected();
    await page.goto('/#/home');
    await page.goBack();
    await selected();
    const synced = page.waitForResponse(r => r.request().method() === 'GET' && r.url().endsWith('/ide/projects'));
    await page.reload();
    expect((await (await synced).json()).projects).toContainEqual(expect.objectContaining(project));
    await selected();
    await expect(page.locator('#ide-explorer-panel-files .is-root-name')).toHaveText(name);
    await taskEvidence(page, 'reopened');
    console.log('picker evidence', JSON.stringify({ entries: 1072, offsets, lateSave: true, reopened: true }));
  } finally { release(); rmSync(parent, { recursive: true, force: true }); }
});

test('a disconnected remote target can open a local folder then discover a sibling from the new project', async ({ page }) => {
  const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-offline-')));
  const suffix = basename(parent).slice(-6);
  const plain = join(parent, 'No manifest ' + suffix);
  const other = join(parent, 'Utilities ' + suffix);
  const offline = 'fixture-offline-' + suffix;
  let refused = 0;
  let scanned = 0;
  try {
    mkdirSync(plain);
    mkdirSync(other);
    writeFileSync(join(other, 'go.mod'), 'module example.invalid/utilities\n');
    // Supply only a synthetic prior selection, never a configured connection.
    await page.addInitScript(id => {
      if (sessionStorage.getItem('started')) return;
      sessionStorage.setItem('started', 'yes');
      localStorage.setItem('otto.ide.lastSshTarget', JSON.stringify({
        connection_id: id, root: '/unavailable/fixture', connection_name: 'Offline fixture',
      }));
    }, offline);
    await page.route('**/api/v1/**', route => {
      const req = route.request();
      const url = new URL(req.url());
      if (req.url().includes(offline) || req.postData()?.includes(offline) || url.searchParams.get('kind') === 'ssh') {
        if (url.pathname.endsWith('/fs/tree')) refused++;
        return route.fulfill({ status: 503, json: { message: 'Remote fixture disconnected' } });
      }
      if (url.pathname.endsWith('/scan-repos')) {
        const chosen = req.postDataJSON().parent_path;
        if (chosen === parent) scanned++;
        else if (chosen !== plain) return route.fulfill({ status: 403, json: { message: 'Choose a local folder' } });
      }
      return route.continue();
    });
    expect((await page.goto('/#/ide'))?.status(), 'IDE application document').toBe(200);
    const switcher = page.getByTestId('ide-target-switcher');
    await expect(switcher).toContainText('Offline fixture');
    await expect.poll(() => refused).toBeGreaterThan(0);
    await expect(page.locator('#ide-explorer-panel-files').getByRole('button', { name: 'Retry' })).toBeVisible();
    await taskEvidence(page, 'remote-offline');
    await create(page, plain);
    await page.getByTestId('ide-bulk-current-folder').press('Space');
    const first = await save(page, plain);
    expect(await page.evaluate(() => localStorage.getItem('otto.ide.lastSshTarget'))).toBeFalsy();
    await create(page, parent);
    const candidate = page.getByTestId('ide-bulk-repo-row').filter({ hasText: basename(other) });
    await expect(candidate).toContainText('Go');
    expect(scanned).toBeGreaterThan(0);
    await candidate.getByRole('checkbox').press('Space');
    await taskEvidence(page, 'live-discovered');
    const second = await save(page, other);
    const select = async (name: string) => {
      await switcher.press('Enter');
      await page.getByTestId('ide-named-project-option').filter({ hasText: name }).press('Enter');
      await expect(switcher).toContainText(name);
    };
    await select(first.name);
    await select(second.name);
    await page.reload();
    await expect(switcher).toContainText(second.name);
    await page.keyboard.press('Meta+,');
    await page.getByTestId('ide-settings-nav-project.modules').click();
    const moduleRow = page.getByTestId('ide-module-row').filter({ hasText: second.name });
    await expect(moduleRow.getByText('Go', { exact: true })).toBeVisible();
    await taskEvidence(page, 'reopened-language');
  } finally { rmSync(parent, { recursive: true, force: true }); }
});

test('projects recover without losing the filter, active target or highlighted workspace', async ({ page }) => {
  const name = 'sample_utilities';
  const project = { id: 'picker-retry', name, primary_root: '/fixture/sample_utilities', folders: ['/fixture/sample_utilities'], pinned: true };
  let available = false;
  let reads = 0;
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/ide/projects', async route => {
    if (route.request().method() !== 'GET') return route.continue();
    if (!available) return route.fulfill({ status: 503, json: { message: 'Unavailable' } });
    reads++;
    await delayed;
    await route.fulfill({ json: { projects: [project] } });
  });
  try {
    await page.goto('/#/ide');
    const target = page.getByTestId('ide-target-switcher');
    await target.press('Enter');
    const popover = page.getByTestId('ide-workspace-popover');
    const search = page.getByTestId('ide-workspace-search');
    const retry = popover.getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeVisible();
    const original = await target.textContent();
    await taskEvidence(page, 'projects-offline');
    available = true;
    await retry.press('Enter');
    await expect.poll(() => reads).toBe(1);
    const refresh = popover.getByRole('button', { name: 'Refresh projects' });
    await expect(refresh).toBeDisabled();
    await expect(search).toBeFocused();
    await search.press('ArrowDown');
    const highlighted = popover.locator('.is-kb').getByTestId('ide-workspace-option');
    await expect(highlighted).toBeVisible();
    const selected = await highlighted.innerText();
    release();
    const row = popover.getByTestId('ide-named-project-option');
    await expect(row).toContainText(name);
    expect(await highlighted.innerText()).toBe(selected);
    expect(reads).toBe(1);
    await search.fill('gi_util');
    available = false;
    await refresh.press('Enter');
    await expect(retry).toBeVisible();
    await expect(row).toContainText(name);
    await expect(search).toHaveValue('gi_util');
    await taskEvidence(page, 'projects-retained');
    available = true;
    await retry.press('Enter');
    await expect.poll(() => reads).toBe(2);
    await expect(refresh).toBeEnabled();
    await expect(search).toBeFocused();
    await expect(retry).toHaveCount(0);
    await expect(search).toHaveValue('gi_util');
    await expect(row).toContainText(name);
    expect(await target.textContent()).toBe(original);
    await taskEvidence(page, 'projects-recovered');
    await page.setViewportSize({ width: 850, height: 640 });
    await expectFullyInViewport(page, popover);
    await expect(row).toBeVisible();
    await expect(search).toHaveValue('gi_util');
    await taskEvidence(page, 'projects-recovered-compact');
  } finally { release(); }
});

test('a long retry keeps the keyboard choice visible and never opens a replacement row', async ({ page }) => {
  let projects = Array.from({ length: 180 }, (_, i) => {
    const root = '/fixture/project-' + i;
    return { id: 'retry-' + i, name: 'Demo ' + String(i).padStart(3, '0'), primary_root: root, folders: [root], pinned: true };
  });
  let online = false;
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/ide/projects', async route => {
    if (route.request().method() !== 'GET') return route.abort();
    if (!online) return route.fulfill({ status: 503, json: { message: 'Unavailable' } });
    await pending;
    await route.fulfill({ json: { projects } });
  });
  try {
    await page.goto('/#/ide');
    const target = page.getByTestId('ide-target-switcher');
    await target.press('Enter');
    const popover = page.getByTestId('ide-workspace-popover');
    const search = page.getByTestId('ide-workspace-search');
    const active = popover.locator('.is-kb');
    const refresh = popover.getByRole('button', { name: 'Refresh projects' });
    const rows = popover.getByTestId('ide-named-project-option');
    const retry = popover.getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeVisible();
    online = true;
    await retry.press('Enter');
    await expect(refresh).toBeDisabled();
    await expect(search).toBeFocused();
    await search.press('ArrowDown');
    await expect(active.getByTestId('ide-workspace-option')).toBeVisible();
    const choice = active.getByTestId('ide-workspace-option');
    const workspace = await choice.textContent();
    release();
    await expect(rows).toHaveCount(180);
    expect(await choice.textContent()).toBe(workspace);
    await expect(active).toBeInViewport({ ratio: 0.98 });
    await taskEvidence(page, 'project-list-return');

    // Simulate late styles expanding the projects above the selected workspace.
    const reflow = await page.addStyleTag({ content: '[data-testid="ide-named-project-option"] { min-height: 62px !important }' });
    await expect(rows.first()).toHaveCSS('min-height', '62px');
    await expect(active).toBeInViewport({ ratio: 0.98 });
    await reflow.evaluate(el => { el.parentNode?.removeChild(el); });
    await expect(active).toBeInViewport({ ratio: 0.98 });
    expect(await choice.textContent()).toBe(workspace);

    // Leave the mouse over the results while the keyboard wraps the list.
    await search.fill('Demo ');
    await rows.nth(2).hover();
    await expect(active).toContainText('Demo 002');
    await search.press('ArrowUp');
    await search.press('ArrowUp');
    await search.press('ArrowUp');
    await expect(active).toContainText('Demo 179');
    await expect(active).toBeInViewport({ ratio: 0.98 });
    online = false;
    await refresh.scrollIntoViewIfNeeded();
    await refresh.press('Enter');
    await expect(retry).toBeInViewport({ ratio: 0.98 });
    await expect(search).toBeFocused();
    await expect(active).toContainText('Demo 179');
    for (let step = 0; step < 16; step++) await search.press('ArrowUp');
    await expect(active).toContainText('Demo 163');
    await expect(active).toBeInViewport({ ratio: 0.98 });
    const warning = popover.getByTestId('load-stale');
    await expect.poll(async () => {
      const banner = (await warning.boundingBox())!;
      return (await active.boundingBox())!.y - banner.y - banner.height;
    }).toBeGreaterThanOrEqual(-1);
    await taskEvidence(page, 'projects-stale-scroll');
    online = true;
    await retry.press('Enter');
    await expect(retry).toHaveCount(0);
    await expect(refresh).toBeEnabled();
    await expect(active).toContainText('Demo 163');
    await search.fill('Demo 1');
    await expect(rows).toHaveCount(80);
    await expect(active).toContainText('Demo 100');
    await expect(active).toBeInViewport({ ratio: 0.98 });
    await search.press('ArrowDown');
    await expect(active).toContainText('Demo 101');
    projects = projects.filter(p => p.id !== 'retry-101');
    await refresh.press('Enter');
    await expect(rows).toHaveCount(79);
    await expect(active).toHaveCount(0);
    await search.press('Enter');
    await expect(popover).toBeVisible();
    await search.press('ArrowDown');
    await expect(active).toContainText('Demo 100');
    await search.press('Escape');
    await expect(target).toBeFocused();
  } finally { release(); }
});

test('composition keys do not switch projects or dismiss the picker', async ({ page }) => {
  await page.route('**/api/v1/ide/projects', route => route.fulfill({ json: { projects: [] } }));
  await page.goto('/#/ide');
  const target = page.getByTestId('ide-target-switcher');
  await target.press('Enter');
  const search = page.getByTestId('ide-workspace-search');
  await expect(search).toBeFocused();
  const popover = page.getByTestId('ide-workspace-popover');
  await expect(popover.getByTestId('ide-workspace-option').first()).toBeVisible();
  const initial = await popover.locator('.is-kb').innerText();
  for (const key of ['ArrowDown', 'ArrowUp', 'Enter', 'Escape']) {
    await search.dispatchEvent('keydown', { key, bubbles: true, cancelable: true, isComposing: true, keyCode: 229 });
    await expect(search).toBeFocused();
    await expect(popover.locator('.is-kb')).toHaveText(initial);
  }
  await search.press('Escape');
  await expect(target).toBeFocused();
});
