import { test, expect } from '@playwright/test';
import { chain, createWorkflow, node, wfApi, type WfApi } from './workflowsFixture';
import { saveEditor, selectStep } from './workflowsUi';

// Write SQL (C-509/C-512): the inspector names the connection and its
// environment before a person allows unattended writes; who and when are
// saved on the step and shown on the card. The fixture connection is never
// contacted — nothing runs.

let api: WfApi;
let conn: string;
const desktop = (name: string) => name === 'desktop-browser';
const phone = (name: string) => /phone|iphone/.test(name);
test.beforeAll(async ({}, info) => {
  if (!desktop(info.project.name) && !phone(info.project.name)) return;
  api = await wfApi('E2E Write SQL');
  conn = (await api.post<{ id: string }>(`/workspaces/${api.ws}/connections`, {
    name: 'Shop dev', kind: 'mysql', params: { host: 'example.invalid', user: 'fixture', database: 'shop' }, secret: null, environment: 'dev', read_only: false,
  })).id;
});
test.afterAll(async () => {
  await api?.ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(!desktop(info.project.name) && !phone(info.project.name), 'not this project');
  await page.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, api.ws);
});

const writeStep = () => node('w', 'db_execute', 'Archive orders', { connection_id: conn, statement: 'UPDATE orders SET archived = 1 WHERE id = :id', binds: { id: 7 } });

test('desktop: allow unattended writes after naming the connection, saved on the step', async ({ page }, info) => {
  test.skip(!desktop(info.project.name), 'desktop only');
  const wf = await createWorkflow(api, 'E2E Write SQL desktop', chain(writeStep()));
  await page.goto(`/#/workflows/${wf}`);
  await selectStep(page, 'w');
  const inspector = page.getByTestId('wf-inspector');
  await expect(inspector.getByLabel('Write statement')).toHaveValue(/UPDATE orders/);
  await inspector.getByRole('button', { name: 'Allow unattended writes…' }).click();
  const confirm = inspector.getByRole('group', { name: 'Allow unattended writes' });
  await expect(confirm).toContainText('Shop dev');
  await page.screenshot({ path: test.info().outputPath('write-sql-confirm.png') });
  await confirm.getByRole('button', { name: 'Allow writes' }).click();
  await expect(inspector).toContainText('Writes allowed by');
  const saved = page.waitForRequest((r) => r.method() === 'PATCH' && r.url().endsWith(`/workflows/${wf}`));
  await saveEditor(page);
  const params = (await saved).postDataJSON().graph.nodes.find((n: { id: string }) => n.id === 'w').params;
  expect(params.allow_write).toEqual({ by: expect.any(String), at: expect.any(String) });
  await expect(page.getByTestId('wf-node').filter({ hasText: 'Archive orders' })).toContainText('writes allowed');
});
