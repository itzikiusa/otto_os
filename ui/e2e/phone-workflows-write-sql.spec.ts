import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { chain, createWorkflow, node, wfApi, type WfApi } from './workflowsFixture';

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

test('phone: the step sheet shows the Write SQL form without overflow', async ({ page }, info) => {
  test.skip(!phone(info.project.name), 'phone only');
  const wf = await createWorkflow(api, 'E2E Write SQL phone', chain(writeStep()));
  await page.goto(`/#/workflows/${wf}`);
  const outline = page.getByTestId('wf-phone-outline');
  await expect(outline).toBeVisible({ timeout: 20_000 });
  await outline.getByRole('button', { name: /Archive orders/ }).tap();
  const sheet = page.getByTestId('wf-step-sheet');
  await expect(sheet.getByRole('button', { name: 'Allow unattended writes…' })).toBeVisible();
  await expectFullyInViewport(page, page.getByRole('dialog', { name: 'Archive orders' }));
  await page.screenshot({ path: test.info().outputPath('write-sql-phone.png') });
  await expectNoHorizontalOverflow(page);
});
