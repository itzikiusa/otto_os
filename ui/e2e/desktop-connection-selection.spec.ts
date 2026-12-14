import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// Only workspace bootstrap uses the throwaway daemon. All provider reads are
// synthetic and every connection operation is intercepted before dispatch.
test.use({ serviceWorkers: 'block' });
const named = (id: string, name: string, environment = 'dev') => ({ id, name, environment });
async function setup(page: Page, info: TestInfo) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Library');
  const second = await seedWorkspace(ctx, base, 'Production');
  await ctx.dispose();
  const extra = { workspace_id: workspace, section_id: null, read_only: false, position: 0 };
  const profiles = ['ssh', 'postgres'].flatMap(kind => ['alpha', 'beta'].map(host => ({
    ...extra, ...named(kind + host, kind === 'ssh' ? 'Servers' : 'Orders'), kind, params: { host: host + '.invalid' },
  })));
  const clusters = ['dev', 'prod'].map(env => ({
    ...extra, ...named('broker-' + env, 'Stream', env), bootstrap_servers: 'fixture.invalid:9092', security_protocol: 'plaintext',
  }));
  const controllers = ['dev', 'prod'].map(env => ({
    ...extra, ...named('ci-' + env, 'Deploy', env), url: 'https://fixture.invalid/', permissions: { read: 'yes' },
  }));
  const environments = ['env-alpha1', 'env-bravo2'].map((id, i) => ({
    ...extra, ...named(id, 'Testing'), is_active: i === 0, variables: {}, secret_keys: [],
  }));
  const calls: string[] = [];
  await page.route('**/api/v1/**', route => {
    const p = new URL(route.request().url()).pathname.slice('/api/v1'.length).replace(/^\/workspaces\/[^/]+/, '');
    const respond = (json: unknown) => route.fulfill({ json });
    if (p === '/connections') return respond(profiles);
    if (p === '/connection-sections') return respond([]);
    if (p === '/brokers/clusters') return respond(clusters);
    if (p === '/jenkins/controllers') return respond(controllers);
    if (p === '/argocd/connections' || p === '/gha/connections') return respond([]);
    if (p === '/api-client/environments') return respond(environments);
    if (p === '/aws/status') return respond({ installed: true, version: '2', install: { state: 'idle' } });
    if (p === '/aws/accounts') return respond(['eu-west-1', 'us-east-1'].map((region, i) => ({
      ...named('cloud-' + i, 'Reports'), region, auth_mode: 'profile', profile: 'fixture',
      session: i ? null : { expires_at: '2000-01-01T00:00:00Z', source: 'sso', refreshable: false },
    })));
    if (p === '/k8s/status') return respond({ kubectl: { installed: true }, k9s: { installed: true }, install: { state: 'idle' } });
    if (p === '/k8s/clusters') return respond(['lab', 'office'].map(context_name => ({
      ...named('k-' + context_name, 'Services'), context_name, source: 'kubeconfig', known_namespaces: [],
    })));
    if (/^\/(?:aws|k8s|brokers|jenkins|argocd|gha|connections|api-client\/environments)\//.test(p)) {
      calls.push(p);
      if (p.endsWith('/overview')) return respond({ brokers: [], topic_count: 0, partition_count: 0, consumer_group_count: 0 });
      if (p.endsWith('/metrics')) return respond({ throughput: [], brokers: [], prometheus_available: false });
      if (p.endsWith('/status')) return respond({ queue: [], agents: { agents: [] } });
      if (p.endsWith('/jobs')) return respond({ jobs: [], folders: [] });
      return respond([]);
    }
    return route.continue();
  });
  await page.addInitScript(({ workspace, theme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', theme);
    localStorage.setItem('otto_rail_expanded', '0');
    if (sessionStorage.getItem('e5')) return;
    sessionStorage.setItem('e5', '1');
    localStorage.setItem('otto.lastSelection.brokers', 'missing-broker');
    localStorage.setItem('otto.lastSelection.ci.connection', 'missing-ci');
    localStorage.setItem('otto_db_open', JSON.stringify({ open: ['gone', 'postgresalpha', 'postgresbeta'], selected: 'gone' }));
  }, { workspace, theme: info.project.name === 'desktop-webkit' ? 'light' : 'dark' });
  await page.setViewportSize({ width: 1320, height: 820 });
  const capture = async (name: string) => page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
  return { profiles, clusters, controllers, environments, calls, capture, second };
}

test('SSH and database profiles show their hosts, missing saved databases stay idle', async ({ page }, info) => {
  const f = await setup(page, info);
  await page.goto('/#/connections');
  for (const c of f.profiles) await expect(page.locator('[data-connection-id="' + c.id + '"]')).toContainText(c.params.host + ' · ' + c.name);
  await expect(page.getByTestId('conn-open-sessions')).toContainText('alpha.invalid · Orders');
  await expect(page.getByTestId('conn-open-sessions')).toContainText('beta.invalid · Orders');
  await f.capture('connections');
  await page.goto('/#/database');
  await expect(page.getByRole('tab', { name: /alpha.invalid · Orders/ })).toBeVisible();
  await expect(page.getByRole('tab', { name: /beta.invalid · Orders/ })).toBeVisible();
  await expect(page.getByText('Pick a tab', { exact: true })).toBeVisible();
  await expect(page.getByRole('tablist', { name: 'Open connections' }).getByRole('tab', { selected: true })).toHaveCount(0);
  await f.capture('db-idle');
  await page.setViewportSize({ width: 390, height: 800 });
  await page.getByRole('button', { name: 'Choose connection' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open connections' });
  await expect(dialog).toContainText('beta.invalid · Orders');
  await expectFullyInViewport(page, dialog);
  await f.capture('db-narrow');
  expect(f.calls.filter(p => p.includes('/db/'))).toEqual([]);
});

test('CI asks for a replacement instead of fetching another controller', async ({ page }, info) => {
  const f = await setup(page, info);
  await page.goto('/#/ci');
  const choose = page.getByRole('button', { name: 'Choose connection' });
  await choose.press('Enter');
  await expect(page.getByRole('menuitemcheckbox', { name: /prod · Deploy/ })).toBeVisible();
  await expectFullyInViewport(page, page.getByRole('menu'));
  expect(f.calls.filter(p => p.includes('/controllers/'))).toEqual([]);
  await f.capture('ci-choice');
  await page.getByRole('menuitemcheckbox', { name: /dev · Deploy/ }).press('Enter');
  await expect(page.getByTestId('jk-controller')).toContainText('dev · Deploy');
  await expect.poll(() => f.calls.some(p => p.includes('/ci-dev/'))).toBe(true);
  f.controllers[0].name = 'Delivery';
  await page.reload();
  await expect(page.getByTestId('jk-controller')).toContainText('Delivery');
  f.controllers.shift();
  await page.reload();
  await expect(choose).toBeVisible();
  expect(f.calls.some(p => p.includes('/ci-prod/'))).toBe(false);
});

test('Kafka waits on a missing saved cluster and a stale deep link', async ({ page }, info) => {
  const f = await setup(page, info);
  await page.goto('/#/brokers');
  await expect(page.getByText('Cluster unavailable')).toBeVisible();
  await expect(page.getByText('prod · Stream', { exact: true })).toBeVisible();
  await f.capture('kafka');
  await page.goto('/#/brokers/removed');
  await expect(page.getByText('Cluster unavailable')).toBeVisible();
  expect(f.calls.filter(p => p.includes('/brokers/clusters/'))).toEqual([]);
  await page.getByText('dev · Stream', { exact: true }).click();
  await expect(page).toHaveURL(/#\/brokers\/broker-dev$/);
  await expect.poll(() => f.calls.some(p => p.includes('/broker-dev/'))).toBe(true);
  await page.goto('/#/brokers/unavailable');
  await expect(page.getByText('Cluster unavailable')).toBeVisible();
  await expect(page).toHaveURL(/#\/brokers\/unavailable$/);
  await page.goto('/#/brokers/broker-dev');
  f.clusters[0].name = 'Events';
  await page.reload();
  await expect(page.getByText('Events', { exact: true }).first()).toBeVisible();
  f.clusters.shift();
  await page.reload();
  await expect(page.getByText('Cluster unavailable')).toBeVisible();
  expect(f.calls.some(p => p.includes('/broker-prod/'))).toBe(false);
});

test('API distinguishes same-name environments and follows an active ID through rename', async ({ page }, info) => {
  const f = await setup(page, info);
  await page.goto('/#/api');
  const current = page.getByRole('button', { name: /^Environment:/ });
  await expect(current).toContainText('alpha1 · Testing');
  await current.press('Enter');
  await expect(page.getByRole('menuitem', { name: /bravo2 · Testing/ })).toBeVisible();
  await f.capture('api');
  f.environments[0].workspace_id = f.second;
  await page.reload();
  await expect(current).toContainText('Production · Testing');
  await expect(current).not.toHaveAccessibleName(/\(production\)/);
  f.environments[0].name = 'Renamed';
  await page.reload();
  await expect(current).toContainText('Renamed');
  f.environments.shift();
  await page.reload();
  await current.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'Testing', exact: true })).toBeVisible();
  await expect(current).toContainText('None');
});

test('cloud scopes distinguish regions and contexts while retaining expired account actions', async ({ page }, info) => {
  const f = await setup(page, info);
  await page.goto('/#/aws');
  await expect(page.getByText('eu-west-1 · Reports').first()).toBeVisible();
  await expect(page.getByText('us-east-1 · Reports').first()).toBeVisible();
  await expect(page.getByText('Sign-in expired', { exact: true }).first()).toBeVisible();
  await expect(page.getByRole('button', { name: 'Sign in again' }).first()).toBeVisible();
  await f.capture('aws');
  await page.goto('/#/kubernetes');
  await expect(page.getByRole('button', { name: 'lab · Services', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'office · Services', exact: true })).toBeVisible();
  await f.capture('k8s');
  await page.setViewportSize({ width: 390, height: 800 });
  await expectNoHorizontalOverflow(page);
  await f.capture('k8s-narrow');
});
