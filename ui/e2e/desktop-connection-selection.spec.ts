import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { mockDbRoutes } from './db-mock';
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
  for (const c of f.profiles) {
    const row = page.locator('[data-connection-id="' + c.id + '"]');
    await expect(row.locator('.tr-title')).toHaveText(c.name);
    await expect(row).toContainText(c.params.host, { useInnerText: true });
  }
  await page.getByTestId('conn-open-sessions').click();
  for (const host of ['alpha.invalid', 'beta.invalid']) {
    const tab = page.getByTestId('open-session-tab').filter({ hasText: host });
    await expect(tab.locator('.open-tab-name')).toHaveText('Orders');
    await expect(tab.locator('.session-meta')).toContainText(host);
  }
  await page.keyboard.press('Escape');
  await f.capture('connections');
  await page.goto('/#/database');
  await expect(page.getByRole('tab', { name: /Orders · alpha.invalid/ })).toBeVisible();
  await expect(page.getByRole('tab', { name: /Orders · beta.invalid/ })).toBeVisible();
  await expect(page.getByText('Pick a tab', { exact: true })).toBeVisible();
  await expect(page.getByRole('tablist', { name: 'Open connections' }).getByRole('tab', { selected: true })).toHaveCount(0);
  await f.capture('db-idle');
  await page.setViewportSize({ width: 390, height: 800 });
  await page.getByRole('button', { name: 'Choose connection' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open connections' });
  await expect(dialog).toContainText('Orders · beta.invalid');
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
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.locator('[data-connection-id="broker-prod"]')).toBeVisible();
  await f.capture('kafka');
  await page.goto('/#/brokers/removed');
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.getByText('Cluster unavailable').first()).toBeVisible();
  expect(f.calls.filter(p => p.includes('/brokers/clusters/'))).toEqual([]);
  await page.locator('[data-connection-id="broker-dev"] .tr-main').click();
  await expect(page).toHaveURL(/#\/database\/broker-dev$/);
  await expect.poll(() => f.calls.some(p => p.includes('/broker-dev/'))).toBe(true);
  // An old link to a cluster that is there opens it, also after a rename.
  // (From a blank page: the running app would follow the link before the reload.)
  f.clusters[0].name = 'Events';
  await page.goto('about:blank');
  await page.goto('/#/brokers/broker-dev');
  await expect(page).toHaveURL(/#\/database\/broker-dev$/);
  await expect(page.getByRole('tab', { name: /Events/ }).first()).toBeVisible();
  f.clusters.shift();
  // Reloading where it was open says so too, instead of a bare "Pick a tab".
  await page.reload();
  await expect(page.getByText('Connection unavailable').first()).toBeVisible();
  await page.goto('about:blank');
  await page.goto('/#/brokers/broker-dev');
  await expect(page.getByText('Cluster unavailable').first()).toBeVisible();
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
  await expect(current).toContainText('No environment');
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

test('tunneled names stay stable across filters, sessions and narrow screens', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Operations');
  await ctx.dispose();
  const profiles = [
    ['Orders', 'postgres', 'dev', 'orders.dev.internal', 'orders'],
    ['Wallet', 'mysql', 'staging', 'wallet.staging.internal', 'ledger'],
    ['AMS reporting', 'mysql', 'prod', 'replica.ams.eu-west-1.example.com', 'reports'],
    ['AMS reporting', 'mysql', 'staging', 'reports.ams.stage.internal', 'reports'],
    ['Customer archive', 'mongodb', 'prod', 'archive.eu-central-1.example.com', 'customers'],
    ['Warehouse', 'clickhouse', 'staging', 'analytics.staging.internal', 'events'],
    ['AMS cache', 'redis', 'prod', 'cache.ams.internal', ''],
    ['Build host', 'ssh', 'dev', 'build.dev.internal', ''],
    ['Staging audit replica', 'postgres', 'prod', 'audit-ro.internal', 'audit'],
    ['Search index', 'postgres', 'dev', 'search.dev.internal', 'catalog'],
  ].map(([name, kind, environment, host, db], i) => ({
    ...named('profile-' + i, name, environment), kind, workspace_id: workspace,
    params: { host, db, ssh: [2, 3, 4].includes(i) ? { host: 'gateway.eu.example.com' } : undefined },
    section_id: null, read_only: environment === 'prod',
    last_opened_at: i < 5 ? new Date(Date.now() - 60000 * i).toISOString() : null,
  }));
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_theme', 'warm');
  }, workspace);
  await page.route(`**/workspaces/${workspace}/connections`, route => route.fulfill({ json: profiles }));
  for (const path of ['connection-sections', 'brokers/clusters']) {
    await page.route(`**/workspaces/${workspace}/${path}`, route => route.fulfill({ json: [] }));
  }
  await mockDbRoutes(page, profiles[0].id, { engine: 'postgres' });
  await mockDbRoutes(page, profiles[1].id, { engine: 'mysql' });
  const capture = async (name: string) => {
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled',
      path: `${process.env.OTTO_E2E_SHOTS}/${info.project.name}-${name}.png` });
  };
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.goto('/#/connections');
  const row = (i: number) => page.locator(`[data-connection-id="profile-${i}"]`);
  for (const i of [0, 1]) {
    await row(i).locator('.tr-main').click();
    const editor = page.locator('.qe-edit .cm-content');
    await expect(editor).toBeVisible();
    if (i === 0) await editor.fill('SELECT 42');
    await page.getByRole('button', { name: 'All connections', exact: true }).click();
  }
  await expect(row(0)).toContainText('1 draft');
  await page.getByTestId('conn-open-sessions').click();
  await expect(page.getByTestId('open-session-tab')).toHaveCount(2);
  await expect(page.locator('.open-strip')).toContainText('Draft');
  await page.keyboard.press('Escape');
  await expect(row(2).locator('.conn-meta')).toBeVisible();
  expect((await row(2).locator('.conn-meta').boundingBox())!.x).toBe((await row(5).locator('.conn-meta').boundingBox())!.x);
  await page.mouse.move(0, 0);
  await capture('directory');
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('ams');
  for (const i of [2, 3]) {
    await expect(row(i).locator('.tr-title')).toHaveText('AMS reporting');
    await expect(row(i)).toContainText(profiles[i].params.host, { useInnerText: true });
    expect((await row(i).innerText()).match(/gateway.eu.example.com/g)).toHaveLength(1);
  }
  await capture('search');
  const env = page.getByRole('radiogroup', { name: 'Environment', exact: true });
  await env.getByRole('radio', { name: 'Staging' }).click();
  await expect(row(2)).toHaveCount(0);
  await expect(row(3).locator('.tr-title')).toHaveText('AMS reporting');
  await search.clear();
  await expect(row(8)).toHaveCount(0);
  await expect(page.locator('.conn-row')).toHaveCount(3);
  await env.getByRole('radio', { name: 'Staging' }).press('Home');
  await expect(env.getByRole('radio', { name: 'Any' })).toBeChecked();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(row(2).locator('.tr-title')).toHaveText('AMS reporting');
  await expect(row(2)).toContainText('replica.ams.eu-west-1.example.com via gateway.eu.example.com', { useInnerText: true });
  await page.mouse.move(0, 0);
  await capture('phone');
});

test('125 profiles, nested pins, 30 matches and twelve sessions with three drafts', async ({ page }, info) => {
  test.setTimeout(90000);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Platform');
  await ctx.dispose();
  const names = ['Billing', 'Catalog', 'Checkout', 'Delivery', 'Events', 'Identity', 'Inventory', 'Orders', 'Payments', 'Reporting'];
  const envs = ['dev', 'staging', 'prod'];
  const profiles = Array.from({ length: 125 }, (_, i) => {
    const env = envs[i % 3];
    const service = names[Math.floor(i / 3) % names.length];
    const region = ['AMS', 'LON', 'SFO', 'FRA', 'DUB'][Math.floor(i / 30)];
    const db = service.toLowerCase();
    const host = i < 2 ? 'billing.eu.internal' : db + '.' + env + '.' + region.toLowerCase() + '.internal';
    return {
      id: 'saved-' + String(i).padStart(6, '0'), name: region + ' ' + service, workspace_id: workspace,
      kind: i % 6 < 3 ? 'postgres' : 'mysql', environment: env, read_only: env === 'prod',
      params: { host, db, ssh: { host: 'gateway.eu.example.com' } },
      section_id: 'eu', pinned: i === 2, last_opened_at: i < 12 ? new Date(Date.now() - 60000 * i).toISOString() : null,
    };
  });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.addInitScript(({ workspace, open }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto.density.connections', 'compact');
    localStorage.setItem('otto_db_open', JSON.stringify({ open, selected: open[0] }));
  }, { workspace, open: profiles.slice(0, 12).map(p => p.id) });
  await page.route(`**/workspaces/${workspace}/connections`, r => r.fulfill({ json: profiles }));
  await page.route(`**/workspaces/${workspace}/connection-sections`, r => r.fulfill({ json: [
    { id: 'root', name: 'Platform', parent_id: null, position: 0 },
    { id: 'eu', name: 'Services', parent_id: 'root', position: 0 },
  ] }));
  await page.route(`**/workspaces/${workspace}/brokers/clusters`, r => r.fulfill({ json: [] }));
  for (const p of profiles.slice(0, 12)) await mockDbRoutes(page, p.id, { engine: p.kind === 'postgres' ? 'postgres' : 'mysql' });
  const activity: string[] = [];
  page.on('request', r => { if (/\/connections\/saved-\d+\/(db\/|test|open)/.test(r.url())) activity.push(r.url()); });
  const capture = async (name: string) => {
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', scale: 'css',
      path: process.env.OTTO_E2E_SHOTS + '/' + info.project.name + '-' + name + '.png' });
  };
  const rows = page.locator('.conn-row');
  const row = (n: number) => page.locator('[data-connection-id="' + profiles[n].id + '"]');
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await page.goto('/#/connections');
  await expect(rows).toHaveCount(125);
  const visible = await rows.evaluateAll(els => els.filter(e => e.getBoundingClientRect().bottom <= innerHeight - 24).length);
  expect(visible).toBeGreaterThanOrEqual(15);
  await expect(row(0)).toContainText('#000000');
  await expect(row(1)).toContainText('#000001');
  const sortBy = async (label: string) => {
    await page.getByTestId('conn-filter').click();
    await page.getByRole('menuitem', { name: 'Sort by', exact: true }).click();
    await page.getByRole('menu', { name: 'Sort by', exact: true }).getByRole('menuitemcheckbox', { name: label }).click();
    await expect(page.getByRole('menu')).toHaveCount(0);
  };
  const folder = page.getByRole('region', { name: 'Platform / Services' }).locator('.conn-row');
  const openNow = page.getByRole('region', { name: 'Open now' }).locator('.conn-row');
  await sortBy('Session');
  await expect(rows.first().locator('.tr-status')).toContainText('Open');
  await sortBy('Destination');
  await expect(folder.first()).toContainText('billing.dev.dub.internal');
  await page.getByRole('button', { name: 'Collapse Platform / Services' }).click();
  await expect(folder).toHaveCount(0);
  // What is open leads the list, pinned or not, and is listed once.
  await expect(openNow).toHaveCount(12);
  await page.getByRole('button', { name: 'Expand Platform / Services' }).click();
  await expect(folder).toHaveCount(113);
  await expect(openNow.and(row(2)).locator('.pin')).toBeVisible();
  await row(2).locator('.tr-main').press('Space');
  const details = page.getByRole('dialog', { name: 'Connection details' });
  await expect(details).toContainText('Production');
  await expect(details).toContainText('Platform / Services');
  await expect(details).toContainText('gateway.eu.example.com');
  await expect(details.getByText('Profile ID', { exact: true })).toHaveCount(1);
  await expect(details.locator('footer dt')).toHaveCount(0);
  await capture('inspector');
  await details.getByRole('button', { name: 'Show in folder' }).click();
  await expect(row(2).locator('.tr-main')).toBeFocused();
  await row(2).locator('.details').click();
  await page.keyboard.press('Escape');
  // One folder: every row in it, the open ones too.
  await expect(folder).toHaveCount(125);
  await expect(openNow).toHaveCount(0);
  await page.getByRole('button', { name: 'Clear the section filter' }).click();
  const body = page.locator('.conn-root .page-body');
  await sortBy('Last used');
  await expect(rows).toHaveCount(125);
  await expect(rows.nth(12)).toContainText('Never used');
  await expect(rows.first()).toHaveAttribute('data-connection-id', profiles[0].id);
  expect(activity).toEqual([]);
  await row(0).locator('.tr-main').click();
  const editor = page.locator('.qe-edit .cm-content:visible');
  const switcher = page.getByRole('button', { name: /^Open \d+, search open sessions$/ });
  for (const i of [0, 4, 8]) {
    if (i) await page.locator('.conn-tab-main').nth(i).click();
    await expect(page).toHaveURL(new RegExp(profiles[i].id));
    await expect(editor).toBeVisible();
    await editor.fill('SELECT ' + (200 + i));
    await expect(editor).toContainText('SELECT ' + (200 + i));
  }
  await capture('workbench');
  await switcher.click();
  const picker = page.getByRole('combobox', { name: 'Search open sessions' });
  await picker.fill('draft');
  await expect(page.getByTestId('open-session-tab')).toHaveCount(3);
  await picker.press('ArrowDown');
  const picked = page.getByTestId('open-session-tab').and(page.locator('[aria-selected=true]'));
  await expect(picked).toContainText('Catalog');
  await capture('drafts');
  await picker.press('ArrowUp');
  await expect(picked).toContainText('Billing #000000');
  await picker.press('Enter');
  await expect(editor).toContainText('SELECT 200');
  const back = page.getByRole('button', { name: 'All connections', exact: true });
  await back.click();
  await expect(rows.first()).toHaveAttribute('data-connection-id', profiles[0].id);
  await expect(row(0).locator('.tr-main')).toHaveAttribute('aria-current', 'true');
  await body.evaluate(el => el.scrollTop = 88);
  await page.getByTestId('conn-open-tab').filter({ visible: true }).click();
  await expect(editor).toContainText('SELECT 200');
  await back.click();
  await expect.poll(() => body.evaluate(el => el.scrollTop)).toBe(88);
  await body.evaluate(el => el.scrollTop = 0);
  await sortBy('Connection');
  await page.mouse.move(0, 0);
  for (const colorScheme of ['light','dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await capture('library-' + colorScheme);
  }
  await search.fill('AMS');
  await expect(rows).toHaveCount(30);
  const first = row(0);
  await first.locator('.tr-main').focus();
  await expect(first).toHaveAccessibleName(/AMS Billing.*000000.*Development/);
  await expect(first.getByRole('button', { name: /^Show details/ })).toHaveCount(1);
  await expect(page.locator('.conn-search-hint')).toContainText('#000000');
  await search.press('Alt+Enter');
  await expect(details).toContainText(profiles[0].id);
  await page.keyboard.press('Escape');
  await expect(search).toBeFocused();
  await page.getByRole('radio', { name: 'Staging', exact: true }).click();
  await expect(rows).toHaveCount(10);
  await search.press('ArrowDown');
  const active = rows.and(page.locator('[aria-selected=true]'));
  const id = (await active.getAttribute('data-connection-id'))!;
  expect(profiles.find(p => p.id === id)?.environment).toBe('staging');
  await capture('search-staging');
  await page.getByTestId('conn-open-sessions').click();
  await page.getByTestId('open-session-tab').filter({ hasText: 'Checkout' }).filter({ hasText: 'Draft' }).locator('.open-tab-main').click();
  await expect(editor).toContainText('SELECT 208');
  await back.click();
  await expect(search).toHaveValue('AMS');
  await expect(rows).toHaveCount(10);
  await search.press('ArrowDown');
  const selected = (await active.getAttribute('data-connection-id'))!;
  profiles.reverse();
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  const refreshed = page.waitForResponse(`**/workspaces/${workspace}/connections`);
  await page.getByRole('menuitem', { name: 'Refresh connections' }).click();
  await refreshed;
  await expect(active).toHaveAttribute('data-connection-id', selected);
  await search.press('Enter');
  await expect(page).toHaveURL(new RegExp(selected));
});

test('the close target stays fixed through connecting, editing and opening a namesake', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Operations');
  await ctx.dispose();
  const profiles = [1, 2].map(i => ({
    id: 'orders-' + i, name: 'Orders', kind: 'mysql', environment: 'prod', read_only: true,
    params: { host: 'primary.eu.internal', ssh: { host: 'gateway.example.com' } }, workspace_id: workspace, section_id: null,
  }));
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
  await page.route(`**/workspaces/${workspace}/connections`, route => route.fulfill({ json: profiles }));
  for (const p of profiles) await mockDbRoutes(page, p.id);
  let release!: () => void;
  const ready = new Promise<void>(resolve => release = resolve);
  await page.route('**/connections/orders-1/db/**', async route => { await ready; await route.fallback(); });
  await page.goto('/#/database/orders-1');
  const close = page.locator('.conn-tab-close').first();
  await expect(page.getByTestId('conn-tab-connecting')).toBeVisible();
  const original = await close.boundingBox();
  expect(original).not.toBeNull();
  release();
  await expect(page.getByTestId('db-conn-state')).toContainText('Connected');
  await page.locator('.qe-edit .cm-content').fill('SELECT 16');
  await expect(page.locator('.conn-tab-main').first()).toHaveAccessibleName(/Orders.*-1.*Draft/);
  expect(await close.boundingBox()).toEqual(original);
  await page.goto('/#/database/orders-2');
  await expect(page.locator('.conn-tab-main')).toHaveCount(2);
  await expect(page.locator('.conn-tab-main').last()).toHaveAccessibleName(/Orders.*-2/);
  expect(await close.boundingBox()).toEqual(original);
  await page.locator('.conn-tab-close').last().click();
  await expect(page.locator('.qe-edit .cm-content')).toContainText('SELECT 16');
  expect(await close.boundingBox()).toEqual(original);
  await close.click();
  await expect(page).toHaveURL(/#\/connections$/);
});
