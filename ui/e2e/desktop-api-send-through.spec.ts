import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor } from './helpers';

// Settings → Send through → Kubernetes:
//   • choosing a cluster fills in the service, namespace and port the URL names
//   • the list of targets shows every port and its whole search hint
//   • until the target is complete the page says the request goes directly
//   • the send carries the route, and a change on a production cluster asks for
//     the target's name first
// The cluster and the send are stubbed. Desktop-browser project only.

test.use({ serviceWorkers: 'block' });

const CLUSTERS = [
  { id: 'c-live', name: 'live-eu', environment: 'prod' },
  { id: 'c-stage', name: 'staging-eu', environment: 'staging' },
].map((c) => ({ source: 'imported', context_name: c.name, params: {}, created_by: null, created_at: '', updated_at: '', ...c }));
const NAMESPACES = ['shop', ...Array.from({ length: 60 }, (_, i) => `team-${i + 1}`)];
const row = (name: string, ports: string) => ({ name, namespace: 'shop', kind: 'Service', status: 'ClusterIP', age_seconds: 60, extra: { ports } });
const REFUSAL = 'needs_confirm=k8s_prod: POST /v1 goes to service/orders:8080 in shop on the production cluster live-eu; re-send with confirm_target "orders"';

async function fixture(page: Page): Promise<{ sent: Record<string, unknown>[] }> {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base).finally(() => ctx.dispose());
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspace);
  const sent: Record<string, unknown>[] = [];
  await page.route('**/api/v1/k8s/clusters**', (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/clusters')) return route.fulfill({ json: CLUSTERS });
    if (url.pathname.endsWith('/namespaces')) return route.fulfill({ json: { namespaces: NAMESPACES.map((name) => ({ name })) } });
    if (url.pathname.endsWith('/resources')) {
      const items = url.searchParams.get('kind') === 'services' ? [row('orders', '80/TCP,8080/TCP'), row('billing', '9000/TCP')] : [];
      return route.fulfill({ json: { items } });
    }
    return route.fulfill({ status: 404, json: { message: 'not stubbed' } });
  });
  await page.route('**/api-client/execute', (route) => {
    const body = route.request().postDataJSON() as Record<string, unknown>;
    sent.push(body);
    if (body.method === 'POST' && !body.confirm_target) return route.fulfill({ status: 409, json: { code: 'conflict', message: REFUSAL } });
    return route.fulfill({ json: {
      status: 200, status_text: 'OK', duration_ms: 5, body: 'from the cluster', size_bytes: 16, body_base64: '',
      content_type: 'text/plain', too_large: false, truncated: false, trace: [], headers: [],
    } });
  });
  await openApiEditor(page);
  return { sent };
}

test.beforeEach(({}, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
});

test('a request goes through the service its URL names, and production asks first', async ({ page }) => {
  const { sent } = await fixture(page);
  // The page can open on a request that another spec left behind.
  await page.getByLabel('HTTP method', { exact: true }).selectOption('GET');
  await page.getByLabel('Request URL', { exact: true }).fill('http://orders.shop.svc.cluster.local:8080/v1');
  await page.getByRole('tab', { name: /^Settings/ }).click();
  const row = page.getByTestId('api-send-through');
  await row.getByLabel('Send through').selectOption({ label: 'Kubernetes: port-forward' });
  await expect(row).toContainText('Until then this request goes directly from this Mac');

  await page.getByTestId('k8s-route-cluster').click();
  await page.getByRole('menuitemcheckbox', { name: /live-eu/ }).click();
  await expect(page.getByTestId('k8s-route-namespace')).toContainText('shop');
  await expect(page.getByTestId('k8s-route-target')).toContainText('orders');
  await expect(page.getByTestId('k8s-route-port')).toContainText('8080');
  await expect(row).toContainText('stay as typed');
  // The four fields have one width, and nothing in the list of targets is cut.
  const widths = await Promise.all(['cluster', 'namespace', 'target', 'port'].map(async (part) => Math.round((await page.getByTestId(`k8s-route-${part}`).boundingBox())!.width)));
  expect(new Set(widths).size, widths.join(', ')).toBe(1);
  await page.getByTestId('k8s-route-target').click();
  const menu = page.getByRole('menu');
  await expect(menu.locator('.ctx-hint', { hasText: '80, 8080' })).toBeVisible();
  expect(await menu.locator('.ctx-hint').evaluateAll((hints) => hints.filter((el) => el.scrollWidth > el.clientWidth).map((el) => el.textContent))).toEqual([]);
  await page.keyboard.press('Escape');
  await expect(menu).toHaveCount(0);

  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const response = page.getByRole('region', { name: 'Response', exact: true });
  await expect(response).toContainText('from the cluster');
  const route = { cluster_id: 'c-live', namespace: 'shop', kind: 'service', name: 'orders', port: 8080 };
  expect(sent.at(-1)).toMatchObject({ url: 'http://orders.shop.svc.cluster.local:8080/v1', k8s_route: route, ssh_connection_id: null });

  await page.getByLabel('HTTP method', { exact: true }).selectOption('POST');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('live-eu');
  await dialog.getByRole('textbox').fill('orders');
  await dialog.getByRole('button', { name: 'Send', exact: true }).click();
  await expect.poll(() => sent.at(-1)?.confirm_target).toBe('orders');
});

test('a long list of namespaces stays on screen and can be searched', async ({ page }) => {
  await fixture(page);
  await page.getByRole('tab', { name: /^Settings/ }).click();
  await page.getByTestId('api-send-through').getByLabel('Send through').selectOption({ label: 'Kubernetes: port-forward' });
  await page.getByTestId('k8s-route-cluster').click();
  await page.getByRole('menuitemcheckbox', { name: /staging-eu/ }).click();
  await page.getByTestId('k8s-route-namespace').click();
  const search = page.getByPlaceholder('Find a namespace');
  await expectFullyInViewport(page, search);
  await search.fill('team-60');
  await page.getByRole('menuitemcheckbox', { name: 'team-60' }).click();
  await expect(page.getByTestId('k8s-route-namespace')).toContainText('team-60');
  await expect(page.getByTestId('k8s-route-port')).toBeDisabled();
  await page.setViewportSize({ width: 390, height: 844 });
  await expectNoHorizontalOverflow(page);
});
