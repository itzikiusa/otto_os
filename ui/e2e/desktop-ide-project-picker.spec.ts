import { test, expect } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

for (const [mode, scenario] of [
  ['scan', 'search all pages of a directory with over 1,024 folders'],
  ['direct', 'create a project directly from an empty folder'],
  ['fallback', 'use All folders after a scan error and detect languages in the project'],
]) {
  test(scenario, async ({ page }, info) => {
    const direct = mode === 'direct';
    const fallback = mode === 'fallback';
    test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
    test.setTimeout(90_000);
    const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-')));
    const name = direct ? 'Plain folder' : fallback ? '.utilities' : 'go_utilities';
    const root = join(parent, name);
    const extra = fallback ? ['worker', 'frontend', 'library'] : [];
    const manifests = ['pyproject.toml', 'package.json', 'Cargo.toml'];
    try {
      mkdirSync(root);
      for (const [i, dir] of extra.entries()) {
        mkdirSync(join(parent, dir));
        writeFileSync(join(parent, dir, manifests[i]), '');
      }
      if (!direct) {
        for (let i = 0; i < 1030; i++) mkdirSync(join(parent, 'dir-' + i));
        writeFileSync(join(root, 'go.mod'), 'module example.com/utilities\n');
      }
      await page.addInitScript((scheme) => localStorage.setItem('otto_scheme', scheme), direct ? 'light' : 'dark');
      const offsets: number[] = [];
      if (fallback) await page.route('**/ide/fs/tree?*', route => {
        const url = new URL(route.request().url());
        if (url.searchParams.get('root') !== parent) return route.continue();
        offsets.push(Number(url.searchParams.get('offset')));
        url.searchParams.set('limit', '256');
        return route.continue({ url: url.href });
      });
      if (fallback) await page.route('**/ide/projects/scan-repos', route =>
        route.fulfill({ status: 500, json: { message: 'Project discovery unavailable' } }));
      await page.goto('/#/ide');
      await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 30_000 });
      const switcher = page.getByTestId('ide-target-switcher');
      // Home or another spec may already have selected a workspace in this daemon.
      // The picker must work from any active project.
      await expect(switcher).toBeEnabled({ timeout: 30_000 });
      await switcher.click();
      await page.getByTestId('ide-popover-top-new-project').click();
      const path = page.getByTestId('ide-bulk-parent-input');
      await path.fill(direct ? root : parent);
      await path.press('Enter');
      const confirm = page.getByTestId('ide-bulk-confirm-btn');
      await expect(confirm).toBeDisabled();
      if (direct) {
        const current = page.getByTestId('ide-bulk-current-folder');
        await current.focus();
        await current.press('Space');
        await expect(current).toBeChecked();
      } else if (fallback) {
        await expect(page.getByTestId('ide-bulk-repo-list').getByRole('button', { name: 'Retry' })).toBeVisible();
        await page.getByRole('checkbox', { name: /All folders/ }).check();
        await expect(page.getByTestId('ide-bulk-select-visible')).toContainText('1034');
        expect(offsets).toEqual([0, 256, 512, 768, 1024]);
        await page.getByTestId('ide-bulk-repo-filter').fill(name);
        const row = page.getByTestId('ide-bulk-repo-row').filter({ hasText: name });
        await row.getByRole('checkbox').check();
        await expect(row).not.toContainText('Go');
        for (const dir of extra) {
          await page.getByTestId('ide-bulk-repo-filter').fill(dir);
          await page.getByTestId('ide-bulk-repo-row').filter({ hasText: dir }).getByRole('checkbox').check();
        }
      } else {
        await expect(page.getByTestId('ide-bulk-select-visible')).toContainText('1031');
        await expect(page.getByTestId('ide-bulk-repo-row')).toHaveCount(200);
        await page.getByTestId('ide-bulk-repo-filter').fill('utilities');
        const row = page.getByTestId('ide-bulk-repo-row').filter({ hasText: name });
        await expect(row).toContainText('Go');
        await row.getByRole('checkbox').check();
      }
      await expect(confirm).toBeEnabled();
      await expectNoHorizontalOverflow(page);
      await info.attach('picker', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
      if (fallback) await page.getByTestId('ide-bulk-project-name').fill(name);
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator('.shell')).toHaveClass(/mobile/);
      await expectNoHorizontalOverflow(page);
      await expect(confirm).toBeInViewport();
      await expect(confirm).toBeEnabled();
      await info.attach('phone', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
      await page.setViewportSize({ width: 1280, height: 800 });
      await expect(page.locator('.shell')).not.toHaveClass(/mobile/);
      await expect(confirm).toBeEnabled();
      if (fallback) {
        await expect(page.getByTestId('ide-bulk-project-name')).toHaveValue(name);
        await expect(page.getByRole('checkbox', { name: /All folders/ })).toBeChecked();
        await expect(page.getByTestId('ide-bulk-repo-filter')).toHaveValue(extra[extra.length - 1]);
      }
      const saved = page.waitForRequest(r => r.method() === 'POST' && r.url().endsWith('/ide/projects'));
      await confirm.click();
      expect((await saved).postDataJSON()).toMatchObject({ name, primary_root: root, folders: [root, ...extra.map(dir => join(parent, dir))] });
      await expect(page.getByTestId('ide-bulk-repo-modal')).toBeHidden();
      await expect(switcher).toContainText(name);
      await expect(page.getByRole('button', { name: 'Security', exact: true })).toBeVisible();
      await page.reload();
      await expect(switcher).toContainText(name, { timeout: 20_000 });
      if (direct || fallback) {
        await page.keyboard.press('Meta+,');
        await page.getByTestId('ide-settings-nav-project.modules').click({ timeout: 10_000 });
        const modules = page.getByTestId('ide-settings-modules-list');
        if (direct) {
          const row = modules.getByTestId('ide-module-row').filter({ hasText: name });
          await expect(row).toContainText('No recognized manifest');
          const sdk = row.getByRole('combobox');
          const currentSdk = await sdk.inputValue();
          writeFileSync(join(root, 'go.mod'), 'module example.com/added\n');
          writeFileSync(join(root, 'package.json'), JSON.stringify({ dependencies: { '@angular/core': '*' } }));
          mkdirSync(join(root, 'service'));
          writeFileSync(join(root, 'service', 'pom.xml'), '<project />');
          const refresh = page.getByRole('button', { name: 'Refresh languages' });
          await refresh.focus();
          await refresh.press('Enter');
          await expect(row.getByText('Go', { exact: true })).toBeVisible();
          await expect(row.getByText('Angular', { exact: true })).toBeVisible();
          await row.getByRole('button', { name: 'Check submodules' }).press('Space');
          await expect(row).toContainText('service · Java');
          writeFileSync(join(root, 'package.json'), JSON.stringify({ devDependencies: { svelte: '*' } }));
          await refresh.click();
          await expect(row.getByText('Svelte', { exact: true })).toBeVisible();
          await expect(row).not.toContainText('Angular');
          await expect(sdk).toHaveValue(currentSdk);
        } else {
          for (const [i, lang] of ['Go', 'Python', 'TS / Node', 'Rust'].entries()) {
            const row = modules.getByTestId('ide-module-row').filter({ hasText: [name, ...extra][i] });
            await expect(row.getByText(lang, { exact: true })).toBeVisible();
          }
        }
        await expectNoHorizontalOverflow(page);
        await info.attach('languages', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
        await page.setViewportSize({ width: 390, height: 844 });
        await expect(page.locator('.shell')).toHaveClass(/mobile/);
        await expect(modules).toBeVisible();
        await modules.getByTestId('ide-module-row').first().scrollIntoViewIfNeeded();
        await expect(modules.getByText('Go', { exact: true })).toBeInViewport();
        await expectNoHorizontalOverflow(page);
        await info.attach('languages-phone', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
      }
    } finally {
      rmSync(parent, { recursive: true, force: true });
    }
  });
}

test('a path selected for replacement survives the initial scan resolving an alias', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/ide/projects/scan-repos', async route => {
    const { parent_path } = route.request().postDataJSON();
    await gate;
    await route.fulfill({ json: { parent_path: parent_path === '/replacement' ? '/real/replacement' : '/canonical', repos: [] } });
  });
  await page.goto('/#/ide');
  await page.getByTestId('ide-target-switcher').click({ timeout: 30_000 });
  await page.getByTestId('ide-popover-top-new-project').click();
  const input = page.getByTestId('ide-bulk-parent-input');
  try {
    await input.selectText();
  } finally {
    release();
  }
  const folder = page.getByTestId('ide-bulk-current-folder');
  await expect(folder).toBeVisible();
  await expect(input).toBeFocused();
  await page.keyboard.insertText('/replacement');
  await expect(input).toHaveValue('/replacement');
  await input.press('Enter');
  await expect(folder).toBeVisible();
  await expect(input).toHaveValue('/replacement');
  await input.press('Tab');
  await expect(input).toHaveValue('/real/replacement');
});

test('the picker survives empty pages, interruption and denied folders', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
  const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-race-')));
  const child = join(parent, 'manual');
  mkdirSync(child);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const offsets: number[] = [];
  try {
    await page.route('**/ide/projects/scan-repos', async route => {
      const { parent_path, offset = 0 } = route.request().postDataJSON();
      if (parent_path === child) return route.fulfill({ status: 403, json: { message: 'Access denied' } });
      if (parent_path !== parent) return route.fulfill({ json: { parent_path, repos: [] } });
      offsets.push(offset);
      if (offset === 1024) await gate;
      const repos = offset === 1024 ? [] : [{
        name: offset ? 'later' : 'manual', path: offset ? join(parent, 'later') : child, kind: 'folder',
      }];
      return route.fulfill({ json: { parent_path, repos, next_offset: offset < 2048 ? offset + 1024 : undefined } });
    });
    await page.goto('/#/ide');
    await page.getByTestId('ide-target-switcher').click({ timeout: 30_000 });
    await page.getByTestId('ide-popover-top-new-project').click();
    const path = page.getByTestId('ide-bulk-parent-input');
    await path.fill(parent);
    await path.press('Enter');
    const all = page.getByTestId('ide-bulk-select-visible');
    await expect(all).toContainText('Loading more folders');
    await expect(all).toBeDisabled();
    await expect(page.getByTestId('ide-bulk-repo-row')).toContainText('manual');
    await expect.poll(() => offsets.length).toBe(2);
    await path.fill(child);
    await path.press('Enter');
    const list = page.getByTestId('ide-bulk-repo-list');
    await expect(list.getByRole('button', { name: 'Retry' })).toBeVisible();
    release();
    await expect(path).toHaveValue(child);
    await expect(page.getByTestId('ide-bulk-current-folder')).toHaveCount(0);
    await expect(page.getByTestId('ide-bulk-confirm-btn')).toBeDisabled();
    await path.fill(parent);
    await path.press('Enter');
    await expect(all).toContainText('2');
    await expect(page.getByTestId('ide-bulk-repo-row')).toHaveCount(2);
    expect(offsets).toEqual([0, 1024, 0, 1024, 2048]);
    await page.getByTestId('ide-bulk-repo-modal').getByRole('checkbox', { name: 'manual' }).check();
    await page.getByRole('button', { name: 'Scan', exact: true }).click();
    await expect(all).toContainText('2');
    await expect(list.getByRole('checkbox', { name: 'manual' })).toBeChecked();
    await page.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(page.getByTestId('ide-bulk-repo-modal')).toBeHidden();
    await page.getByTestId('ide-target-switcher').click();
    await page.getByTestId('ide-popover-top-new-project').click();
    await expect(page.getByTestId('ide-bulk-confirm-btn')).toBeDisabled();
    await expect(path).not.toHaveValue(parent);
  } finally {
    release();
    rmSync(parent, { recursive: true, force: true });
  }
});

test('retry a denied attachment in a named project and inspect it with an older daemon', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
  test.setTimeout(60_000);
  const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-picker-attach-')));
  const root = join(parent, 'primary');
  const child = join(parent, 'worker');
  try {
    mkdirSync(root);
    mkdirSync(child);
    writeFileSync(join(child, 'svelte.config.mjs'), '');
    await page.goto('/#/ide');
    const switcher = page.getByTestId('ide-target-switcher');
    await switcher.click({ timeout: 30_000 });
    await page.getByTestId('ide-popover-top-new-project').click();
    const path = page.getByTestId('ide-bulk-parent-input');
    const save = page.getByTestId('ide-bulk-confirm-btn');
    const modal = page.getByTestId('ide-bulk-repo-modal');
    await path.fill(root);
    await path.press('Enter');
    await page.getByTestId('ide-bulk-current-folder').check();
    await save.click();
    await expect(modal).toBeHidden();
    await expect(switcher).toContainText('primary');
    await switcher.click();
    await page.getByTestId('ide-switcher-bulk-attach').click();
    // Attach automatically discovers siblings. A focused path may still show
    // the macOS /var alias until blur, so check the real folder before tabbing.
    const row = page.getByTestId('ide-bulk-repo-row').filter({ hasText: 'worker' });
    await expect(row).toContainText('Svelte');
    expect(realpathSync(await path.inputValue())).toBe(parent);
    await path.press('Tab');
    await expect(path).toHaveValue(parent);
    await row.getByRole('checkbox').check();
    await page.route('**/ide/projects/folders/bulk', route =>
      route.fulfill({ status: 403, json: { message: 'Access denied' } }), { times: 1 });
    await save.click();
    await expect(modal).toContainText('Couldn’t finish attaching folders');
    await expect(row.getByRole('checkbox')).toBeChecked();
    await save.click();
    await expect(modal).toBeHidden();
    await page.reload();
    await expect(switcher).toContainText('primary');
    await page.route('**/ide/projects/modules/languages', route =>
      route.fulfill({ status: 405, json: { message: 'Unavailable' } }));
    await page.keyboard.press('Meta+,');
    await page.getByTestId('ide-settings-nav-project.modules').click();
    const worker = page.getByTestId('ide-module-row').filter({ hasText: 'worker' });
    await expect(worker.getByText('Svelte', { exact: true })).toBeVisible();
    await page.route('**/ide/projects/modules/languages', route =>
      route.fulfill({ status: 403, json: { message: 'Access denied' } }));
    await page.getByRole('button', { name: 'Refresh languages' }).click();
    await expect(worker.getByRole('button', { name: 'Retry' })).toBeVisible();
    await expect(worker).not.toContainText('Svelte');
    await page.unroute('**/ide/projects/modules/languages');
    await worker.getByRole('button', { name: 'Retry' }).click();
    await expect(worker.getByText('Svelte', { exact: true })).toBeVisible();
  } finally {
    rmSync(parent, { recursive: true, force: true });
  }
});

test('local module languages follow each manifest through changes without resetting a chosen SDK', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop project picker');
  test.setTimeout(75_000);
  const parent = realpathSync(mkdtempSync(join(tmpdir(), 'otto-module-matrix-')));
  const long = 'library_' + 'internal_'.repeat(10) + 'tools';
  const fixtures: [string, Record<string, string>, string[]][] = [
    ['sample_utilities', { 'go.mod': 'module example.com/sample_utilities\n' }, ['Go']],
    ['angular-client', { 'package.json': '{"dependencies":{"@angular/core":"*"}}' }, ['Angular']],
    ['backend', { 'pom.xml': '<project/>', 'orders/pom.xml': '<project/>', 'billing/build.gradle': '',
      'notes/nested/pom.xml': '<project/>' }, ['Java']],
    ['kit', { 'package.json': '{"devDependencies":{"@sveltejs/kit":"*"}}' }, ['Svelte']],
    [long, { 'Cargo.toml': '[package]\nname = "library"\nversion = "0.1.0"\n' }, ['Rust']],
    ['mixed service', { 'go.work': 'go 1.21\n', 'requirements.txt': '', 'Cargo.toml': '[workspace]\n' }, ['Go', 'Rust', 'Python']],
    ['new project', { 'README.md': 'No manifest yet' }, []],
    ['python-tools', { 'pyproject.toml': '[project]\nname = "tools"\n' }, ['Python']],
  ];
  const manual = join(parent, 'sample_utilities', 'chosen-sdk');
  try {
    for (const [name, files] of fixtures) {
      for (const [relative, content] of Object.entries(files)) {
        const path = join(parent, name, relative);
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, content);
      }
    }
    // Supply an explicit choice regardless of which SDKs the runner has.
    // Discovery, module profiles, project storage and folder reads stay real.
    mkdirSync(manual);
    await page.route('**/ide/toolchains?*', route => route.fulfill({ json: {
      ecosystems: [], jobs: [], detected: [{ ecosystem: 'go', path: manual, label: 'Chosen Go SDK', version: '1.21' }],
    } }));
    await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
    await page.addInitScript(() => localStorage.setItem('otto_scheme', 'auto'));
    await page.goto('/#/ide');
    const switcher = page.getByTestId('ide-target-switcher');
    await switcher.click({ timeout: 30_000 });
    await page.getByTestId('ide-popover-top-new-project').click();
    const input = page.getByTestId('ide-bulk-parent-input');
    await input.fill(parent);
    await input.press('Enter');
    const dirs = page.getByTestId('ide-bulk-repo-row');
    await expect(dirs).toHaveCount(fixtures.length);
    for (const [name, , expected] of fixtures) {
      const dir = dirs.filter({ has: page.getByText(name, { exact: true }) });
      await expect(dir.locator('.bulk-badges .badge-label')).toHaveText(expected.map(label => label === 'Java' ? 'Maven/Gradle' : label));
    }
    await dirs.filter({ hasText: 'sample_utilities' }).getByRole('checkbox').check();
    await page.getByTestId('ide-bulk-select-visible').click();
    await page.getByTestId('ide-bulk-project-name').fill('Local modules');
    await page.getByTestId('ide-bulk-confirm-btn').click();
    await expect(page.getByTestId('ide-bulk-repo-modal')).toBeHidden();
    await expect(switcher).toContainText('Local modules');
    const notice = page.locator('.toast').filter({ hasText: 'Created project' });
    if (await notice.isVisible()) await notice.getByLabel('Dismiss', { exact: true }).click();
    await page.keyboard.press('Meta+,');
    await page.getByTestId('ide-settings-nav-project.modules').click();
    const modules = page.getByTestId('ide-settings-modules-list');
    const rows = modules.getByTestId('ide-module-row');
    const row = (name: string) => rows.filter({ has: page.getByText(name, { exact: true }) });
    const verify = async (name: string, labels: string[]) => {
      const current = row(name);
      await current.scrollIntoViewIfNeeded();
      // macOS can render /private/var as its shorter /var alias.
      expect(realpathSync(await current.locator('.mod-path').innerText())).toBe(join(parent, name));
      const languages = current.getByTestId('ide-module-languages');
      if (!labels.length) await expect(languages).toContainText('No recognized manifest');
      await expect(languages.locator('.badge-label')).toHaveText(labels);
      expect(await current.evaluate(el => {
        const title = el.querySelector('.mod-name')!.getBoundingClientRect();
        const copy = el.querySelector('.mod-copy')!.getBoundingClientRect();
        return el.scrollWidth <= el.clientWidth + 1 && title.left >= copy.left - 1 && title.right <= copy.right + 1;
      }), name).toBe(true);
    };
    await expect(rows).toHaveCount(fixtures.length);
    const sdk = row('sample_utilities').getByRole('combobox');
    await sdk.selectOption(manual);
    await expect(sdk).toHaveValue(manual);
    for (const [name, , expected] of fixtures) await verify(name, expected);
    await info.attach('matrix-empty', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
    await row('backend').getByRole('button', { name: 'Check submodules' }).press('Space');
    await expect(row('backend').getByRole('listitem')).toHaveText(['billing · Java', 'orders · Java']);
    // Returning to the top starts a new visibility check for these rows.
    await verify('sample_utilities', ['Go']);
    await verify('angular-client', ['Angular']);
    await expect(sdk).toBeInViewport();
    await info.attach('matrix-light', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
    rmSync(join(parent, 'sample_utilities', 'go.mod'));
    writeFileSync(join(parent, 'new project', 'go.mod'), 'module example.com/added\n');
    writeFileSync(join(parent, 'angular-client', 'package.json'), '{"dependencies":{"svelte":"*"}}');
    const refresh = page.getByRole('button', { name: 'Refresh languages' });
    await refresh.press('Enter');
    await verify('sample_utilities', []);
    await verify('angular-client', ['Svelte']);
    await verify('new project', ['Go']);
    await verify('mixed service', ['Go', 'Rust', 'Python']);
    await expect(sdk).toHaveValue(manual);
    await expect(rows).toHaveCount(fixtures.length);
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await info.attach('matrix-dark', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
    await verify('sample_utilities', []);
    await verify('angular-client', ['Svelte']);
    await expect(sdk).toBeInViewport();
    await info.attach('matrix-updated', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator('.shell')).toHaveClass(/mobile/);
    await verify(long, ['Rust']);
    await expectNoHorizontalOverflow(page);
    await info.attach('matrix-phone', { body: await page.screenshot({ animations: 'disabled' }), contentType: 'image/png' });
    await expect(sdk).toHaveValue(manual);
  } finally {
    rmSync(parent, { recursive: true, force: true });
  }
});
