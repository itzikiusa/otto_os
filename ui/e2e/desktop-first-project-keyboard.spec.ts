import { expect, test, type Locator, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.setTimeout(120_000);
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const SCRATCHES_ROOT = '/synthetic/scratches';
const PARENT_ROOT = '/synthetic/projects';
const APP_ROOT = '/synthetic/projects/first-app';
const HIDDEN_CHILD = '/synthetic/projects/first-app/.hidden-service';

interface SyntheticProject {
  id: string;
  name: string;
  primary_root: string;
  folders: string[];
  pinned: boolean;
}

interface SyntheticEntry {
  name: string;
  path: string;
  kind: 'dir' | 'file';
  size?: number;
  hidden?: boolean;
}

const TREE: Record<string, SyntheticEntry[]> = {
  [SCRATCHES_ROOT]: [],
  [PARENT_ROOT]: [
    { name: 'first-app', path: APP_ROOT, kind: 'dir' },
  ],
  [APP_ROOT]: [
    { name: '.hidden-service', path: HIDDEN_CHILD, kind: 'dir', hidden: true },
    { name: 'notes.md', path: `${APP_ROOT}/notes.md`, kind: 'file', size: 38 },
  ],
  [HIDDEN_CHILD]: [
    { name: 'service.txt', path: `${HIDDEN_CHILD}/service.txt`, kind: 'file', size: 24 },
  ],
};

function selectAllShortcut(browserName: string): string {
  return process.platform === 'darwin' || browserName === 'webkit' ? 'Meta+a' : 'Control+a';
}

/**
 * Pure-keyboard Tab stepper. On macOS WebKit, Option+Tab (`Alt+Tab`) visits
 * buttons, links and checkboxes in addition to text fields, while plain `Tab`
 * in Chromium visits every interactive control.
 */
async function tabUntilFocused(
  page: Page,
  target: Locator,
  browserName: string,
  opts: { reverse?: boolean; maxSteps?: number } = {},
): Promise<void> {
  const { reverse = false, maxSteps = 30 } = opts;
  const baseKey = browserName === 'webkit' ? 'Alt+Tab' : 'Tab';
  const key = reverse ? `Shift+${baseKey}` : baseKey;
  for (let step = 0; step < maxSteps; step++) {
    const focused = await target.evaluate((el) => document.activeElement === el).catch(() => false);
    if (focused) return;
    await page.keyboard.press(key);
  }
  await expect(target).toBeFocused();
}

async function clearAndType(page: Page, browserName: string, text: string): Promise<void> {
  await page.keyboard.press(selectAllShortcut(browserName));
  await page.keyboard.press('Backspace');
  await page.keyboard.type(text);
}

interface FirstProjectFixture {
  projects: SyntheticProject[];
  projectCreates: Array<Record<string, unknown>>;
  scanRequests: string[];
  treeRequests: Array<{ root: string; showHidden: string | null }>;
  unexpectedWrites: string[];
  pageErrors: string[];
}

async function mountFirstProjectFixture(page: Page): Promise<FirstProjectFixture> {
  const state: FirstProjectFixture = {
    projects: [],
    projectCreates: [],
    scanRequests: [],
    treeRequests: [],
    unexpectedWrites: [],
    pageErrors: [],
  };

  page.on('pageerror', (err) => state.pageErrors.push(err.message));

  await taskTheme(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_workspace');
    localStorage.removeItem('otto.ide.activeProjectId.v1');
    localStorage.removeItem('otto.ide.projects.v1');
    localStorage.removeItem('otto.ide.lastRoot.v1');
    localStorage.removeItem('otto.ide.lastSshTarget');
    localStorage.removeItem('otto.ide.recentFolders.v1');
  });

  await page.route('**/api/v1/walkthroughs/resolve**', (r) => r.fulfill({ status: 502, json: {} }));
  await page.route(/otto-tour[^/]*\.(mp4|jpg|vtt)(\?(?!import)|$)/, (r) => r.abort('internetdisconnected'));
  await page.routeWebSocket('**/ws/**', () => {});

  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const method = req.method();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });

    if (apiPath === '/workspaces') {
      if (method !== 'GET') {
        state.unexpectedWrites.push(`${method} ${apiPath}`);
        return route.abort();
      }
      return send([]);
    }

    if (apiPath === '/scratches') {
      return send({ root: SCRATCHES_ROOT });
    }

    if (apiPath === '/ide/projects') {
      if (method === 'GET') {
        return send({ projects: state.projects });
      }
      if (method === 'POST') {
        const body = req.postDataJSON() as Record<string, unknown>;
        state.projectCreates.push(body);
        const folders = Array.isArray(body.folders) ? (body.folders as string[]) : [String(body.primary_root ?? '')];
        const saved: SyntheticProject = {
          id: String(body.id || `proj-synthetic-${state.projectCreates.length}`),
          name: String(body.name || 'IDE Project'),
          primary_root: String(body.primary_root || folders[0] || ''),
          folders,
          pinned: body.pinned !== false,
        };
        const idx = state.projects.findIndex((p) => p.id === saved.id);
        if (idx >= 0) state.projects[idx] = saved;
        else state.projects.push(saved);
        return send({ project: saved });
      }
      state.unexpectedWrites.push(`${method} ${apiPath}`);
      return route.abort();
    }

    if (apiPath === '/ide/projects/scan-repos') {
      const body = req.postDataJSON() as { parent_path?: string };
      const parentPath = String(body?.parent_path ?? '');
      state.scanRequests.push(parentPath);
      if (parentPath === APP_ROOT || parentPath === PARENT_ROOT) {
        return send({ message: 'Project discovery unavailable' }, 503);
      }
      return send({ parent_path: parentPath || '/synthetic', repos: [] });
    }

    if (apiPath === '/ide/fs/tree') {
      const root = (url.searchParams.get('root') || '').replace(/\/+$/, '') || '/';
      const dir = (url.searchParams.get('path') || root).replace(/\/+$/, '') || root;
      const showHidden = url.searchParams.get('show_hidden');
      state.treeRequests.push({ root: dir, showHidden });
      const raw = TREE[dir] ?? [];
      const entries = raw
        .filter((e) => showHidden === 'true' || !e.hidden)
        .map(({ name, path, kind, size }) => ({ name, path, kind, size }));
      return send({ root, path: dir, entries, truncated: false, entries_truncated: false });
    }

    if (apiPath === '/ide/fs/file') {
      const filePath = url.searchParams.get('path') || '';
      const content = '# First Keyboard Project\nReady via keyboard.\n';
      return send({
        path: filePath,
        content,
        language: 'markdown',
        size: content.length,
        sha256: 'synthetic-sha256',
        binary: false,
        read_only: false,
        truncated: false,
        line_count: 2,
      });
    }

    if (apiPath === '/ide/fs/watch') {
      return send({ watched: [] });
    }

    if (/^\/ide\/projects\/[^/]+\/security$/.test(apiPath)) {
      if (method !== 'GET') {
        state.unexpectedWrites.push(`${method} ${apiPath}`);
        return route.abort();
      }
      return send({
        settings: { checks: [], excludes: [], excluded_roots: [], root_excludes: {} },
        roots: [APP_ROOT],
        engine: { version: 'synthetic', updated_at: '2026-12-01T00:00:00Z', checked_at: '2026-12-01T00:00:00Z' },
        scans: [],
        baseline: null,
        schedule: null,
        latest_detail: null,
      });
    }

    if (/^\/ide\/projects\/[^/]+\/security\/dast$/.test(apiPath)) {
      return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
    }

    // Read-only background probes initiated by IDE shell/tree/editor.
    if (
      apiPath === '/ide/gutter' ||
      apiPath === '/ide/build-tools/model' ||
      apiPath === '/ide/projects/modules/languages' ||
      apiPath.startsWith('/ide/lsp/') ||
      apiPath.startsWith('/ide/runs') ||
      apiPath.startsWith('/ide/git/') ||
      apiPath.startsWith('/ide/search') ||
      apiPath.startsWith('/ide/toolchains') ||
      apiPath.startsWith('/ide/environments') ||
      apiPath.startsWith('/ide/plugins')
    ) {
      return send(apiPath === '/ide/gutter' ? { items: [] } : {});
    }

    if (apiPath.startsWith('/ide/') && method !== 'GET') {
      state.unexpectedWrites.push(`${method} ${apiPath}`);
      return route.abort();
    }

    if (
      /^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions|connections|brokers|notifications)(\/|$)/.test(apiPath) ||
      apiPath === '/auth/provider-accounts' ||
      apiPath === '/providers/models' ||
      method !== 'GET'
    ) {
      if (method !== 'GET') {
        state.unexpectedWrites.push(`${method} ${apiPath}`);
        return route.abort();
      }
      return send([]);
    }

    return route.fallback();
  });

  return state;
}

test('F7: pure keyboard first-project flow handles All folders fallback, Escape back-out without writes, and return to completion', async ({
  page,
  browserName,
}, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop browsers only');
  const fx = await mountFirstProjectFixture(page);

  // 1. Start in Getting started -> IDE guide -> Open IDE using keyboard only.
  await page.goto('/#/walkthroughs/getting-started');
  const guide = page.getByTestId('guide-article');
  await expect(guide).toHaveAttribute('data-guide-id', 'getting-started', { timeout: 45_000 });
  await expect(guide).toContainText('New project…', { timeout: 30_000 });
  await expect(guide).toContainText('All folders');
  await expect(guide).toContainText('Use this folder');
  await expect(guide).toContainText('Create project');

  const ideGuideLink = guide.getByRole('link', { name: 'IDE', exact: true }).first();
  await ideGuideLink.focus();
  await expect(ideGuideLink).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(guide).toHaveAttribute('data-guide-id', 'ide');
  await expect(guide).toContainText('Open a folder that Scan missed');

  const openIdeBtn = page.getByRole('button', { name: 'Open IDE', exact: true });
  await openIdeBtn.focus();
  await expect(openIdeBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/ide$/);

  // 2. Empty-project first-use state lands on Scratches; open switcher and back out via Escape.
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toContainText('Scratches', { timeout: 30_000 });
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  await expectNoHorizontalOverflow(page);

  await switcher.focus();
  await expect(switcher).toBeFocused();
  await page.keyboard.press('Enter');

  const popover = page.getByTestId('ide-workspace-popover');
  const popoverSearch = page.getByTestId('ide-workspace-search');
  await expect(popover).toBeVisible();
  await expect(popoverSearch).toBeFocused();
  await expect(popover).toContainText('Choose New project… to open one folder or group several folders together.');
  await expect(popover).toBeInViewport({ ratio: 1 });
  await expectFullyInViewport(page, popover, 'project switcher popover');

  await page.keyboard.press('Escape');
  await expect(popover).toBeHidden();
  await expect(switcher).toBeFocused();
  expect(fx.projectCreates).toHaveLength(0);

  // 3. Reopen switcher from focused trigger, Tab to "New project…", trigger scan miss,
  //    select All folders + Use this folder, then BACK OUT with Escape before creating.
  await page.keyboard.press('Enter');
  await expect(popoverSearch).toBeFocused();
  const newProjectBtn = page.getByTestId('ide-popover-top-new-project');
  await tabUntilFocused(page, newProjectBtn, browserName);
  await page.keyboard.press('Enter');

  const modal = page.getByRole('dialog', { name: 'New IDE project' });
  const nameInput = modal.getByLabel('Project name', { exact: true });
  const pathInput = modal.getByLabel('Project folder or parent directory', { exact: true });
  const allFoldersCheckbox = modal.getByRole('checkbox', { name: /All folders/ });
  const useThisFolderCheckbox = modal.getByRole('checkbox', { name: /Use this folder/ });
  const confirmBtn = modal.getByTestId('ide-bulk-confirm-btn');

  await expect(modal).toBeVisible();
  await expectFullyInViewport(page, modal, 'New IDE project modal');
  await expect(nameInput).toBeFocused();
  await expect(confirmBtn).toBeDisabled();

  await page.keyboard.type('Aborted First Project');
  await expect(nameInput).toHaveValue('Aborted First Project');

  await tabUntilFocused(page, pathInput, browserName);
  await clearAndType(page, browserName, APP_ROOT);
  await expect(pathInput).toHaveValue(APP_ROOT);
  await page.keyboard.press('Enter');

  // Simulated scan/discovery failure -> Retry shown, Create project stays disabled.
  await expect(modal.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await expect(confirmBtn).toBeDisabled();

  // Keyboard-select All folders -> bypasses discovery and lists hidden folders + Use this folder.
  await tabUntilFocused(page, allFoldersCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(allFoldersCheckbox).toBeChecked();
  await expect(useThisFolderCheckbox).toBeVisible();
  await expect(modal.getByTestId('ide-bulk-repo-row').filter({ hasText: '.hidden-service' })).toBeVisible();

  await tabUntilFocused(page, useThisFolderCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(useThisFolderCheckbox).toBeChecked();
  await expect(confirmBtn).toBeEnabled();
  await expect(confirmBtn).toContainText('Create project (1)');

  await taskEvidence(page, 'first-project-before-escape');

  // Back out with Escape: zero writes, modal closes, switcher stays Scratches, focus returns cleanly.
  await page.keyboard.press('Escape');
  await expect(modal).toBeHidden();
  try {
    await expect(switcher).toBeFocused();
  } catch (err) {
    const active = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement | null;
      return el
        ? `${el.tagName.toLowerCase()}#${el.id}[testid=${el.dataset?.testid ?? ''}][aria=${el.getAttribute('aria-label') ?? ''}][text=${(el.textContent ?? '').trim().slice(0, 40)}]`
        : 'null';
    });
    throw new Error(`After Escape, expected ide-target-switcher focused but activeElement=${active}`, { cause: err });
  }
  await expect(switcher).toContainText('Scratches');
  expect(fx.projectCreates, 'Escape back-out must not create a project').toHaveLength(0);
  expect(fx.unexpectedWrites, 'no unintended writes on cancel').toEqual([]);

  // 4. Return via keyboard from the restored switcher focus and complete creating the first project.
  await page.keyboard.press('Enter');
  await expect(popoverSearch).toBeFocused();
  await tabUntilFocused(page, newProjectBtn, browserName);
  await page.keyboard.press('Enter');

  await expect(modal).toBeVisible();
  await expect(nameInput).toBeFocused();
  await expect(nameInput, 'fresh modal clears canceled draft').toHaveValue('');
  await expect(confirmBtn).toBeDisabled();

  const finalName = 'First Keyboard Project';
  await page.keyboard.type(finalName);
  await tabUntilFocused(page, pathInput, browserName);
  await clearAndType(page, browserName, APP_ROOT);

  // Trigger Scan button via keyboard Tab + Enter (matching Getting started guide).
  const scanBtn = modal.getByRole('button', { name: 'Scan', exact: true });
  await tabUntilFocused(page, scanBtn, browserName);
  await page.keyboard.press('Enter');
  await expect(modal.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();

  await tabUntilFocused(page, allFoldersCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(allFoldersCheckbox).toBeChecked();
  await expect(useThisFolderCheckbox).toBeVisible();
  expect(fx.treeRequests.some((r) => r.root === APP_ROOT && r.showHidden === 'true')).toBe(true);

  await tabUntilFocused(page, useThisFolderCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(useThisFolderCheckbox).toBeChecked();
  await expect(confirmBtn).toBeEnabled();

  await taskEvidence(page, 'first-project-modal-ready');

  await tabUntilFocused(page, confirmBtn, browserName);
  await page.keyboard.press('Enter');

  await expect(modal).toBeHidden();
  expect(fx.projectCreates).toHaveLength(1);
  expect(fx.projectCreates[0]).toMatchObject({
    name: finalName,
    primary_root: APP_ROOT,
    folders: [APP_ROOT],
  });

  await expect(switcher).toContainText(finalName);
  const projectTree = page.getByTestId('ide-project-tree');
  const rootItem = projectTree.getByRole('treeitem').first();
  await expect(rootItem).toContainText('first-app');
  await rootItem.focus();
  await expect(rootItem).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(projectTree).toContainText('notes.md');
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'first-project-created', true);

  // 5. Switch between Scratches and the new project using Arrow keys + Enter in the switcher.
  // The phone capture restores viewport size before the desktop switcher remounts.
  await expect(page.locator('.shell:not(.mobile)').getByTestId('ide-target-switcher')).toBeVisible();
  await switcher.focus();
  await expect(switcher).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(popoverSearch).toBeFocused();
  await expect(popover.getByTestId('ide-named-project-option')).toContainText(finalName);

  // First flat item is Scratches; ArrowDown moves highlight to the created named project, ArrowUp returns to Scratches.
  await page.keyboard.press('ArrowDown');
  await expect(popover.locator('.is-kb')).toContainText(finalName);
  await page.keyboard.press('ArrowUp');
  await expect(popover.locator('.is-kb')).toContainText('Scratches');
  await page.keyboard.press('Enter');
  await expect(popover).toBeHidden();
  await expect(switcher).toContainText('Scratches');
  await expect(switcher).toBeFocused();

  // Switch back to First Keyboard Project via keyboard.
  await page.keyboard.press('Enter');
  await expect(popoverSearch).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(popover.locator('.is-kb')).toContainText(finalName);
  await page.keyboard.press('Enter');
  await expect(popover).toBeHidden();
  await expect(switcher).toContainText(finalName);
  await expect(switcher).toBeFocused();

  // 6. Back / return flows:
  //    (a) IDE -> Security -> Back to IDE via keyboard only.
  const securityBtn = page.getByRole('button', { name: 'Security', exact: true });
  await securityBtn.focus();
  await expect(securityBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/ide\/security$/);
  const backToIdeBtn = page.getByRole('button', { name: 'Back to IDE' }).first();
  await expect(backToIdeBtn).toBeVisible();
  await expect(backToIdeBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/ide$/);
  await expect(switcher).toContainText(finalName);

  //    (b) Return to Help IDE guide and jump back to IDE via keyboard.
  await page.goBack();
  await expect(page).toHaveURL(/#\/ide\/security$/);
  await page.goBack();
  await expect(page).toHaveURL(/#\/ide$/);
  await page.goBack();
  await expect(page).toHaveURL(/#\/walkthroughs\/ide$/);
  await expect(guide).toHaveAttribute('data-guide-id', 'ide');
  await openIdeBtn.focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/ide$/);
  await expect(switcher).toContainText(finalName);

  await expectNoHorizontalOverflow(page);
  expect(fx.unexpectedWrites, fx.unexpectedWrites.join('\n')).toEqual([]);
  expect(fx.pageErrors, fx.pageErrors.join('\n')).toEqual([]);
});

test('F7: New IDE project modal traps Shift+Tab, backs out via Cancel button, and creates a hidden subfolder project under All folders', async ({
  page,
  browserName,
}, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop browsers only');
  const fx = await mountFirstProjectFixture(page);

  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toContainText('Scratches', { timeout: 30_000 });
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });

  await switcher.focus();
  await page.keyboard.press('Enter');
  const newProjectBtn = page.getByTestId('ide-popover-top-new-project');
  await tabUntilFocused(page, newProjectBtn, browserName);
  await page.keyboard.press('Enter');

  const modal = page.getByRole('dialog', { name: 'New IDE project' });
  const nameInput = modal.getByLabel('Project name', { exact: true });
  const closeBtn = modal.getByRole('button', { name: 'Close', exact: true });
  const cancelBtn = modal.getByRole('button', { name: 'Cancel', exact: true });
  const pathInput = modal.getByLabel('Project folder or parent directory', { exact: true });
  const allFoldersCheckbox = modal.getByRole('checkbox', { name: /All folders/ });
  const confirmBtn = modal.getByTestId('ide-bulk-confirm-btn');

  await expect(modal).toBeVisible();
  await expect(nameInput).toBeFocused();

  // Reverse-tab wraps cleanly inside the modal from Project name -> Close -> Cancel without escaping to background page.
  await tabUntilFocused(page, closeBtn, browserName, { reverse: true });
  await tabUntilFocused(page, cancelBtn, browserName, { reverse: true });
  await expect(cancelBtn).toBeFocused();

  // Activate Cancel button via keyboard Enter: zero writes and clean focus restoration.
  await page.keyboard.press('Enter');
  await expect(modal).toBeHidden();
  await expect(switcher).toBeFocused();
  await expect(switcher).toContainText('Scratches');
  expect(fx.projectCreates).toHaveLength(0);

  // Reopen via keyboard and select the hidden subfolder `.hidden-service` via All folders + filter.
  await page.keyboard.press('Enter');
  await tabUntilFocused(page, newProjectBtn, browserName);
  await page.keyboard.press('Enter');
  await expect(nameInput).toBeFocused();

  // Leave Project name empty so it defaults to the selected folder basename (`.hidden-service`).
  await tabUntilFocused(page, pathInput, browserName);
  await clearAndType(page, browserName, APP_ROOT);
  await page.keyboard.press('Enter');
  await expect(modal.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();

  await tabUntilFocused(page, allFoldersCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(allFoldersCheckbox).toBeChecked();

  const filterInput = modal.getByTestId('ide-bulk-repo-filter');
  await expect(filterInput).toBeVisible();
  await tabUntilFocused(page, filterInput, browserName);
  await page.keyboard.type('hidden-service');

  const hiddenRow = modal.getByTestId('ide-bulk-repo-row').filter({ hasText: '.hidden-service' });
  await expect(hiddenRow).toHaveCount(1);
  const hiddenCheckbox = hiddenRow.getByRole('checkbox');
  await tabUntilFocused(page, hiddenCheckbox, browserName);
  await page.keyboard.press('Space');
  await expect(hiddenCheckbox).toBeChecked();
  await expect(confirmBtn).toBeEnabled();
  await expect(confirmBtn).toContainText('Create project (1)');

  // Verify compact/narrow layout keeps modal inside viewport with zero horizontal overflow.
  await page.setViewportSize({ width: 760, height: 720 });
  await expectFullyInViewport(page, modal, 'compact New IDE project modal');
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'first-project-hidden-subfolder-compact');
  await page.setViewportSize({ width: 1280, height: 800 });

  await tabUntilFocused(page, confirmBtn, browserName);
  await page.keyboard.press('Enter');

  await expect(modal).toBeHidden();
  expect(fx.projectCreates).toHaveLength(1);
  expect(fx.projectCreates[0]).toMatchObject({
    name: '.hidden-service',
    primary_root: HIDDEN_CHILD,
    folders: [HIDDEN_CHILD],
  });
  await expect(switcher).toContainText('.hidden-service');
  const projectTree = page.getByTestId('ide-project-tree');
  const rootItem = projectTree.getByRole('treeitem').first();
  await expect(rootItem).toContainText('.hidden-service');
  await rootItem.focus();
  await expect(rootItem).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(projectTree).toContainText('service.txt');

  await expectNoHorizontalOverflow(page);
  expect(fx.unexpectedWrites, fx.unexpectedWrites.join('\n')).toEqual([]);
  expect(fx.pageErrors, fx.pageErrors.join('\n')).toEqual([]);
});
