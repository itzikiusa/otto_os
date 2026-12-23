import { capture, audit } from './accessibility';
import { expect, test, type Page } from '@playwright/test';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expectFullyInViewport } from './helpers';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';
import { workflowRow, workflowsTab } from './workflowsUi';

test.use({ serviceWorkers: 'block', viewport: { width: 1360, height: 840 }, reducedMotion: 'reduce' });
const density = (page: Page) => page.getByRole('radiogroup', { name: 'List density' });
const task = (page: Page) => page.getByLabel('Task layout', { exact: true });
const look = (page: Page, id: string) => page.locator('[data-look-choice="' + id + '"]');

async function setup(page: Page, scheme: 'light' | 'dark' = 'light') {
  await page.addInitScript(scheme => {
    if (sessionStorage.getItem('appearance-seed')) return;
    sessionStorage.setItem('appearance-seed', '1');
    Object.assign(localStorage, {
      otto_mock: '1', otto_scheme: scheme, otto_theme: 'native', otto_workspace: 'wsp_otto',
      otto_right_width: '357', otto_right_tab: 'notes', otto_right_open: '0',
      otto_sidebar_favorites: '["git"]', otto_sidebar_hidden: '["usage"]',
      'otto.density.connections': 'compact', 'otto.density.git': 'comfortable',
    });
  }, scheme);
  await page.goto('/#/settings/appearance');
  await expect(task(page)).toBeVisible();
}

test.describe('wide touch targets', () => {
  test.use({ hasTouch: true, viewport: { width: 1180, height: 820 } });
  test('a wide touch list keeps every target and its scroll position through density changes', async ({ page, context }, info) => {
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base, 'Wide touch list');
    await ctx.dispose();
    const workflows = Array.from({ length: 80 }, (_, i) => ({
      id: 'row-' + i, name: 'Review ' + i, workspace_id: workspace,
      description: 'Read the inventory summary', graph: { nodes: [], edges: [] },
    }));
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto.density.inbox', 'legacy-value');
      localStorage.setItem('otto_scheme', 'dark');
    }, workspace);
    await page.route('**/api/v1/workspaces/*/workflows', route => route.fulfill({ json: workflows }));
    await workflowsTab(page);
    const row = workflowRow(page, 'row-40');
    const main = row.locator('.tr-main');
    const menu = row.getByTestId('wf-workflow-run');
    await expect(main).toBeVisible();
    await main.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await expectFullyInViewport(page, main, 'Focused row');
    const initial = await main.boundingBox();
    const action = await menu.boundingBox();
    expect(initial!.height).toBeGreaterThanOrEqual(44);
    const first = await main.elementHandle();
    const settings = await context.newPage();
    try {
      await settings.goto('/#/settings/appearance');
      const group = density(settings);
      await expect(group.getByRole('radio', { name: 'Default' })).toBeChecked();
      for (const name of ['Compact', 'Comfortable', 'Default']) {
        const radio = group.getByRole('radio', { name });
        await radio.tap();
        await expect(radio).toBeChecked();
        const target = row.locator('[data-inbox-density]');
        await expect(target).toHaveAttribute('data-inbox-density', name.toLowerCase());
        expect(await main.boundingBox()).toEqual(initial);
        expect(await menu.boundingBox()).toEqual(action);
        expect(await main.evaluate((el, first) => el === first, first)).toBe(true);
      }
      await capture(page, info, 'touch-dark');
      await group.scrollIntoViewIfNeeded();
      await capture(settings, info, 'touch-settings');
    } finally { await settings.close(); }
  });
});

test('two task layout round trips preserve density, customizations and the original view', async ({ page }, info) => {
  await setup(page);
  const group = density(page);
  const compact = group.getByRole('radio', { name: 'Compact' });
  const apply = page.getByRole('button', { name: 'Apply layout' });
  const select = task(page);
  const html = page.locator('html');
  await expect(select).toHaveValue('');
  await compact.click();
  const personal = () => page.evaluate(() => ['otto_right_width', 'otto_right_tab', 'otto_right_open', 'otto_sidebar_favorites',
    'otto_sidebar_hidden', 'otto.density.git', 'otto.density.connections', 'otto_scheme', 'otto_theme'].map(k => localStorage.getItem(k)));
  const original = await personal();
  const steps = [['plan', 'index'], ['investigate', 'horizon'], ['supervise', 'signal'], ['develop', 'atlas'], ['focus', 'focus'], ['', 'atlas']];
  for (let round = 0; round < 2; ++round) {
    for (const [id, expectedLook] of steps) {
      const before = await html.getAttribute('data-look');
      await select.selectOption(id);
      await expect(html).toHaveAttribute('data-look', before!);
      await expect(look(page, expectedLook)).toHaveAttribute('aria-checked', 'true');
      await apply.press('Enter');
      await expect(apply).toBeDisabled();
      await expect(html).toHaveAttribute('data-look', expectedLook);
      await expect(compact).toBeChecked();
      if (id === 'investigate') {
        if (!round) {
          await page.getByTestId('rpanel-tabs').getByRole('tab', { name: 'Files' }).click();
          await page.reload();
        }
        await expect(page.getByTestId('rpanel-tabs').getByRole('tab', { selected: true })).toHaveAccessibleName('Files');
      }
      if (id === 'plan' && !round) {
        await select.scrollIntoViewIfNeeded();
        await capture(page, info, 'plan-light');
      }
      expect(await personal()).toEqual(original);
    }
    await page.reload();
    await expect(select).toHaveValue('');
    await expect(compact).toBeChecked();
    await expect(page.locator('.rpanel')).toBeHidden();
  }
});

test('keyboard navigation leaves composing and modified keys alone and keeps focus after closing', async ({ page }) => {
  await setup(page, 'dark');
  const current = density(page).getByRole('radio', { name: 'Default' });
  await current.focus();
  await current.dispatchEvent('keydown', { key: 'ArrowRight', isComposing: true, bubbles: true });
  await expect(current).toBeFocused();
  await current.dispatchEvent('keydown', { key: 'End', altKey: true, bubbles: true });
  await expect(current).toBeChecked();
  await current.press('End');
  const comfortable = density(page).getByRole('radio', { name: 'Comfortable' });
  await expect(comfortable).toBeChecked();
  await comfortable.press('Tab');
  await page.keyboard.press('Shift+Tab');
  await expect(comfortable).toBeFocused();
  await comfortable.press('Home');
  await expect(current).toBeChecked();
  const enlarge = page.getByRole('button', { name: 'Enlarge Threads preview' });
  await enlarge.press('Enter');
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await dialog.dispatchEvent('keydown', { key: 'ArrowRight', isComposing: true, bubbles: true });
  await expect(dialog).toContainText('Atlas');
  await page.keyboard.press('Escape');
  await expect(enlarge).toBeFocused();
  await enlarge.press('Enter');
  await page.keyboard.press('ArrowRight');
  await expect(dialog).toContainText('Horizon');
  await page.keyboard.press('Escape');
  await expect(look(page, 'horizon')).toBeFocused();
  await task(page).selectOption('plan');
  const cancel = page.locator('.looks').getByRole('button', { name: 'Cancel' });
  await cancel.press('Enter');
  await expect(task(page)).toBeFocused();
  await task(page).selectOption('develop');
  await page.getByRole('button', { name: 'Apply layout' }).press('Enter');
  const undo = page.locator('.looks').getByRole('button', { name: 'Undo' });
  await expect(undo).toBeFocused();
  await undo.press('Enter');
  await expect(task(page)).toBeFocused();
});

for (const scheme of ['light', 'dark'] as const) {
  test('accessibility on Appearance, search, menu and preview in ' + scheme, async ({ page }, info) => {
    test.setTimeout(80_000);
    await setup(page, scheme);
    // The mock socket emits its fixture notice after startup. Dismiss it
    // before reviewing the dialog, whose footer it would otherwise cover.
    const notice = page.locator('.toast').filter({ hasText: 'Mock mode' });
    await notice.getByLabel('Dismiss', { exact: true }).click();
    await expect(notice).toHaveCount(0);
    await expect(page.getByTestId('nav-account')).toHaveAccessibleName(/Account.*Root.*root/);
    await expect(page.getByTestId('nav-quick-jump')).toHaveAccessibleName(/Quick jump/);
    // The compact rail stays mounted, hidden, beside the open sidebar.
    await expect(page.getByTestId('nav-ws-switcher').filter({ visible: true })).toHaveAccessibleName(/otto.*switch workspace/);
    await expect(page.locator('.statusbar .dock')).toHaveAccessibleName('Ask Otto');
    await density(page).scrollIntoViewIfNeeded();
    await audit(page, info, 'appearance');
    const filter = page.getByLabel('Filter settings', { exact: true });
    await filter.fill('density');
    const entry = page.locator('[data-target="appearance"]').first();
    await expect(entry).toBeVisible();
    await audit(page, info, 'appearance-filter');
    await entry.press('Shift+F10');
    await expect(page.getByRole('menu')).toBeVisible();
    await audit(page, info, 'appearance-menu');
    await page.keyboard.press('Escape');
    await expect(entry).toBeFocused();
    await filter.fill('');
    const open = page.getByRole('button', { name: 'Enlarge Threads preview' });
    await open.press('Enter');
    await expect(page.getByRole('dialog')).toHaveAccessibleName(/Atlas/);
    await expectFullyInViewport(page, page.getByRole('dialog').getByRole('button', { name: 'Next' }), 'Next preview');
    await audit(page, info, 'preview');
    await page.keyboard.press('Escape');

    await page.route('**/looks/*-git-*.webp', route => route.fulfill({ status: 503, body: '' }));
    await page.getByRole('group', { name: 'Preview page' }).getByText('Git').click();
    const retry = page.locator('.looks').getByRole('button', { name: 'Retry' });
    await expect(retry).toBeVisible();
    await audit(page, info, 'preview-failure');
    await page.unroute('**/looks/*-git-*.webp');
    await retry.press('Enter');
    await expect.poll(() => page.locator('.looks img').evaluate((el: HTMLImageElement) => el.naturalWidth)).toBeGreaterThan(0);
    await expect(page.getByRole('button', { name: 'Enlarge Git preview' })).toBeFocused();
    await page.setViewportSize({ width: 390, height: 844 });
    await task(page).selectOption('plan');
    await task(page).scrollIntoViewIfNeeded();
    const selected = look(page, 'index');
    await expect(selected).toHaveAttribute('aria-checked', 'true');
    await expect(selected).toBeInViewport({ ratio: 0.98 });
    const nav = page.getByRole('navigation', { name: 'Primary' });
    // Mock sessions alternate working and idle. Whenever a count is visible
    // the accessible name must explain the same count.
    const agents = nav.locator('[data-nav-id="agents"]');
    await expect.poll(async () => {
      const label = await agents.ariaSnapshot();
      const count = await agents.locator('.bn-badge').allTextContents();
      return label.includes(count.length ? 'Agents, ' + count[0] + ' working' : 'Agents');
    }).toBe(true);
    await expect(nav.getByTestId('bottomnav-menu')).toHaveAccessibleName(/Menu.*1 running/);
    await audit(page, info, 'appearance-narrow');
  });
}

test('a selected thread stays anchored when a second window changes density', async ({ page, context }, info) => {
  type MockRuntime = { seed(session: Record<string, unknown>): void };
  await setup(page, 'dark');
  await page.waitForFunction(() => !!(window as Window & { __mockRuntime?: MockRuntime }).__mockRuntime?.seed);
  await page.evaluate(() => {
    const runtime = (window as Window & { __mockRuntime?: MockRuntime }).__mockRuntime!;
    const now = Date.now();
    for (let i = 0; i < 55; ++i) {
      const at = new Date(now - (54 - i) * 1000).toISOString();
      runtime.seed({ id: 'rt_sample' + i, title: 'Check report ' + i, provider: 'codex', last_turn_status: 'completed', created_at: at, last_active_at: at });
    }
    location.hash = '#/threads/rt_sample27';
  });
  const row = page.locator('[data-thread-row-id="rt_sample27"] .tr-row.selected');
  const main = row.locator('.tr-main');
  await expect(main).toHaveAttribute('aria-current', 'true');
  const inbox = page.locator('.th-scroll');
  // WebKit had saved a 227px offset before the jump. Wait until the
  // inbox can scroll to it, then let the normal listener record it.
  await expect.poll(() => inbox.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(228);
  await inbox.evaluate(el => new Promise<void>(resolve => {
    el.addEventListener('scroll', () => resolve(), { once: true });
    el.scrollTop = el.scrollTop === 227 ? 228 : 227;
  }));
  await main.evaluate(el => {
    const list = el.closest('.th-scroll')!;
    el.scrollIntoView({ block: 'center', behavior: 'instant' });
    // A list refresh in the same turn runs observers before the scroll event.
    // The old scroll anchor must not move the selected thread offscreen.
    const marker = list.appendChild(document.createComment('refresh'));
    marker.remove();
  });
  await expectFullyInViewport(page, main, 'Current thread');
  const element = await row.elementHandle();
  const initial = (await row.boundingBox())!;
  const settings = await context.newPage();
  try {
    await setup(settings, 'dark');
    const group = density(settings);
    for (const label of ['Comfortable', 'Compact', 'Default']) {
      await group.getByRole('radio', { name: label }).click();
      await expect(row).toHaveAttribute('data-inbox-density', label.toLowerCase());
      await expect(main).toHaveAttribute('aria-current', 'true');
      // A newly mounted neighbor must match the placeholder it replaced.
      const placeholder = page.locator('.th-scroll .row-slot .placeholder').last();
      await expect.poll(async () => (await placeholder.boundingBox())?.height).toBe((await row.boundingBox())!.height);
      await expect.poll(async () => Math.abs((await row.boundingBox())!.y - initial.y)).toBeLessThanOrEqual(1);
      const height = (await row.boundingBox())!.height;
      if (label === 'Comfortable') expect(height).toBeGreaterThan(initial.height);
      if (label === 'Compact') expect(height).toBeLessThan(initial.height);
      if (label === 'Default') expect(height).toBe(initial.height);
      expect(await row.evaluate((el, first) => el === first, element)).toBe(true);
      await capture(page, info, 'thread-' + label.toLowerCase());
    }
  } finally { await settings.close(); }
});

test('restoring the original layout and density reopens the same project, active file and unsaved draft', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const root = realpathSync(tempDir('otto-appearance-project-'));
  const active = join(root, 'active.txt');
  const neighbor = join(root, 'neighbor.txt');
  writeFileSync(active, 'First version');
  writeFileSync(neighbor, 'Second file');
  const name = 'Appearance sample ' + Date.now();
  try {
    const workspace = await ctx.post(base + '/api/v1/workspaces', { data: { name, root_path: root } });
    await expect(workspace).toBeOK();
    const { id } = await workspace.json();
    const project = await ctx.post(base + '/api/v1/ide/projects', { data: { name, primary_root: root, folders: [root], pinned: true } });
    await expect(project).toBeOK();
    const pid = (await project.json()).project.id;
    await taskTheme(page);
    // Seed once, so a hard reload cannot repair a lost project or open file.
    await page.addInitScript(({ id, pid, name, root, active, neighbor }) => {
      if (location.protocol === 'about:' || sessionStorage.getItem('appearance-project')) return;
      sessionStorage.setItem('appearance-project', '1');
      Object.assign(localStorage, {
        otto_workspace: id, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1',
        'otto.ide.activeProjectId.v1': pid,
        'otto.ide.projects.v1': JSON.stringify([{ id: pid, name, primaryRoot: root, folders: [root], pinned: true, updatedAt: Date.now() }]),
        ['otto.ide.openTabs.v1:' + root]: JSON.stringify({ paths: [neighbor, active], activePath: active, splitPath: null, projectScoped: [], pinned: [neighbor] }),
        'otto.ide.preferences.v1': JSON.stringify({ autoSave: false, keymapPreset: 'standard' }),
        'otto.ide.keymapPreset': 'standard',
      });
    }, { id, pid, name, root, active, neighbor });
    const writes: string[] = [];
    page.on('request', req => {
      if (req.method() === 'PUT' && new URL(req.url()).pathname.endsWith('/ide/fs/file')) writes.push(req.method());
    });
    await page.goto('/#/ide');
    const switcher = page.getByTestId('ide-target-switcher');
    const editor = page.getByRole('textbox', { name: 'Code editor for active.txt' });
    await expect(switcher).toContainText(name);
    await expect(editor).toHaveText('First version');
    await editor.click();
    await editor.press('End');
    await page.keyboard.type(' with edits');
    const edited = 'First version with edits';
    await expect(editor).toHaveText(edited);
    await expect.poll(() => page.evaluate(path =>
      JSON.parse(localStorage.getItem('otto.ide.undoDraft:' + path) || '{}').draftContent, active)).toBe(edited);
    await page.goto('/#/settings/appearance');
    await expect(task(page)).toHaveValue('');
    const lookBefore = await page.locator('html').getAttribute('data-look');
    const apply = page.getByRole('button', { name: 'Apply layout' });
    for (const layout of ['plan', '']) {
      await task(page).selectOption(layout);
      await apply.press('Enter');
      await expect(apply).toBeDisabled();
      await expect(page.locator('html')).toHaveAttribute('data-look', layout ? 'index' : lookBefore!);
      const choice = density(page).getByRole('radio', { name: layout ? 'Compact' : 'Default' });
      await choice.click();
      await expect(choice).toBeChecked();
    }
    await page.reload();
    await expect(task(page)).toHaveValue('');
    await expect(density(page).getByRole('radio', { name: 'Default' })).toBeChecked();
    await page.goto('/#/ide');
    await expect(switcher).toContainText(name);
    await expect(editor).toHaveText(edited);
    const restored = await page.evaluate(root => ({
      project: localStorage.getItem('otto.ide.activeProjectId.v1'),
      tabs: JSON.parse(localStorage.getItem('otto.ide.openTabs.v1:' + root) || '{}'),
      keymap: localStorage.getItem('otto.ide.keymapPreset'),
    }), root);
    expect(restored).toMatchObject({ project: pid, tabs: { paths: [neighbor, active], activePath: active, pinned: [neighbor] }, keymap: 'standard' });
    expect(readFileSync(active, 'utf8')).toBe('First version');
    expect(readFileSync(neighbor, 'utf8')).toBe('Second file');
    expect(writes).toEqual([]);
    await taskEvidence(page, 'original-project-restored');
  } finally { await ctx.dispose(); }
});
