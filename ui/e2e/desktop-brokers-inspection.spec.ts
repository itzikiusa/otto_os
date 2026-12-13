import { test, expect, type Page } from '@playwright/test';
import { mockBrokersApi, seedBrokersCluster } from './brokers-mock';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });
let seed: Awaited<ReturnType<typeof seedBrokersCluster>>;
test.beforeAll(async () => { seed = await seedBrokersCluster('inspection'); });

async function openTopics(page: Page, readOnly = false, empty = false) {
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), seed.workspaceId);
  await mockBrokersApi(page, seed.clusterId);
  await page.route('**/workspaces/*/brokers/clusters', r => r.fulfill({ json: [{
    id: seed.clusterId, name: seed.clusterName, workspace_id: seed.workspaceId, bootstrap_servers: 'broker.example.test:9092',
    environment: 'dev', security_protocol: 'plaintext', read_only: readOnly,
  }] }));
  if (empty) {
    await page.route('**/brokers/clusters/*/topics', r => r.fulfill({ json: [] }));
  } else if (readOnly) {
    await page.route('**/brokers/clusters/*/topics', r => r.fulfill({ json: ['orders', 'payments'].map(name => ({
      name, partitions: 1, replication_factor: 1, message_count: 2, cleanup_policy: 'delete', internal: false,
    })) }));
    await page.route('**/topics/payments', r => r.fulfill({ json: {
      name: 'payments', configs: [], message_count: 2, partitions: [{ id: 0, low: 0, high: 2, replicas: [1], isr: [1] }],
    } }));
    await page.route('**/topics/payments/consume', r => r.fulfill({ json: {
      partitions: [{ partition: 0, low: 0, high: 2 }], truncated: false, messages: [
        { partition: 0, offset: 1, timestamp_ms: 1, size_bytes: 10, headers: [], key: null, value: { text: 'payment-2', format: 'utf8' } },
      ],
    } }));
  }
  await page.goto('/#/brokers');
  await page.locator('.cluster', { hasText: seed.clusterName }).locator('[data-side-row]').click();
  await page.getByRole('tab', { name: 'Topics', exact: true }).click();
}

async function openOrders(page: Page, readOnly = false) {
  await openTopics(page, readOnly);
  await page.getByRole('row', { name: 'Open topic orders' }).click();
  await expect(page.getByRole('button', { name: 'Inspect partition 0 offset 1' })).toBeVisible();
}

for (const readOnly of [true, false]) {
  test(`empty topic list honors ${readOnly ? 'read-only' : 'writable'} access without a setup flash`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.addInitScript(() => {
      new MutationObserver(() => {
        if (document.querySelector('.brokers-page [data-testid="page-empty"]')) {
          document.documentElement.dataset.brokerSetupFlash = 'yes';
        }
      }).observe(document, { childList: true, subtree: true });
    });
    await openTopics(page, readOnly, true);
    await expect(page.getByRole('heading', { name: 'No topics on this cluster yet' })).toBeVisible();
    await expect(page.locator('html')).not.toHaveAttribute('data-broker-setup-flash', 'yes');
    const create = page.locator('.topics').getByRole('button', { name: /^New/ });
    if (readOnly) {
      await expect(create).toHaveCount(0);
      await expect(page.getByText('This cluster is read-only.', { exact: false })).toBeVisible();
    } else {
      await expect(create).toHaveCount(1);
      await create.click();
      await expect(page.getByLabel('Topic name')).toBeVisible();
      await page.locator('.create').getByRole('button', { name: 'Cancel' }).click();
      await expect(create).toBeVisible();
    }
    await expectNoHorizontalOverflow(page);
  });
}

test('masking invalidates plaintext reads, paused live data and export actions', async ({ page }) => {
  await openOrders(page);
  await page.getByRole('tab', { name: 'Produce' }).press('Enter');
  await expect(page.getByRole('button', { name: 'Produce message' })).toBeVisible();
  await page.getByRole('tab', { name: 'Messages' }).press('Enter');
  let resolveOldRead!: () => void;
  const oldRead = new Promise<void>(resolve => { resolveOldRead = resolve; });
  let resolveMaskedRead!: () => void;
  const maskedRead = new Promise<void>(resolve => { resolveMaskedRead = resolve; });
  let requests = 0;
  let confirm = true;
  await page.route('**/topics/orders/consume', async route => {
    const mask = !!route.request().postDataJSON().mask;
    requests++;
    await (mask ? maskedRead : oldRead);
    const text = mask && confirm ? '[redacted]' : 'demo@example.test';
    await route.fulfill({ json: {
      masked: mask && confirm, messages: [{ partition: 0, offset: 8, timestamp_ms: 1, size_bytes: 120, headers: [],
        key: { text, format: 'utf8' }, value: { text, format: 'utf8' } }],
      partitions: [{ partition: 0, low: 0, high: 9 }], truncated: false,
    } });
  });
  await page.getByRole('checkbox', { name: 'Live' }).check();
  await expect.poll(() => requests).toBe(1);
  await page.getByRole('button', { name: 'Pause', exact: true }).click();
  await page.getByRole('checkbox', { name: 'Mask' }).check();
  await expect.poll(() => requests).toBe(2);
  await expect(page.getByTestId('message-detail')).toBeHidden();
  await expect(page.locator('[data-message-key]')).toHaveCount(0);
  resolveOldRead();
  await page.getByRole('button', { name: 'Decode and export messages' }).click();
  await expect(page.getByRole('menuitem', { name: 'Export all as JSON' })).toBeDisabled();
  await expect(page.getByRole('menuitem', { name: 'Export all as CSV' })).toBeDisabled();
  await page.keyboard.press('Escape');
  resolveMaskedRead();
  await expect(page.locator('[data-message-key]')).toContainText('[redacted]');
  await page.getByRole('button', { name: /Paused/ }).click();
  await expect(page.locator('.td')).not.toContainText('demo@example.test');
  await page.getByRole('checkbox', { name: 'Live' }).uncheck();
  confirm = false;
  await page.getByRole('button', { name: 'Peek' }).click();
  await expect(page.locator('.td')).toContainText('did not confirm masking');
  await expect(page.locator('.td')).not.toContainText('demo@example.test');
});

test('read-only phone inspector identifies and returns to the selected message', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openOrders(page, true);
  await expect(page.getByRole('tab', { name: 'Produce' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Delete topic' })).toHaveCount(0);
  const row = page.getByRole('button', { name: 'Inspect partition 0 offset 1' });
  await row.click();
  const detail = page.getByTestId('message-detail');
  await expect(detail).toContainText(seed.clusterName);
  await expect(detail).toContainText('orders');
  await expect(detail).toContainText('P0 · offset 1');
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: test.info().outputPath('broker-inspector.png'), animations: 'disabled' });
  await page.getByTestId('message-detail-close').click();
  await expect(row).toBeFocused();
  await page.getByRole('button', { name: 'Back to topics' }).click();
  await page.getByRole('row', { name: 'Open topic payments' }).click();
  await row.click();
  await expect(detail).toContainText('payments');
  await expect(detail).toContainText('P0 · offset 1');
  await expect(detail).toContainText('payment-2');
  await page.getByTestId('message-detail-close').click();
  await expect(row).toBeFocused();
});
