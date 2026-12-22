// Synthetic settings only. No filesystem fixture, AWS access or kubectl call.
import { test, expect, type Page } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const original = '/fixture/old/config';
const moved = '/fixture/team with spaces/' + 'integration-'.repeat(5) + 'blue/config';
const base = {
  context_name: 'before', environment: 'staging', default_namespace: 'billing', known_namespaces: ['billing'],
  created_by: 'root', created_at: '', updated_at: '2026-12-12T10:15:30.123456Z', params: {},
  capabilities: { server_version: 'v1.30.2', metrics_server: true, argo_rollouts: false, argocd: false, checked_at: '' },
};
const file = { ...base, id: 'saved', name: 'File cluster', source: 'kubeconfig', kubeconfig_path: original };
const eks = {
  ...base, id: 'linked', name: 'Cloud cluster', source: 'eks', aws_account_id: 'linked-account-11',
  params: { eks_cluster: 'team-blue', eks_region: 'eu-west-1' },
};

async function setup(page: Page, allow = true) {
  const calls = { reads: 0, readsDown: false, failures: 0, writes: [] as unknown[], unexpected: [] as string[] };
  const rows = [
    file, eks, { ...base, id: 'pasted', name: 'Pasted cluster', source: 'imported' },
    { ...eks, id: 'incomplete', name: 'Incomplete link', params: {} },
  ];
  await taskTheme(page);
  await page.route('**/*', route => {
    const host = new URL(route.request().url()).hostname;
    return ['127.0.0.1', 'localhost', '::1', '[::1]'].includes(host) ? route.continue() : route.abort();
  });
  const access = (resource_id: string) => ({
    kind: 'k8s_cluster', resource_id, mode: 'enforced', operations: { configure: { allowed: allow }, manage_access: { allowed: allow } },
  });
  const checked = page.waitForResponse(response => response.url().endsWith('/access/k8s_cluster/capabilities/batch'));
  await page.route('**/api/v1/access/k8s_cluster/**', route => route.fulfill({ json: route.request().method() === 'POST'
    ? route.request().postDataJSON().ids.map(access)
    : access(new URL(route.request().url()).pathname.split('/').at(-2)!) }));
  await page.route(/\/api\/v1\/(?:k8s|aws)(?:\/|$)/, async route => {
    const request = route.request();
    const url = new URL(request.url());
    const op = request.method() + ' ' + url.pathname.slice('/api/v1/'.length) + url.search;
    const fail = () => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'unfiltered provider detail' } });
    if (op === 'GET k8s/status') return route.fulfill({ json: { kubectl: { installed: true }, k9s: { installed: true } } });
    if (op === 'GET k8s/clusters') return route.fulfill({ json: rows });
    if (op === 'GET k8s/discover') {
      calls.reads++;
      // Down until the test says otherwise: right after a boot the client itself
      // repeats a GET that answers 503 (lib/daemonReads.ts), so a failure that
      // lasts one request never reaches the dialog.
      if (calls.readsDown) return fail();
      return route.fulfill({ json: { contexts: [original, moved].map(kubeconfig_path => ({
        name: 'after', kubeconfig_path, cluster: 'blue', user: 'unused provider field',
      })) } });
    }
    if (op === 'PATCH k8s/clusters/saved' || op === 'POST k8s/clusters/linked/refresh-kubeconfig') {
      const body = request.postDataJSON();
      calls.writes.push({ op, body });
      if (calls.failures > 0) { calls.failures--; return fail(); }
      const i = op.startsWith('PATCH') ? 0 : 1;
      rows[i] = { ...rows[i], ...body, capabilities: null };
      return route.fulfill({ json: rows[i] });
    }
    calls.unexpected.push(op);
    return route.fulfill({ status: 403, json: { code: 'forbidden' } });
  });
  await page.goto('/#/kubernetes');
  await checked;
  await expect(page.getByTestId('k8s-cluster-card')).toHaveCount(4, { timeout: 20_000 });
  return calls;
}

const action = (page: Page, name: string) => page.getByRole('button', { name: 'Actions for ' + name, exact: true });
const item = (page: Page) => page.getByRole('menuitem', { name: 'Update kubeconfig…' });
const confirm = (page: Page) => page.getByRole('dialog', { name: 'Update kubeconfig?', exact: true });

async function open(page: Page, name: string) {
  await action(page, name).click();
  await item(page).click();
  const dialog = page.getByRole('dialog', { name: 'Update kubeconfig', exact: true });
  await expectFullyInViewport(page, dialog);
  return dialog;
}

test('kubeconfig file changes review the exact path and context before updating one saved ID', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, file.name);
  const path = dialog.getByRole('textbox', { name: 'File path' });
  const context = dialog.getByRole('textbox', { name: 'Context' });
  const review = dialog.getByRole('button', { name: 'Review changes…' });
  await expect(path).toHaveValue(original);
  await expect(context).toHaveValue('before');
  expect(calls.reads).toBe(0);
  await context.clear();
  await expect(review).toBeDisabled();
  await path.clear();
  await context.fill('manual');
  await expect(review).toBeDisabled();
  await path.fill('/fixture/manual');
  await review.click();
  await expect(confirm(page)).toContainText('/fixture/manual');
  await expect(confirm(page)).toContainText('Context: manual');
  await confirm(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(path).toHaveValue('/fixture/manual');
  expect(calls.writes).toEqual([]);
  calls.readsDown = true;
  await dialog.getByRole('button', { name: 'Find contexts' }).click();
  await expect(dialog).toContainText('Couldn’t load contexts');
  await expect(dialog).not.toContainText('unfiltered provider detail');
  const failed = calls.reads;
  calls.readsDown = false;
  await dialog.getByRole('button', { name: 'Retry' }).click();
  const picker = dialog.getByRole('combobox', { name: 'Discovered contexts' });
  await expect(picker.getByRole('option')).toHaveCount(3);
  await picker.selectOption({ label: 'after · ' + moved });
  await expect(path).toHaveValue(moved);
  await expect(context).toHaveValue('after');
  await expect(dialog).not.toContainText('unused provider field');
  await taskEvidence(page, 'file-context', true);
  await review.click();
  await expect(confirm(page)).toContainText(moved);
  await expect(confirm(page)).toContainText('Context: after');
  await taskEvidence(page, 'review-file', true);
  await confirm(page).getByRole('button', { name: 'Save changes' }).click();
  await expect(dialog).toBeHidden();
  const card = page.getByRole('group', { name: file.name, exact: true });
  await expect(card).toContainText('after');
  await expect(card).toContainText('billing');
  await expect(card).toContainText('not probed yet');
  await expect(page.getByRole('group', { name: eks.name, exact: true })).toContainText('v1.30.2');
  expect(calls.reads).toBe(failed + 1);
  expect(calls.writes).toEqual([{ op: 'PATCH k8s/clusters/saved', body: { expected_updated_at: file.updated_at, kubeconfig_path: moved, context_name: 'after' } }]);
  expect(calls.unexpected).toEqual([]);
});

test('kubeconfig default path is explicit and failure keeps the draft available', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, file.name);
  await dialog.getByRole('checkbox', { name: 'Use default kubeconfig' }).check();
  await dialog.getByRole('textbox', { name: 'Context' }).fill('default-blue');
  calls.failures = 1;
  for (const attempt of [1, 2]) {
    await dialog.getByRole('button', { name: 'Review changes…' }).click();
    await expect(confirm(page)).toContainText('Default kubeconfig');
    await confirm(page).getByRole('button', { name: 'Save changes' }).click();
    if (attempt === 1) {
      await expect(dialog.getByRole('alert')).toContainText('Check the file path and context');
      await expect(dialog).not.toContainText('unfiltered provider detail');
      await expect(dialog.getByRole('textbox', { name: 'Context' })).toHaveValue('default-blue');
    }
  }
  await expect(dialog).toBeHidden();
  expect(calls.writes).toEqual(Array(2).fill({ op: 'PATCH k8s/clusters/saved', body: { expected_updated_at: file.updated_at, kubeconfig_path: '', context_name: 'default-blue' } }));
  expect(calls.unexpected).toEqual([]);
});

test('kubeconfig refresh uses the linked EKS target, never a new import or fallback account', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, eks.name);
  for (const value of ['eu-west-1', 'team-blue', 'linked-account-11']) await expect(dialog).toContainText(value);
  await expect(dialog.getByRole('textbox')).toHaveCount(0);
  await taskEvidence(page, 'eks-refresh', true);
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  expect(calls.writes).toEqual([]);
  await open(page, eks.name);
  const refresh = dialog.getByRole('button', { name: 'Refresh from EKS' });
  calls.failures = 1;
  await refresh.click();
  await expect(dialog.getByRole('alert')).toContainText('Check the linked AWS account');
  await expect(dialog).not.toContainText('unfiltered provider detail');
  await refresh.click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('group', { name: eks.name, exact: true })).toContainText('not probed yet');
  await expect(page.getByTestId('k8s-cluster-card')).toHaveCount(4);
  expect(calls.writes).toEqual(Array(2).fill({ op: 'POST k8s/clusters/linked/refresh-kubeconfig', body: { expected_updated_at: eks.updated_at } }));
  expect(calls.reads).toBe(0);
  expect(calls.unexpected).toEqual([]);
});

test('kubeconfig refresh blocks incomplete EKS metadata and pasted files', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, 'Incomplete link');
  await expect(dialog).toContainText('region is missing');
  await expect(dialog.getByRole('button', { name: 'Refresh from EKS' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await action(page, 'Pasted cluster').click();
  await expect(page.getByRole('menuitem', { name: 'Edit…' })).toBeVisible();
  await expect(item(page)).toHaveCount(0);
  expect(calls).toEqual({ reads: 0, readsDown: false, writes: [], failures: 0, unexpected: [] });
});

test('kubeconfig action stays hidden without configure permission', async ({ page }) => {
  const calls = await setup(page, false);
  for (const name of [file.name, eks.name]) {
    await action(page, name).click();
    await expect(page.getByRole('menuitem', { name: 'Test connection' })).toBeVisible();
    await expect(item(page)).toHaveCount(0);
    await page.keyboard.press('Escape');
  }
  expect(calls).toEqual({ reads: 0, readsDown: false, writes: [], failures: 0, unexpected: [] });
});

test('kubeconfig target change retires pending capabilities without affecting sibling rows', async ({ page }) => {
  const calls = await setup(page);
  let requests = 0;
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/k8s/clusters/linked/capabilities?refresh=true', async route => {
    const old = ++requests === 1;
    if (old) await gate;
    await route.fulfill({ json: { ...base.capabilities, server_version: old ? 'v1.28.1' : 'v1.32.1' } });
  });
  const probe = async () => {
    await action(page, eks.name).click();
    await page.getByRole('menuitem', { name: 'Refresh capabilities' }).click();
  };
  const card = page.getByRole('group', { name: eks.name, exact: true });
  try {
    await probe();
    await expect.poll(() => requests).toBe(1);
    const dialog = await open(page, eks.name);
    await dialog.getByRole('button', { name: 'Refresh from EKS' }).click();
    await expect(card).toContainText('not probed yet');
    await probe();
    await expect(card).toContainText('v1.32.1');
  } finally {
    release();
  }
  await expect(page.getByRole('group', { name: file.name, exact: true })).toContainText('v1.30.2');
  await expect(card).toContainText('v1.32.1');
  expect(requests).toBe(2);
  expect(calls.writes).toEqual([{ op: 'POST k8s/clusters/linked/refresh-kubeconfig', body: { expected_updated_at: eks.updated_at } }]);
  expect(calls.unexpected).toEqual([]);
});

test('kubeconfig menu still opens the saved cluster’s access rules on demand', async ({ page }) => {
  const calls = await setup(page);
  await page.route('**/api/v1/access/k8s_cluster/saved', route => route.fulfill({
    json: { kind: 'k8s_cluster', resource_id: file.id, revision: 0, mode: 'enforced', rules: [] },
  }));
  await page.route('**/api/v1/access/k8s_cluster/saved/subjects', route => route.fulfill({
    json: { users: [], groups: [], roles: [] },
  }));
  await action(page, file.name).click();
  await page.getByRole('menuitem', { name: 'Manage access…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Manage access', exact: true });
  await expect(dialog.getByRole('combobox', { name: 'Access mode' })).toHaveValue('enforced');
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  expect(calls).toEqual({ reads: 0, readsDown: false, writes: [], failures: 0, unexpected: [] });
});

test('kubeconfig file conflict reloads the newer context without replaying the rejected save', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, file.name);
  const context = dialog.getByRole('textbox', { name: 'Context' });
  await context.fill('obsolete');
  let attempts = 0;
  await page.route('**/api/v1/k8s/clusters/saved', route => {
    attempts++;
    expect(route.request().postDataJSON().expected_updated_at).toBe(file.updated_at);
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'unfiltered provider detail' } });
  });
  const latest = { ...file, name: 'Changed file', context_name: 'newer', updated_at: '2026-12-12T11:00:00Z' };
  await page.route('**/api/v1/k8s/clusters', route => route.fulfill({ json: [latest, eks] }));
  const review = dialog.getByRole('button', { name: 'Review changes…' });
  await review.click();
  await confirm(page).getByRole('button', { name: 'Save changes' }).click();
  await expect(dialog.getByRole('alert')).toContainText('This cluster changed');
  await expect(review).toBeDisabled();
  await expect(dialog).not.toContainText('unfiltered provider detail');
  await expect(action(page, latest.name)).toBeVisible();
  await expect(context).toBeDisabled();
  await expect(context).toHaveValue('obsolete');
  const reload = dialog.getByRole('button', { name: 'Load latest settings' });
  await expect(reload).toBeEnabled();
  await taskEvidence(page, 'file-late-edit');
  await reload.click();
  await expect(context).toHaveValue('newer');
  await expect(context).toBeEnabled();
  await expect(review).toBeEnabled();
  expect(attempts).toBe(1);
  expect(calls.unexpected).toEqual([]);
});

test('kubeconfig concurrent EKS edits require reopening the updated target before retry', async ({ page }) => {
  const calls = await setup(page);
  const dialog = await open(page, eks.name);
  const refresh = dialog.getByRole('button', { name: 'Refresh from EKS' });
  let attempts = 0;
  await page.route('**/api/v1/k8s/clusters/linked/refresh-kubeconfig', route => {
    attempts++;
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'unfiltered provider detail' } });
  });
  const latest = { ...eks, name: 'Revised cluster', updated_at: '2026-12-12T11:00:00Z', params: { ...eks.params, eks_cluster: 'team-green' } };
  await page.route('**/api/v1/k8s/clusters', route => route.fulfill({ json: [file, latest] }));
  await refresh.click();
  await expect(dialog.getByRole('alert')).toContainText('This cluster changed');
  await expect(dialog).not.toContainText('unfiltered provider detail');
  await expect(refresh).toBeDisabled();
  await expect(action(page, latest.name)).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  await open(page, latest.name);
  await expect(dialog).toContainText('team-green');
  await expect(dialog).not.toContainText('team-blue');
  await expect(refresh).toBeEnabled();
  expect(attempts).toBe(1);
  expect(calls.unexpected).toEqual([]);
});
