import { test, expect, type Page } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

async function saved(page: Page, permission = 'admin', selected = 'jk-one', many = false) {
  const user = { id: 'fixture', display_name: 'Example', username: 'fixture', is_root: false };
  const connection = (id: string, name: string) => ({
    id, name, url: 'https://' + id + '.example.invalid/', username: 'ci', environment: 'dev', allow_private: false,
  });
  const github = (id: string, name: string) => ({
    id, name, account_id: 'removed', account_missing: true, account_label: 'Removed', account_login: 'old',
    repos: ['example/' + id], prod_pattern: 'release',
  });
  const lists: Record<string, { id: string; name: string }[]> = {
    '/jenkins/controllers': [connection('jk-one', 'Main'), connection('jk-two', 'Build'), connection('jk-alt', 'Build')],
    '/argocd/connections': [connection('argo-one', 'Sandbox'), connection('argo-two', 'Deploy')],
    '/gha/connections': [github('gh-one', 'Library'), github('gh-two', 'Tools')],
  };
  if (!selected) for (const list of Object.values(lists)) list.length = 0;
  if (many) for (let i = 0; i < 30; i++) lists['/jenkins/controllers'].push(connection('jk-' + i, 'Integration ' + i));
  const writes: { method: string; path: string; body: unknown }[] = [];
  await taskTheme(page);
  await page.addInitScript(id => {
    if (id) localStorage.setItem('otto.lastSelection.ci.connection', id);
    localStorage.setItem('otto_bar_pref', 'hidden');
  }, selected);
  await page.routeWebSocket(/\/ws\/events/, () => {});
  await page.route('https://**', route => route.abort());
  await page.route('**/api/v1/auth/me', route => route.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', route => route.fulfill({ json: { capabilities: { ci: permission } } }));
  await page.route('**/api/v1/git/accounts**', route => route.fulfill({
    json: selected ? [{ id: 'current', label: 'Example', username: 'person', provider: 'github' }] : [],
  }));
  await page.route(/\/api\/v1\/(jenkins|argocd|gha)\//, route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.slice('/api/v1'.length);
    const method = request.method();
    if (method !== 'GET') writes.push({ method, path, body: request.postData() ? request.postDataJSON() : null });
    if (method === 'GET' && lists[path]) return route.fulfill({ json: lists[path] });
    if (method === 'PATCH') {
      const id = path.split('/').pop()!;
      const row = lists[path.slice(0, path.lastIndexOf('/'))]?.find(c => c.id === id);
      if (row) return route.fulfill({ json: Object.assign(row, request.postDataJSON(), { account_missing: false }) });
    }
    if (path.endsWith('/test')) return route.fulfill({ json: { ok: false, latency_ms: 0, message: 'Example offline' } });
    if (path.endsWith('/pins')) return route.fulfill({ json: [] });
    return route.fulfill({ status: 503, json: { error: 'Example offline' } });
  });
  await page.goto('/#/ci');
  return writes;
}

const editMenu = (page: Page) => page.getByRole('menuitem', { name: 'Edit connection…', exact: true });
const more = (page: Page) => page.getByRole('button', { name: 'More actions' });
const editor = (page: Page) => page.getByRole('dialog', { name: 'Edit connection', exact: true });

for (const [provider, id, target, base] of [
  ['Jenkins', 'jk-two', 'jk-two', '/jenkins/controllers'],
  ['Argo CD', 'argo-two', 'Deploy', '/argocd/connections'],
]) {
  test('edit a non-active ' + provider + ' entry by ID without switching the failing console', async ({ page, browserName }) => {
    const writes = await saved(page);
    const current = page.getByTestId('jk-controller');
    await page.getByTestId('jenkins-console').getByRole('button', { name: 'Edit connection…' }).click();
    await expect(editor(page).getByLabel('Name', { exact: true })).toHaveValue('Main');
    await page.keyboard.press('Escape');
    await expect(editor(page)).toBeHidden();
    await current.press('Enter');
    await editMenu(page).press('Enter');
    const dialog = editor(page);
    const filter = dialog.getByRole('searchbox');
    await expect(filter).toBeFocused();
    await filter.fill('no such connection');
    await expect(dialog).toContainText('No matching connections');
    await filter.fill(target);
    await filter.press(browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab');
    await expect(dialog.getByRole('button', { name: new RegExp(target) })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(dialog.getByTestId('ci-provider')).toContainText(provider);
    await expect(dialog.getByLabel('URL')).toHaveValue('https://' + id + '.example.invalid/');
    await dialog.getByLabel('Name', { exact: true }).fill('New name');
    expect(writes).toEqual([]);
    await taskEvidence(page, id);
    await dialog.getByRole('button', { name: 'Save & test' }).click();
    await expect.poll(() => writes.map(({ method, path }) => method + ' ' + path)).toEqual([
      'PATCH ' + base + '/' + id, 'POST ' + base + '/' + id + '/test',
    ]);
    expect(writes[0].body).toMatchObject({ name: 'New name' });
    expect(writes[0].body).not.toHaveProperty('token');
    await expect(current).toContainText('Main');
  });
}

test('phone connection menu reaches a saved GitHub Actions entry in a long mixed list', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  const writes = await saved(page, 'admin', 'jk-one', true);
  const failed = page.getByTestId('jenkins-console');
  const edit = failed.getByRole('button', { name: 'Edit connection…' });
  await expect(edit).toBeVisible();
  expect(await edit.evaluate(el => el.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
  await more(page).click();
  await expect(page.getByRole('menuitem', { name: 'Connection', exact: true })).toBeVisible();
  await expect(editMenu(page)).toBeVisible();
  await taskEvidence(page, 'actions-phone');
  await editMenu(page).click();
  const dialog = editor(page);
  await expectFullyInViewport(page, dialog);
  const list = dialog.getByRole('list', { name: 'Saved connections' });
  expect(await list.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
  await taskEvidence(page, 'connections-phone');
  await list.getByRole('button', { name: /Tools/ }).click();
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Tools');
  await expect(dialog.getByRole('list', { name: 'Chosen repositories' })).toContainText('example/gh-two');
  const save = dialog.getByTestId('gha-save');
  await expect(save).toBeDisabled();
  await dialog.getByLabel('GitHub account', { exact: true }).selectOption('current');
  await expectFullyInViewport(page, dialog);
  await taskEvidence(page, 'github-phone');
  expect(writes).toEqual([]);
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0]).toEqual({ method: 'PATCH', path: '/gha/connections/gh-two', body: {
    account_id: 'current', repos: ['example/gh-two'], prod_pattern: 'release', name: 'Tools',
  } });
});

for (const [provider, id, name] of [
  ['argocd', 'argo-two', 'Deploy'],
  ['gha', 'gh-two', 'Tools'],
]) {
  test('phone ' + provider + ' offers editing without entering the connection submenu', async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 640 });
    const writes = await saved(page, 'admin', id, true);
    await expect(page.getByTestId(provider + '-console')).toBeVisible();
    await more(page).click();
    await expectFullyInViewport(page, editMenu(page));
    await editMenu(page).click();
    const dialog = editor(page);
    await dialog.getByRole('searchbox').fill(name);
    await dialog.getByRole('button', { name: new RegExp(name) }).click();
    await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue(name);
    await expectFullyInViewport(page, dialog);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    expect(writes).toEqual([]);
  });
}

test('a removed account leads directly to its GitHub Actions form without silently choosing a replacement', async ({ page }) => {
  const writes = await saved(page, 'edit', 'gh-two');
  const console = page.getByTestId('gha-console');
  await console.getByRole('button', { name: 'Edit connection…' }).click();
  const dialog = editor(page);
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Tools');
  await expect(dialog.getByLabel('GitHub account', { exact: true })).toHaveValue('');
  await expect(dialog.getByTestId('gha-save')).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(console.getByText('This connection’s GitHub account was removed')).toBeVisible();
  expect(writes).toEqual([]);
});

test('an unavailable remembered selection still permits personal GitHub Actions edits only with CI Edit', async ({ page }) => {
  const writes = await saved(page, 'edit', 'removed');
  await expect(page.getByText('Saved connection unavailable')).toBeVisible();
  await more(page).click();
  await editMenu(page).click();
  const dialog = editor(page);
  const list = dialog.getByRole('list', { name: 'Saved connections' });
  await expect(list.getByRole('button')).toHaveCount(2);
  await expect(list).not.toContainText('Jenkins');
  await expect(list).not.toContainText('Argo CD');
  await list.getByRole('button', { name: /Library/ }).click();
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Library');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(page.getByText('Saved connection unavailable')).toBeVisible();
  expect(writes).toEqual([]);
});

test('a CI viewer retains switching and list access without editing', async ({ page }) => {
  const writes = await saved(page, 'view');
  await expect(page.getByTestId('jenkins-console').getByRole('button', { name: 'Retry' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Edit connection…' })).toHaveCount(0);
  await page.getByTestId('jk-controller').click();
  await expect(page.getByRole('menuitemcheckbox', { name: /Deploy/ })).toBeVisible();
  await expect(editMenu(page)).toHaveCount(0);
  await page.keyboard.press('Escape');
  await more(page).click();
  await page.getByRole('menuitem', { name: 'Connections…', exact: true }).click();
  await expect(page.getByTestId('jenkins-controller-row')).toHaveCount(3);
  await expect(page.getByRole('dialog').getByRole('button', { name: /^(Edit|Remove|Add)/ })).toHaveCount(0);
  expect(writes).toEqual([]);
});

for (const width of [1280, 390]) {
  test('first Add connection restores focus after cancelling a provider form at ' + width, async ({ page }) => {
    await page.setViewportSize({ width, height: 840 });
    const writes = await saved(page, 'admin', '');
    const add = page.getByRole('button', { name: 'Add connection', exact: true });
    await add.press('Enter');
    await page.getByRole('button', { name: 'GitHub Actions', exact: true }).press('Enter');
    const form = page.getByRole('dialog', { name: 'Add GitHub Actions connection' });
    await expect(form.getByRole('button', { name: 'Open Git accounts' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(form).toBeHidden();
    await expect(add).toBeFocused();
    expect(writes).toEqual([]);
    await taskEvidence(page, 'first-connection-return');
  });
}
