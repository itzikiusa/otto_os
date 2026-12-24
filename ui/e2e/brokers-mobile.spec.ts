import { test, expect, type Page, type APIRequestContext } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// Durable mobile/responsive guard for a Kafka cluster in the Connections
// workbench. Runs on every device project (phones + tablets). Seeds a workspace
// + a Kafka cluster via the API so its row in the list, the cluster bar and the
// view tabs all render — the cluster can't actually CONNECT (no live Kafka in
// CI), so this asserts LAYOUT only: content fits the viewport width, sections
// are scrollable, and the list + view tabs are reachable/usable. Live
// topic/message data is NOT exercised.

let workspaceId = '';
let clusterId = '';
// Clusters are global: a unique name keeps other workers' clusters apart.
const CLUSTER = `mobile-test-kafka-${Math.random().toString(36).slice(2, 8)}`;

async function seedCluster(ctx: APIRequestContext, base: string, wsId: string): Promise<string> {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/brokers/clusters`, {
    data: {
      name: CLUSTER,
      bootstrap_servers: 'broker-1.example.com:9092,broker-2.example.com:9092',
      security_protocol: 'plaintext',
      environment: 'prod',
      read_only: false,
    },
  });
  if (!r.ok()) throw new Error(`seed cluster → ${r.status()} ${await r.text()}`);
  return (await r.json()).id as string;
}

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  clusterId = await seedCluster(ctx, base, workspaceId);
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
});

/** No element inside the page may extend past the viewport's right edge, and the
 *  document must not scroll horizontally. (Internal horizontal scrollers like the
 *  tab strip are exempt: we measure only that the PAGE itself fits.) */
async function assertFitsWidth(page: Page): Promise<void> {
  const r = await page.evaluate(() => {
    const de = document.documentElement;
    return { docScrollW: de.scrollWidth, docClientW: de.clientWidth, vw: window.innerWidth };
  });
  // Document must not be horizontally scrollable (allow 1px rounding).
  expect(r.docScrollW).toBeLessThanOrEqual(r.docClientW + 1);
  expect(r.docClientW).toBeLessThanOrEqual(r.vw + 1);
}

/** The cluster's row in the one connections list. */
const clusterRow = (page: Page) => page.locator(`[data-connection-id="${clusterId}"]`).first();

test('a Kafka cluster fits the viewport and is navigable', async ({ page }) => {
  await page.goto('/#/connections');

  // The cluster is in the list with every other connection.
  await expect(clusterRow(page)).toBeVisible({ timeout: 30_000 });
  await assertFitsWidth(page);

  // Open it → the cluster bar + view tabs render.
  await clusterRow(page).locator('.tr-main').click();
  await expect(page.locator('.brokers-page')).toBeVisible({ timeout: 15_000 });
  // The tab bar and its tabs are present/usable.
  const tabs = page.getByRole('tablist', { name: 'Kafka cluster views' });
  await expect(tabs).toBeVisible();
  await expect(tabs.getByRole('tab', { name: 'Overview' })).toBeVisible();
  await expect(tabs.getByRole('tab', { name: 'Topics' })).toBeVisible();
  await assertFitsWidth(page);

  // Switching tabs works (Topics renders its own panel; data won't load without
  // a live broker, but the tab/panel must be reachable).
  await tabs.getByRole('tab', { name: 'Topics' }).click();
  await expect(page.locator('.cv-body')).toBeVisible();
  await assertFitsWidth(page);
});

test('add-cluster form fits the viewport and is usable', async ({ page }) => {
  await page.goto('/#/connections');
  await expect(clusterRow(page)).toBeVisible({ timeout: 30_000 });

  await page.getByRole('button', { name: 'New connection', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Kafka cluster…', exact: true }).click();
  const sheet = page.locator('.sheet');
  await expect(sheet).toBeVisible();
  // The modal sheet must not overflow the viewport (its footer buttons stay
  // reachable). Measure the modal backdrop's horizontal overflow.
  const fit = await page.evaluate(() => {
    const bd = document.querySelector('.backdrop') as HTMLElement | null;
    return bd ? { scrollW: bd.scrollWidth, clientW: bd.clientWidth } : null;
  });
  expect(fit).not.toBeNull();
  expect(fit!.scrollW).toBeLessThanOrEqual(fit!.clientW + 1);
  // Footer actions are visible and tappable.
  await expect(sheet.getByRole('button', { name: /^Add cluster$/ })).toBeVisible();
  const cancel = sheet.getByRole('button', { name: /^Cancel$/ });
  await expect(cancel).toBeVisible();
  await cancel.click();
  await expect(sheet).toBeHidden();
});

// Old links: `#/brokers/<id>` opens the cluster, and All goes back to the list.
test('an old Message Brokers link opens the cluster', async ({ page }) => {
  await page.goto(`/#/brokers/${clusterId}`);
  await expect(page).toHaveURL(new RegExp(`#/database/${clusterId}$`), { timeout: 30_000 });
  await expect(page.getByRole('tablist', { name: 'Kafka cluster views' })).toBeVisible({ timeout: 15_000 });
  await assertFitsWidth(page);

  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  await expect(clusterRow(page)).toBeVisible();
  await expect(page.locator('.brokers-page')).toBeHidden();
});
