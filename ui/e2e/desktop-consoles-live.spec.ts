import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, expect, type Page, type WebSocketRoute } from '@playwright/test';
import { mockBrokersApi, seedBrokersCluster } from './brokers-mock';
import { mockContainersApi } from './containers-mock';
import { standIn as ghaStandIn } from './gha-console-fixture';
import { openJenkinsJob, openPage } from './helpers';
import { standIn as jenkinsStandIn } from './jenkins-console-fixture';
import { apiCtx, seedWorkspace } from './seed';

// The infrastructure consoles follow what changes outside Otto while they are
// open, without a click: Containers, Kafka, Kubernetes, AWS, Jenkins, Argo CD
// and GitHub Actions. Every engine, cloud and server is answered here
// (page.route); the page's clock is moved forward instead of waited for. What
// a person has typed, opened or picked stays. The Kubernetes monitoring
// settings are the real daemon's: another client saves them.

test.use({ serviceWorkers: 'block' });
test.describe.configure({ timeout: 90_000 });
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.clock.install();
});

const pass = (page: Page, seconds: number) => page.clock.fastForward(seconds * 1000);

// ── Containers ──────────────────────────────────────────────────────────────

test('containers: a stop, a new container and a new image appear; the open detail, its tab and its filter stay', async ({ page }) => {
  await mockContainersApi(page, { initialOffline: false });
  let rows: Record<string, unknown>[] | null = null;
  let fail = false;
  let images = false;
  await page.route(/\/api\/v1\/containers(\?.*)?$/, async (r) => {
    if (r.request().method() !== 'GET' || (!rows && !fail)) return r.fallback();
    if (fail) return r.fulfill({ status: 502, json: { code: 'upstream', message: 'engine busy' } });
    return r.fulfill({ json: { containers: rows, stacks: [] } });
  });
  await page.route('**/api/v1/containers/images', (r) => (images
    ? r.fulfill({ json: { images: ['acme/new:2', 'acme/old:1'].map((t, i) => ({ id: 'sha256:' + i, short_id: String(i), repo_tags: [t], repo_digests: [], created: 1, size_bytes: 1, containers: 0, dangling: false, in_use: false })) } })
    : r.fallback()));
  await openPage(page, 'containers');
  const list = page.getByTestId('container-row');
  await expect(list).toHaveCount(3);
  await list.filter({ hasText: 'payments-api' }).click();
  await page.getByTestId('container-detail').getByRole('tab', { name: 'Logs' }).click();
  await page.getByLabel('Find in logs').fill('ledger');

  const row = (id: string, name: string, state: string) => ({ id, short_id: id.slice(0, 12), name, image: 'acme/x:1', image_id: 'sha256:1', command: '', created: 1_760_000_000, state, status: state === 'running' ? 'Up 1 minute' : 'Exited (0)', health: null, compose_project: null, compose_service: null, ports: [], labels: {}, networks: [], mounts_count: 0 });
  rows = [row('ctr-payments-api-111111111111', 'payments-api', 'running'), row('ctr-redis-solo-333333333333', 'redis-cache', 'exited'), row('ctr-new-4', 'worker-new', 'running')];
  await pass(page, 6);
  await expect(list.filter({ hasText: 'worker-new' })).toBeVisible();
  await expect(list.filter({ hasText: 'payments-db' })).toHaveCount(0);
  await expect(page.getByLabel('Find in logs')).toHaveValue('ledger');
  await expect(page.getByLabel('Find in logs')).toBeFocused();

  // The engine hiccups: nothing blinks, and the next answer lands.
  fail = true;
  await pass(page, 6);
  await expect(list.filter({ hasText: 'worker-new' })).toBeVisible();
  fail = false;
  rows = rows.slice(0, 2);
  await pass(page, 30);
  await expect(list.filter({ hasText: 'worker-new' })).toHaveCount(0);

  await page.getByRole('tab', { name: 'Images' }).click();
  await expect(page.getByText('ghcr.io/acme/payments').first()).toBeVisible();
  images = true;
  await pass(page, 16);
  await expect(page.getByText('acme/new').first()).toBeVisible();
});

// ── Kafka ───────────────────────────────────────────────────────────────────

test('kafka: groups, lag, topics, brokers, schemas and lag alerts follow the cluster', async ({ page }) => {
  const seed = await seedBrokersCluster('live-kafka');
  await mockBrokersApi(page, seed.clusterId);
  const w = {
    lag: 1500, groups: ['billing', 'audit'], topics: ['orders'], brokers: 1, version: 3,
    alerts: [] as Record<string, unknown>[],
  };
  const c = '/brokers/clusters/' + seed.clusterId;
  const subject = (schema?: string) => ({ subject: 'orders-value', version: w.version, id: 10 + w.version, schema_type: 'JSON', ...(schema ? { schema } : {}) });
  await page.route(new RegExp(c + '/groups(\\?.*)?$'), (r) => {
    const q = new URL(r.request().url()).searchParams;
    if (q.has('since')) return r.fulfill({ json: { generation: 1, seq: 1, lag_pending: false, resync: false, deltas: [] } });
    const groups = w.groups.map((group_id) => ({ group_id, state: 'Stable', protocol_type: 'consumer', members: 1, total_lag: w.lag, lag_pending: false }));
    return r.fulfill({ json: q.get('view') === 'catalog' ? { generation: 1, seq: 1, lag_pending: false, groups } : groups });
  });
  await page.route(new RegExp(c + '/groups/billing$'), (r) => r.fulfill({ json: {
    group_id: 'billing', state: 'Stable', protocol_type: 'consumer', protocol: 'range', members: [], total_lag: w.lag,
    offsets: [{ topic: 'orders', partition: 0, current_offset: 1, high_watermark: 1 + w.lag, lag: w.lag }],
  } }));
  await page.route(new RegExp(c + '/topics$'), (r) => r.fulfill({ json: w.topics.map((name) => ({ name, partitions: 2, replication_factor: 1, message_count: 3, cleanup_policy: 'delete', internal: false })) }));
  await page.route(new RegExp(c + '/overview$'), (r) => r.fulfill({ json: {
    cluster_id: 'c', controller_id: 1, topic_count: 1, internal_topic_count: 0, partition_count: 2, consumer_group_count: 2,
    brokers: Array.from({ length: w.brokers }, (_, i) => ({ id: i + 1, host: `kafka-host-${i + 1}.example.com`, port: 9092, rack: null, is_controller: i === 0, partition_leaders: 2 })),
  } }));
  await page.route(new RegExp(c + '/schema-registry/subjects(\\?.*)?$'), (r) => r.fulfill({ json: { items: [subject()], total: 1 } }));
  await page.route(new RegExp(c + '/schema-registry/subjects/orders-value/versions/latest'), (r) => r.fulfill({ json: subject(JSON.stringify({ title: 'schema-v' + w.version })) }));
  await page.route(new RegExp(c + '/lag-alerts$'), (r) => (r.request().method() === 'GET' ? r.fulfill({ json: w.alerts }) : r.fallback()));
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), seed.workspaceId);
  await page.goto('/#/brokers');
  await page.locator('.cluster', { hasText: seed.clusterName }).locator('[data-side-row]').click();

  await page.getByRole('tab', { name: 'Overview', exact: true }).click();
  await expect(page.getByText('kafka-host-1.example.com').first()).toBeVisible();
  w.brokers = 2;
  await pass(page, 35);
  await expect(page.getByText('kafka-host-2.example.com').first()).toBeVisible();

  await page.getByRole('tab', { name: 'Topics', exact: true }).click();
  await expect(page.getByRole('row', { name: 'Open topic orders' })).toBeVisible();
  w.topics = ['orders', 'refunds'];
  await pass(page, 35);
  await expect(page.getByRole('row', { name: 'Open topic refunds' })).toBeVisible();

  await page.getByRole('tab', { name: /groups/i }).click();
  await page.locator('[data-side-row]', { hasText: 'billing' }).click();
  await expect(page.locator('.lag-total')).toContainText('1,500');
  await page.getByLabel('Filter consumer groups').fill('ing');
  w.lag = 42;
  w.groups = ['billing', 'shipping'];
  await pass(page, 35);
  await expect(page.locator('.lag-total')).toContainText('42');
  await expect(page.locator('[data-side-row]', { hasText: 'shipping' })).toBeVisible();
  await expect(page.locator('[data-side-row]', { hasText: 'billing' })).toContainText('42 behind');
  await expect(page.getByLabel('Filter consumer groups')).toHaveValue('ing');

  await page.getByRole('tab', { name: /schema/i }).first().click();
  await expect(page.locator('pre.payload')).toContainText('schema-v3');
  w.version = 4;
  await pass(page, 70);
  await expect(page.locator('pre.payload')).toContainText('schema-v4');

  // An alert added by another client: the daemon's cue, not a timer.
  await page.getByRole('tab', { name: /alerts/i }).click();
  await expect(page.locator('.lag-alerts')).toBeVisible();
  await page.getByLabel('Topic', { exact: true }).fill('half-typed');
  w.alerts = [{ id: 'a1', cluster_id: seed.clusterId, topic: 'orders', group_name: 'billing', threshold: 10, enabled: true, created_at: new Date().toISOString(), current_lag: 42, breach_lag: 42 }];
  const { ctx, base } = await apiCtx();
  const made = await ctx.post(`${base}/api/v1/brokers/clusters/${seed.clusterId}/lag-alerts`, { data: { topic: 'orders', group_name: 'billing', threshold: 10 } });
  expect(made.ok(), await made.text()).toBeTruthy();
  await expect(page.locator('.lag-alerts table')).toContainText('billing');
  await expect(page.getByLabel('Topic', { exact: true })).toHaveValue('half-typed');
  await ctx.dispose();
});

// ── Kubernetes ──────────────────────────────────────────────────────────────

const caps = { server_version: 'v1.30.3', metrics_server: true, argo_rollouts: false, argocd: false, checked_at: '2026-12-22T10:00:00Z' };
const cluster = { id: 'live-cluster', name: 'Live cluster', source: 'kubeconfig', context_name: 'live', default_namespace: 'default', environment: 'staging', capabilities: caps, created_by: 'root', created_at: '', updated_at: '' };

test('kubernetes: the open details and the namespace list follow the cluster, also after leaving the page and coming back', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const w = { rev: 'one', ready: '1/1', namespaces: ['default'] };
  await page.route('**/api/v1/access/**/capabilities*', (r) => r.fulfill({ json: { mode: 'legacy', operations: {} } }));
  await page.route('**/api/v1/k8s/**', (r) => {
    const url = new URL(r.request().url());
    const path = url.pathname;
    let json: unknown = {};
    if (path.endsWith('/status')) json = { kubectl: { installed: true, version: '1.30.3' }, k9s: { installed: false, version: null } };
    else if (path.endsWith('/clusters')) json = [cluster];
    else if (path.endsWith('/capabilities')) json = caps;
    else if (path.endsWith('/namespaces')) json = { namespaces: w.namespaces.map((name) => ({ name, status: 'Active' })) };
    else if (path.endsWith('/resources')) json = { kind: 'pods', items: [{ name: 'checkout-1', namespace: 'default', kind: 'Pod', status: 'Running', health: 'ok', ready: w.ready, restarts: 0, age_seconds: 600, labels: {}, extra: {}, images: ['checkout:v1'] }], has_metrics: false };
    else if (path.endsWith('/resource')) {
      const sections = (url.searchParams.get('sections') ?? '').split(',');
      json = {
        sections,
        ...(sections.includes('manifest') ? { manifest: { metadata: { name: 'checkout-1', annotations: { rev: w.rev } }, spec: { containers: [{ name: 'app' }] } } } : {}),
        ...(sections.includes('describe') ? { describe: 'Name: checkout-1\nRevision: ' + w.rev } : {}),
        ...(sections.includes('events') ? { events: [] } : {}),
      };
    }
    return r.fulfill({ json });
  });
  await openPage(page, `kubernetes/${cluster.id}/pods/default/checkout-1`);
  const drawer = page.getByTestId('k8s-drawer');
  await drawer.getByRole('tab', { name: 'Describe' }).click();
  await expect(drawer).toContainText('Revision: one');
  w.rev = 'two';
  await pass(page, 35);
  await expect(drawer).toContainText('Revision: two');
  // The table's row changed: the details are read at once, not 30 s later.
  w.rev = 'three';
  w.ready = '0/1';
  await pass(page, 11);
  await expect(drawer).toContainText('Revision: three');

  w.namespaces = ['default', 'payments-new'];
  await pass(page, 65);
  await page.getByTestId('k8s-ns-picker').locator('input').or(page.locator('input[data-testid="k8s-ns-picker"]')).first().click();
  await expect(page.getByText('payments-new')).toBeVisible();
  await page.keyboard.press('Escape');

  // Kept alive behind another page, then back: the reads go on.
  const nav = (id: string) => page.locator(`[data-nav-id="${id}"]:visible`).first();
  await nav('home').click();
  await expect(page.getByTestId('k8s-page')).toBeHidden();
  await nav('kubernetes').click();
  await expect(drawer).toBeVisible();
  w.rev = 'four';
  w.ready = '1/1';
  await pass(page, 45);
  await expect(drawer).toContainText('Revision: four');
});

test('kubernetes monitoring: settings saved by another client land in the open form; unsaved edits stay, with a notice', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  const kube = join(mkdtempSync(join(tmpdir(), 'otto-e2e-live-k8s-')), 'kube.yaml');
  writeFileSync(kube, 'apiVersion: v1\nkind: Config\n');
  const made = await ctx.post(`${base}/api/v1/k8s/clusters`, { data: { name: 'Live settings', source: 'kubeconfig', kubeconfig_path: kube, context_name: 'e2e', default_namespace: 'shop', environment: 'dev' } });
  expect(made.ok(), await made.text()).toBeTruthy();
  const id = (await made.json()).id as string;
  const uri = `${base}/api/v1/k8s/clusters/${id}/monitor`;
  const save = async (interval_secs: number) => {
    const { config } = await (await ctx.get(uri)).json();
    const r = await ctx.put(uri, { data: { ...config, interval_secs } });
    expect(r.ok(), await r.text()).toBeTruthy();
  };
  await page.addInitScript((v) => localStorage.setItem('otto_workspace', v), wsId);
  await openPage(page, `kubernetes/${id}/monitor/settings`);
  const interval = page.getByTestId('k8s-monitor-interval');
  await expect(interval).toBeVisible({ timeout: 20_000 });
  await save(120);
  await expect(interval).toHaveValue('120');
  await interval.fill('45');
  await save(300);
  const notice = page.getByTestId('k8s-monitor-changed-elsewhere');
  await expect(notice).toBeVisible();
  await expect(interval).toHaveValue('45');
  if (process.env.OTTO_E2E_SHOTS) {
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.screenshot({ path: join(process.env.OTTO_E2E_SHOTS, `k8s-settings-notice-${scheme}.png`), animations: 'disabled' });
    }
  }
  await notice.getByRole('button', { name: 'Load saved settings' }).click();
  await expect(interval).toHaveValue('300');
  await expect(notice).toHaveCount(0);
  await ctx.delete(`${base}/api/v1/k8s/clusters/${id}`);
  await ctx.dispose();
});

// ── AWS ─────────────────────────────────────────────────────────────────────

const probe = (login_required: boolean) => ({ checked_at: new Date().toISOString(), login_required, services: { s3: 'allowed', sqs: 'allowed', ec2: 'allowed', athena: 'allowed', eks: 'allowed', rds: 'allowed' } });

test('aws: an expired sign-in shows on the open accounts page; the Athena history follows queries run elsewhere', async ({ page }) => {
  const w = { login: false, executions: ['SELECT 1'], posts: 0, first: probe(false) as unknown };
  const account = { id: 'live-account', name: 'Live account', region: 'eu-west-1', auth_mode: 'profile', profile: 'live', environment: 'staging', created_by: 'root', created_at: '', updated_at: '' };
  await page.route('**/api/v1/access/**/capabilities*', (r) => r.fulfill({ json: { mode: 'legacy', operations: {} } }));
  await page.route('**/api/v1/aws/**', (r) => {
    if (r.request().method() !== 'GET') { w.posts += 1; return r.fulfill({ status: 403, json: { code: 'forbidden', message: 'read only' } }); }
    const path = new URL(r.request().url()).pathname;
    let json: unknown = {};
    if (path.endsWith('/status')) json = { installed: true, version: '2.27.19', install: { state: 'idle' } };
    else if (path.endsWith('/accounts')) json = [{ ...account, permissions: w.login ? probe(true) : w.first }];
    else if (path.endsWith('/permissions')) json = probe(w.login);
    else if (path.endsWith('/regions')) json = { regions: [{ code: 'eu-west-1', name: 'Ireland' }] };
    else if (path.endsWith('/workgroups')) json = { workgroups: [{ name: 'primary', state: 'ENABLED' }] };
    else if (path.endsWith('/databases')) json = { databases: ['shop'] };
    else if (path.endsWith('/history')) json = { executions: w.executions.map((query, i) => ({ id: 'q' + (w.executions.length - i), query, state: 'SUCCEEDED', submitted_at: '2026-12-22T10:00:00Z' })) };
    return r.fulfill({ json });
  });
  await openPage(page, 'aws');
  await expect(page.getByText('Live account').first()).toBeVisible();
  const signIn = page.getByRole('button', { name: /^Sign in/ });
  await expect(signIn).toHaveCount(0);
  // The daemon's cue after any window's probe (a real account row's event).
  w.login = true;
  const { ctx, base } = await apiCtx();
  const other = await ctx.post(`${base}/api/v1/aws/accounts`, { data: { name: 'cue-' + Date.now().toString(36), auth_mode: 'profile', profile: 'none', region: 'eu-west-1', environment: 'dev' } });
  expect(other.ok(), await other.text()).toBeTruthy();
  await expect(signIn.first()).toBeVisible();
  await ctx.delete(`${base}/api/v1/aws/accounts/${(await other.json()).id}`);
  await ctx.dispose();

  w.login = false;
  await page.goto('/#/aws/live-account/athena');
  await page.getByRole('tab', { name: 'History' }).click();
  await expect(page.getByText('SELECT 1', { exact: false }).last()).toBeVisible();
  w.executions = ['SELECT 2 AS teammate', 'SELECT 1'];
  await pass(page, 55);
  await expect(page.getByText('SELECT 2 AS teammate')).toBeVisible();
  expect(w.posts).toBe(0);
});

// ── CI/CD ───────────────────────────────────────────────────────────────────

test('jenkins: a build started by a push and a new job appear; the filter being typed stays', async ({ page }) => {
  await jenkinsStandIn(page);
  await page.route('**/api/v1/argocd/connections', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/gha/connections', (r) => r.fulfill({ json: [] }));
  const w = { pushed: false };
  const sum = (number: number, result: string | null, building = false) => ({ number, result, building, timestamp: Date.now(), duration_ms: 4000 });
  await page.route('**/api/v1/jenkins/controllers/*/job?*', (r) => (w.pushed && new URL(r.request().url()).searchParams.get('job') === 'team/app'
    ? r.fulfill({ json: { builds: [sum(8, null, true), sum(7, 'FAILURE'), sum(6, 'SUCCESS')], parameters: [], can_build: true } })
    : r.fallback()));
  await page.route('**/api/v1/jenkins/controllers/*/jobs*', async (r) => {
    if (!w.pushed || new URL(r.request().url()).searchParams.get('folder')) return r.fallback();
    const job = (full: string) => ({ name: full.split('/').pop(), full_name: full, kind: 'pipeline', class: 'pipeline', last_build: sum(1, 'SUCCESS') });
    return r.fulfill({ json: [{ name: 'team', full_name: 'team', kind: 'folder', class: 'folder', children: [job('team/app'), job('team/brand-new')] }] });
  });
  await page.route('**/api/v1/jenkins/pins*', (r) => r.fulfill({ json: w.pushed ? [{ controller_id: 'c1', controller_name: 'ci-dev', job: 'team/app', created_at: '2026-12-22T10:00:00Z' }] : [] }));
  await page.route('**/api/v1/jenkins/controllers/*/history?*', (r) => {
    const rows = (w.pushed ? [sum(8, null, true)] : []).concat([sum(7, 'FAILURE'), sum(6, 'SUCCESS')]).map((b) => ({ ...b, controller_id: 'c1', job: 'team/app', display_name: '#' + b.number, parameters: [] }));
    return r.fulfill({ json: { rows, total: rows.length, more_in_jenkins: false, summary: { builds: rows.length, finished: 2, succeeded: 1, durations: [] } } });
  });
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await openJenkinsJob(page, 'team/app');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7');
  await page.getByRole('tab', { name: 'History' }).click();
  await expect(page.getByTestId('jk-history')).toContainText('#7');
  await page.getByTestId('jk-filter').fill('team/');
  w.pushed = true;
  // One jump: several in a row would carry a read in flight past its 20 s deadline.
  await pass(page, 70);
  await expect(page.getByTestId('jk-job-team/brand-new')).toBeVisible();
  await expect(page.getByTestId('jk-filter')).toHaveValue('team/');
  // Pinned in another window, with no pin here before.
  await expect(page.getByLabel('Pinned').first()).toBeVisible();
  await expect(page.getByTestId('jk-history')).toContainText('#8');
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '7');
});

test('jenkins environments: a version deployed outside Otto shows in the open tab', async ({ page }) => {
  let version = '1.42.0-368';
  const last = { number: 370, result: 'SUCCESS', building: false, timestamp: Date.now(), duration_ms: 4000 };
  const link = { deploy_repo: 'git@git.example.com:acme/deploy.git', version_file: 'values.yaml', version_key: 'image.tag', source_repo: '', releases_filter: '', environments: [{ name: 'staging', branch: 'staging', path: 'apps/svc' }] };
  for (const kind of ['argocd', 'gha']) await page.route(`**/api/v1/${kind}/connections`, (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/**', (r) => {
    const url = new URL(r.request().url());
    const rest = url.pathname.replace(/^.*\/jenkins\//, '').replace('controllers/c1/', '');
    const answers: Record<string, unknown> = {
      controllers: [{ id: 'c1', name: 'ci-dev', url: 'https://c1.example.com/', username: 'otto', has_token: true, environment: 'dev', allow_private: false, created_at: '', updated_at: '' }],
      pins: [],
      jobs: url.searchParams.get('folder') ? [] : [{ name: 'deploy-svc', full_name: 'deploy-svc', kind: 'pipeline', class: 'pipeline', last_build: last }],
      status: { queue: [], agents: { busy_executors: 0, total_executors: 1, agents: [] } },
      job: { builds: [last], parameters: [], can_build: true },
      build: { detail: { ...last, display_name: '#370', estimated_duration_ms: 60_000, causes: [], parameters: [], changes: [], artifacts: [] }, stages: { source: 'graph_view', stages: [] }, tests: null },
      'env-config': { presets: null, links: { 'deploy-svc': { deploy_name: 'svc', source_repo: '' } } },
      environments: { job: 'deploy-svc', link, read_at: new Date().toISOString(), refreshing: false, rows: [{ ...link.environments[0], version_path: 'apps/svc/values.yaml', web_url: '', version }] },
      'input/answered': [],
    };
    return rest in answers ? r.fulfill({ json: answers[rest] }) : r.fulfill({ status: 404, json: { message: rest } });
  });
  await openPage(page, 'ci');
  await expect(page.getByTestId('jk-build')).toBeVisible({ timeout: 20_000 });
  await page.getByRole('tab', { name: /Environments/ }).click();
  const row = page.getByTestId('jk-env-tab').locator('[data-env="staging"]');
  await expect(row).toContainText('1.42.0-368');
  version = '1.43.0-370';
  await pass(page, 70);
  await expect(row).toContainText('1.43.0-370');
});

test('github actions: a workflow added on GitHub appears once one of its runs shows; pins from another window and an open history follow', async ({ page }) => {
  await ghaStandIn(page);
  const w = { added: false, pins: [] as { repo: string; workflow_id: number }[], runs: 1, newRun: false };
  let socket: WebSocketRoute | null = null;
  let hellos = 0;
  await page.routeWebSocket(/\/ws\/events/, (ws) => {
    socket = ws;
    ws.connectToServer().onMessage((m) => { if (String(m).includes('hello_ack')) hellos += 1; ws.send(m); });
  });
  await page.route('**/api/v1/gha/connections/g1/pins', (r) => r.fulfill({ json: w.pins }));
  await page.route('**/api/v1/gha/connections/g1/history?*', (r) => r.fulfill({ json: {
    runs: Array.from({ length: w.runs }, (_, i) => ({ id: 901 - i, repo: 'acme/shop', workflow_id: 12, name: 'Deploy', display_title: 'deploy no ' + (w.runs - i), run_number: 100 + w.runs - i, run_attempt: 1, event: 'push', status: 'completed', conclusion: 'success', head_branch: 'main', head_sha: 'abc1234', actor: { login: 'dev-a' }, created_at: '2026-12-22T10:00:00Z', run_started_at: '2026-12-22T10:00:00Z', updated_at: '2026-12-22T10:01:00Z', duration_ms: 60_000, html_url: '' })),
    total: w.runs, scanned: w.runs, branches: ['main'], actors: ['dev-a'], events: ['push'],
  } }));
  await page.route('**/api/v1/gha/connections/g1/workflows?*', (r) => (w.added && r.request().url().includes('shop')
    ? r.fulfill({ json: [[11, 'CI'], [12, 'Deploy'], [13, 'Nightly']].map(([id, name]) => ({ id, name, path: `.github/workflows/${name}.yml`, state: 'active', html_url: '' })) })
    : r.fallback()));
  await page.route('**/api/v1/gha/connections/g1/status*', async (r) => {
    if (!w.added) return r.fallback();
    const run = { id: 950, repo: 'acme/shop', workflow_id: 13, name: 'Nightly', display_title: 'Nightly', run_number: 1, run_attempt: 1, event: 'schedule', status: 'in_progress', head_branch: 'main', head_sha: 'abc1234', actor: { login: 'dev-a' }, created_at: new Date().toISOString(), run_started_at: new Date().toISOString(), updated_at: new Date().toISOString(), html_url: '' };
    return r.fulfill({ json: { repos: [{ repo: 'acme/shop', waiting: [], running: w.newRun ? [run, { ...run, id: 960, workflow_id: 12, name: 'Deploy', display_title: 'deploy no 2' }] : [run], recent: [] }, { repo: 'acme/gateway', waiting: [], running: [], recent: [] }] } });
  });
  await openPage(page, 'ci');
  await expect(page.getByTestId('gha-run')).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('[data-testid="gha-workflow-row"][data-workflow="Nightly"]')).toHaveCount(0);
  w.added = true;
  await pass(page, 70);
  await expect(page.locator('[data-testid="gha-workflow-row"][data-workflow="Nightly"]').first()).toBeVisible();

  // Pinned in another window: the daemon's cue.
  const deploy = page.locator('[data-testid="gha-workflow-row"][data-workflow="Deploy"]');
  const pinned = page.getByTestId('gha-pane').getByText('Pinned', { exact: true });
  await expect(pinned).toHaveCount(0);
  w.pins = [{ repo: 'acme/shop', workflow_id: 12 }];
  socket!.send(JSON.stringify({ type: 'resource_changed', kind: 'gha_connection', op: 'updated', id: 'g1' }));
  await expect(pinned).toBeVisible();
  // The unpin's cue is lost with the socket: the reconnect catches up.
  w.pins = [];
  const before = hellos;
  await socket!.close();
  await expect.poll(async () => { await pass(page, 5); return hellos; }).toBeGreaterThan(before);
  await expect(pinned).toHaveCount(0);

  // A workflow's open history, when the pane sees a new run of it.
  await deploy.first().click();
  await page.getByRole('tab', { name: 'History' }).click();
  await expect(page.getByTestId('gha-history')).toContainText('deploy no 1');
  w.runs = 2;
  w.newRun = true;
  await pass(page, 20);
  await expect(page.getByTestId('gha-history')).toContainText('deploy no 2');
});

test('argo cd: the open Events, Logs and Diff tabs follow the application', async ({ page }) => {
  await page.route('**/api/v1/jenkins/controllers', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/gha/connections', (r) => r.fulfill({ json: [] }));
  const app = { name: 'shop', project: 'default', sync: 'Synced', health: 'Healthy', images: [], destination: { namespace: 'shop' }, auto_sync: true };
  const event = (reason: string) => ({ type: 'Normal', reason, message: reason + ' happened', count: 1, first_seen: '2026-12-22T10:00:00Z', last_seen: '2026-12-22T10:00:00Z', object: { kind: 'Pod', name: 'shop-1' } });
  let events = [event('Pulled')];
  let lines = [{ text: 'line one' }, { text: 'line two' }];
  let modified = false;
  await page.route('**/api/v1/argocd/**', (r) => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/connections')) return r.fulfill({ json: [{ id: 'a1', name: 'Deploy', url: 'https://argo.example.com', has_token: true, environment: 'dev', allow_private: false, created_at: '', updated_at: '' }] });
    if (path.endsWith('/apps')) return r.fulfill({ json: [app] });
    if (path.endsWith('/events')) return r.fulfill({ json: events });
    if (path.endsWith('/logs')) return r.fulfill({ json: { lines, truncated: false } });
    if (path.endsWith('/diff')) return r.fulfill({ json: [{ kind: 'Service', name: 'shop', namespace: 'shop', hook: false, modified, live: '{"a":1}', desired: modified ? '{"a":2}' : '{"a":1}' }] });
    if (path.endsWith('/tree')) return r.fulfill({ json: { nodes: [{ uid: 'p1', version: 'v1', kind: 'Pod', namespace: 'shop', name: 'shop-1', parents: [], images: [], info: [] }] } });
    if (path.endsWith('/rollouts')) return r.fulfill({ json: [] });
    return r.fulfill({ json: { ...app, history: [], conditions: [], resources: [], external_urls: [], sync_policy: { automated: true, prune: false, self_heal: false } } });
  });
  await openPage(page, 'ci');
  await expect(page.getByTestId('argo-app')).toBeVisible({ timeout: 20_000 });
  await page.getByRole('tab', { name: 'Events' }).click();
  await expect(page.getByText('Pulled happened')).toBeVisible();
  events = [event('Killing'), ...events];
  await pass(page, 35);
  await expect(page.getByText('Killing happened')).toBeVisible();
  await expect(page.getByText('Pulled happened')).toBeVisible();

  await page.getByRole('tab', { name: 'Logs' }).click();
  await expect(page.getByText('line two')).toBeVisible();
  lines = [...lines, { text: 'line three' }];
  await pass(page, 35);
  await expect(page.getByText('line three')).toBeVisible();
  await expect(page.getByText('line one')).toHaveCount(1);

  await page.getByRole('tab', { name: 'Diff' }).click();
  await expect(page.getByText('0 of 1 differ')).toBeVisible();
  modified = true;
  await pass(page, 70);
  await expect(page.getByText('1 of 1 differ')).toBeVisible();
});
