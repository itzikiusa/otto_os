import { test, expect, type Page } from '@playwright/test';
import { openPage, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

const account = { id: 'ux-account', name: 'Cloud review account', region: 'eu-west-1', auth_mode: 'profile', profile: 'review', environment: 'staging', created_by: 'root', created_at: '', updated_at: '' };
const caps = { server_version: 'v1.30.3', metrics_server: true, argo_rollouts: true, argocd: true, checked_at: '' };
const cluster = { id: 'ux-cluster', name: 'Cloud review cluster', source: 'kubeconfig', context_name: 'review', default_namespace: 'default', environment: 'staging', capabilities: caps, created_by: 'root', created_at: '', updated_at: '' };
const pod = { name: 'checkout-api-very-long-production-pod-name-7f8db5b4-abcde', namespace: 'default', kind: 'Pod', status: 'Running', health: 'ok', ready: '1/1', restarts: 0, age_seconds: 600, labels: { app: 'checkout' }, extra: {}, images: ['registry.example.test/checkout:v1'] };
const instance = { instance_id: 'i-review', name: 'checkout-api', state: 'running', type: 't3.small', az: 'eu-west-1a', tags: {}, private_ip: '10.0.0.8' };

async function cloudFixture(page: Page) {
  await page.addInitScript(() => localStorage.setItem('otto_k8s_autorefresh', '0'));
  await page.route('**/api/v1/access/**/capabilities*', r => r.fulfill({ json: { mode: 'legacy', operations: {} } }));
  await page.route('**/api/v1/aws/**', async r => {
    const path = new URL(r.request().url()).pathname;
    if (r.request().method() !== 'GET') return r.fulfill({ status: 403, json: { code: 'forbidden', message: 'Review fixture blocks cloud mutations' } });
    let json: unknown = {};
    if (path.endsWith('/status')) json = { installed: true, version: '2.27.19', install: { state: 'idle' } };
    else if (path.endsWith('/accounts')) json = [account];
    else if (path.endsWith('/regions')) json = { regions: [{ code: 'eu-west-1', name: 'Ireland' }] };
    else if (path.endsWith('/permissions')) json = { services: { s3: 'allowed', sqs: 'allowed', ec2: 'allowed', athena: 'allowed', eks: 'allowed', rds: 'allowed' } };
    else if (path.endsWith('/ec2/instances')) json = { instances: [instance] };
    else if (path.endsWith('/ec2/instances/i-review')) json = { ...instance, raw: { InstanceId: instance.instance_id } };
    else if (path.endsWith('/metrics')) json = { namespace: 'AWS/EC2', dim_name: 'InstanceId', dim_value: 'i-review', range: '1h', period_seconds: 60, start: '', end: '', series: [] };
    else if (path.endsWith('/s3/buckets')) json = { buckets: [{ name: 'review-artifacts', creation_date: '2026-09-01' }] };
    else if (path.endsWith('/sqs/queues')) json = { queues: [] };
    else if (path.endsWith('/eks/clusters')) json = { clusters: [] };
    else if (path.endsWith('/rds/instances')) json = { instances: [] };
    else if (path.endsWith('/workgroups')) json = { workgroups: [] };
    else if (path.endsWith('/databases')) json = { databases: [] };
    else if (path.endsWith('/history')) json = { executions: [] };
    else if (path.endsWith('/discover')) json = { profiles: [] };
    return r.fulfill({ json });
  });
  await page.route('**/api/v1/k8s/**', async r => {
    const path = new URL(r.request().url()).pathname;
    if (r.request().method() !== 'GET') return r.fulfill({ status: 403, json: { code: 'forbidden', message: 'Review fixture blocks cluster mutations' } });
    let json: unknown = {};
    if (path.endsWith('/status')) json = { kubectl: { installed: true, version: '1.30.3' }, k9s: { installed: true, version: '0.32.5' } };
    else if (path.endsWith('/clusters')) json = [cluster];
    else if (path.endsWith('/capabilities')) json = caps;
    else if (path.endsWith('/namespaces')) json = { namespaces: Array.from({ length: 90 }, (_, i) => ({ name: i ? `namespace-${String(i).padStart(3, '0')}` : 'default', status: 'Active' })) };
    else if (path.endsWith('/resources')) json = { kind: 'pods', items: [pod], has_metrics: false };
    else if (path.endsWith('/resource')) json = { manifest: { metadata: { name: pod.name }, spec: { containers: [{ name: 'app' }] } }, describe: 'Name: ' + pod.name, events: [] };
    else if (path.endsWith('/containers')) json = { containers: [{ name: 'app', image: 'checkout:v1', ready: true, state: 'running', restarts: 0, init: false }] };
    else if (path.endsWith('/logs')) return r.fulfill({ contentType: 'text/plain', body: 'checkout started\nrequest complete\n' });
    return r.fulfill({ json });
  });
}

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);
test.beforeEach(async ({ page }) => cloudFixture(page));

const status = { cluster_id: 'ux-cluster', last_cycle_at: '2026-09-25T12:00:00Z', last_ok_at: '2026-09-25T12:00:00Z', last_error: '', transport_used: 'api', metrics_server: 'ok', pods_seen: 3, pods_scraped: 3, pods_failed: 0, cycle_ms: 240 };
const restartCounts = { oom: 0, crash: 1, probe: 0, unknown: 0 };
function workload(name: string) {
  return { namespace: 'default', workload: name, kind: 'Deployment', pods: 2, ready: 2, mem_bytes: 512000000, mem_limit: 1024000000, mem_pct: 50, mem_avg: 256000000, mem_max: 280000000, mem_max_pod: name + '-pod', mem_sampled: 2, pods_detail: [], mem_trend_pct: 12, restarts: restartCounts, churn_planned: 1, churn_unknown: 0, rps: 24, err_pct: 0.1, err_pct_baseline: 0.1, rps_baseline: 20, latency_kind: 'p95', latency_ms: 70, latency_baseline_ms: 60, versions: ['v2.4.0'], crashloop: 0, spark: { mem: [1, 2, 3], rps: [3, 2, 4] } };
}
function event(name: string, kind = 'crash') {
  return { ts: '2026-09-25 12:00:00', namespace: 'default', workload: name, pod: name + '-pod', container: 'app', kind: 'restart', class: kind, reason: 'Restarted', exit_code: 1, detail: { prev_restarts: 0, next_restarts: 1 }, actor: '' };
}
/** Resolves once a request matching `match` finishes OR fails. The monitor
 *  aborts a superseded fetch, and an aborted request never has a response, so
 *  `waitForResponse` would hang. Arm it BEFORE the action that supersedes. */
function requestSettled(page: Page, match: (url: string) => boolean): Promise<void> {
  return new Promise(resolve => {
    const on = (req: { url(): string }) => {
      if (!match(req.url())) return;
      page.off('requestfinished', on); page.off('requestfailed', on); resolve();
    };
    page.on('requestfinished', on); page.on('requestfailed', on);
  });
}
async function monitoring(page: Page) {
  await page.route('**/monitor/workloads?*', r => r.fulfill({ json: { window: '1h', step_secs: 60, enabled: true, status, namespaces: ['default', 'payments'], workloads: [workload('checkout-api'), workload('billing-worker')] } }));
  await page.route('**/monitor/events?*', r => r.fulfill({ json: [event('checkout-api')] }));
  await page.route('**/monitor/series?*', r => r.fulfill({ json: { metric: new URL(r.request().url()).searchParams.get('metric'), kind: 'gauge', step_secs: 60, points: [{ t: '2026-09-25T12:00:00Z', v: 200 }, { t: '2026-09-25T12:01:00Z', v: 260 }] } }));
}

test('monitor workload expansion and sorting work from the keyboard', async ({ page }) => {
  await monitoring(page);
  await openPage(page, 'kubernetes/monitor/ux-cluster/workloads');
  const toggle = page.getByRole('button', { name: 'checkout-api', exact: true });
  await expect(toggle).toBeVisible();
  await toggle.focus(); await page.keyboard.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByTestId('k8s-monitor-pods')).toBeVisible();
  await page.getByRole('button', { name: 'Workload', exact: true }).focus();
  await page.keyboard.press('Enter');
  await expect(page.locator('.wl-row').first()).toContainText('billing-worker');
});

test('monitor events ignore a previous filter response', async ({ page }) => {
  await monitoring(page);
  let release!: () => void;
  const gate = new Promise<void>(r => { release = r; });
  let requested = false;
  await page.route('**/monitor/events?*', async r => {
    const cls = new URL(r.request().url()).searchParams.get('class');
    if (cls === 'oom') { requested = true; await gate; }
    // The superseded fetch may already be aborted by the time it is answered.
    await r.fulfill({ json: [event(cls === 'oom' ? 'old-oom-workload' : 'current-crash-workload', cls || 'crash')] }).catch(() => {});
  });
  await openPage(page, 'kubernetes/monitor/ux-cluster/events');
  await page.getByLabel('Event class').selectOption('oom');
  await expect.poll(() => requested).toBe(true);
  const stale = requestSettled(page, url => url.includes('/monitor/events?') && url.includes('class=oom'));
  await page.getByLabel('Event class').selectOption('crash');
  await expect(page.getByTestId('k8s-monitor-events')).toContainText('current-crash-workload');
  release(); await stale; await page.evaluate(() => new Promise(requestAnimationFrame));
  await expect(page.getByTestId('k8s-monitor-events')).not.toContainText('old-oom-workload');
});

test('monitor trends ignore a previously expanded workload response', async ({ page }) => {
  await monitoring(page);
  let release!: () => void;
  const gate = new Promise<void>(r => { release = r; });
  let requested = 0;
  await page.route('**/monitor/series?*', async r => {
    const query = new URL(r.request().url()).searchParams;
    if (query.get('workload') === 'checkout-api') { requested++; await gate; }
    // The superseded fetches may already be aborted by the time they are answered.
    await r.fulfill({ json: { metric: query.get('workload') === 'checkout-api' ? 'old-workload-metric' : 'current-workload-metric', kind: 'gauge', step_secs: 60, points: [{ t: '2026-09-25T12:00:00Z', v: 200 }] } }).catch(() => {});
  });
  await openPage(page, 'kubernetes/monitor/ux-cluster/workloads');
  await page.locator('.wl-row').filter({ hasText: 'checkout-api' }).click();
  await expect.poll(() => requested).toBe(2);
  const stale = requestSettled(page, url => url.includes('/monitor/series?') && url.includes('workload=checkout-api'));
  await page.locator('.wl-row').filter({ hasText: 'billing-worker' }).click();
  await expect(page.locator('.detail')).toContainText('current-workload-metric');
  release(); await stale; await page.evaluate(() => new Promise(requestAnimationFrame));
  await expect(page.locator('.detail')).not.toContainText('old-workload-metric');
});

test('monitor failed trends show an inline retry and recover', async ({ page }) => {
  await monitoring(page);
  let failed = true;
  await page.route('**/monitor/series?*', r => failed ? r.fulfill({ status: 503, json: { code: 'upstream', message: 'Synthetic collector unavailable' } }) : r.fulfill({ json: { metric: 'recovered-metric', kind: 'gauge', step_secs: 60, points: [] } }));
  await openPage(page, 'kubernetes/monitor/ux-cluster/workloads');
  await page.locator('.wl-row').filter({ hasText: 'checkout-api' }).click();
  const workloads = page.getByTestId('k8s-monitor-workloads');
  await expect(workloads.getByText("Couldn’t load trends")).toBeVisible();
  failed = false;
  await workloads.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.locator('.detail')).toContainText('recovered-metric');
});

for (const variant of [
  { name: 'native-light', theme: 'native', scheme: 'light', width: 1440, height: 900 },
  { name: 'native-dark', theme: 'native', scheme: 'dark', width: 1440, height: 900 },
  { name: 'warm-light-phone', theme: 'warm', scheme: 'light', width: 375, height: 812 },
  { name: 'warm-dark-tablet-rtl', theme: 'warm', scheme: 'dark', width: 834, height: 1112 },
  { name: 'pro-dark', theme: 'pro-dark', scheme: 'dark', width: 1440, height: 900 },
]) {
  test(`loaded monitoring inspection ${variant.name}`, async ({ page }) => {
    await page.setViewportSize(variant);
    await page.addInitScript(v => {
      localStorage.setItem('otto_theme', v.theme); localStorage.setItem('otto_scheme', v.scheme);
      localStorage.setItem('otto_direction', v.name.includes('rtl') ? 'rtl' : 'ltr');
    }, variant);
    await monitoring(page);
    await openPage(page, 'kubernetes/monitor/ux-cluster/workloads');
    await expect(page.locator('.wl-row')).toHaveCount(2);
    await expectFullyInViewport(page, page.getByRole('radio', { name: '7d', exact: true }));
    await page.screenshot({ path: `/tmp/otto-ux-r3-cloud-${variant.name}-workloads.png` });
    await page.getByLabel('Filter workloads').fill('checkout');
    await expect(page.locator('.wl-row')).toHaveCount(1);
    await expectNoHorizontalOverflow(page);
    await page.getByTestId('k8s-monitor-tab-events').click();
    await expect(page.getByTestId('k8s-monitor-events')).toContainText('checkout-api');
    await page.screenshot({ path: `/tmp/otto-ux-r3-cloud-${variant.name}-events.png` });
    await expectNoHorizontalOverflow(page);
    const clipped = await page.locator('.timeline').evaluate(el => el.scrollWidth > el.clientWidth + 1);
    expect(clipped).toBe(false);
    const overlaps = await page.locator('.timeline li').first().evaluate(el => {
      const range = document.createRange();
      range.selectNodeContents(el.querySelector('.tclass')!);
      const a = range.getBoundingClientRect();
      const b = el.querySelector('.twl')!.getBoundingClientRect();
      return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
    });
    expect(overlaps).toBe(false);
  });
}

test('S3 pagination preserves rows and CSV and binary previews', async ({ page }) => {
  let secondPage = false;
  await page.route('**/s3/buckets/review-artifacts/objects*', r => {
    const more = new URL(r.request().url()).searchParams.get('token');
    secondPage ||= more === 'next-page';
    return r.fulfill({ json: { prefix: '', prefixes: [], objects: [{ key: more ? 'archive.bin' : 'report.csv', size: 128, last_modified: '2026-09-25T12:00:00Z', storage_class: 'STANDARD' }], is_truncated: !more, next_token: more ? null : 'next-page' } });
  });
  await page.route('**/s3/buckets/review-artifacts/preview?*', r => {
    const binary = new URL(r.request().url()).searchParams.get('key') === 'archive.bin';
    return r.fulfill({ json: { binary, text: binary ? null : 'name,count\ncheckout,12\nbilling,8', content_type: binary ? 'application/octet-stream' : 'text/csv', truncated: false } });
  });
  await openPage(page, 'aws/ux-account/s3/review-artifacts');
  await expect(page.getByText('review-artifacts', { exact: true })).toHaveCount(1);
  await expect(page.getByRole('navigation', { name: 'Prefix' }).getByRole('button', { name: 'review-artifacts' })).toBeVisible();
  await page.getByRole('button', { name: 'Load more', exact: true }).click();
  await expect.poll(() => secondPage).toBe(true);
  await expect(page.getByRole('row').filter({ hasText: 'report.csv' })).toHaveCount(1);
  // One click opens the preview (a sheet beside the accounts pane at 1280).
  await page.getByRole('row').filter({ hasText: 'report.csv' }).click();
  await expect(page.getByRole('cell', { name: 'checkout', exact: true })).toBeVisible();
  const csv = page.getByTestId('aws-s3-preview');
  await expect(csv.locator('tbody tr')).toHaveCount(2);
  await expect(csv.getByText('2 rows', { exact: true })).toBeVisible();
  await expectFullyInViewport(page, csv.getByRole('button', { name: 'Close Object preview' }));
  await page.screenshot({ path: test.info().outputPath('s3-report.png'), animations: 'disabled' });
  await csv.getByRole('button', { name: 'Raw', exact: true }).click();
  await expect(csv.locator('pre')).toContainText('name,count');
  await expect(csv.getByText('2 rows', { exact: true })).toBeHidden();
  await page.getByRole('button', { name: 'Close Object preview' }).click();
  await page.getByRole('row').filter({ hasText: 'archive.bin' }).click();
  // Binary objects get no inline render — the note names the type and offers Download.
  const preview = page.getByTestId('aws-s3-preview');
  await expect(preview.getByText('No preview for this type (application/octet-stream).', { exact: true })).toBeVisible();
  await expect(preview.locator('.pv-note').getByRole('button', { name: 'Download', exact: true })).toBeVisible();
});

test('S3 CSV preview excludes the header and only announces a limit when more rows exist', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_scheme', 'dark'));
  const counts = [0, 1, 200, 201];
  await page.route('**/s3/buckets/review-artifacts/objects*', r => r.fulfill({ json: {
    prefix: '', prefixes: [], is_truncated: false,
    objects: counts.map(n => ({ key: `report-${n}.csv`, size: 2048, last_modified: '2026-09-25T12:00:00Z', storage_class: 'STANDARD' })),
  } }));
  await page.route('**/s3/buckets/review-artifacts/preview?*', r => {
    const key = new URL(r.request().url()).searchParams.get('key')!;
    const n = Number(key.match(/\d+/)?.[0]);
    return r.fulfill({ json: { binary: false, text: 'id\n' + '1\n'.repeat(n), content_type: 'text/csv', truncated: false } });
  });
  await openPage(page, 'aws/ux-account/s3/review-artifacts');
  const preview = page.getByTestId('aws-s3-preview');
  for (const n of counts) {
    await page.getByRole('row').filter({ hasText: `report-${n}.csv` }).click();
    const label = n === 1 ? '1 row' : n > 200 ? 'First 200 rows' : `${n} rows`;
    await expect(preview.getByText(label, { exact: true })).toBeVisible();
    await expect(preview.locator('tbody tr')).toHaveCount(Math.min(n, 200));
    await expectFullyInViewport(page, preview.getByRole('button', { name: 'Close Object preview' }));
    if (n === 1) await page.screenshot({ path: test.info().outputPath('s3-phone.png'), animations: 'disabled' });
    await expectNoHorizontalOverflow(page);
    await preview.getByRole('button', { name: 'Close Object preview' }).click();
  }
});

test('CloudWatch populated charts recover after refresh and select a new range', async ({ page }) => {
  let failed = false;
  let lastRange = '';
  await page.route('**/metrics?*', r => {
    lastRange = new URL(r.request().url()).searchParams.get('range') || '';
    if (failed) return r.fulfill({ status: 503, json: { code: 'upstream', message: 'Synthetic CloudWatch unavailable' } });
    return r.fulfill({ json: { namespace: 'AWS/EC2', dim_name: 'InstanceId', dim_value: 'i-review', range: lastRange, period_seconds: 60, start: '2026-09-25T12:00:00Z', end: '2026-09-25T12:03:00Z', series: [{ id: 'cpu', metric: 'CPUUtilization', stat: 'Average', unit: 'percent', label: 'CPU', points: [12, 24, 36].map((v, i) => ({ t: `2026-09-25T12:0${i}:00Z`, v })), current: 36, min: 12, max: 36, sum: 72, avg: 24 }] } });
  });
  await openPage(page, 'aws/ux-account/ec2');
  await page.getByRole('row').filter({ hasText: 'checkout-api' }).click();
  await page.getByRole('tab', { name: 'Metrics', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'CPU utilization' })).toBeVisible();
  failed = true;
  await page.getByRole('button', { name: 'Refresh metrics' }).click();
  await expect(page.getByText('Showing the last successful load', { exact: false })).toBeVisible();
  failed = false;
  await page.getByRole('radio', { name: '24h', exact: true }).click();
  await expect.poll(() => lastRange).toBe('24h');
  await expect(page.getByText('Showing the last successful load', { exact: false })).toBeHidden();
  await expect(page.getByRole('heading', { name: 'CPU utilization' })).toBeVisible();
  await page.screenshot({ path: '/tmp/otto-ux-r3-cloud-cloudwatch.png' });
});

async function fleet(page: Page) {
  await page.route('**/monitor/fleet/filters?*', r => r.fulfill({ json: { window: '24h', clusters: [{ ...cluster, rows: 3 }], namespaces: [{ cluster_id: cluster.id, namespace: 'default' }], workloads: [{ cluster_id: cluster.id, namespace: 'default', workload: 'checkout-api' }], pods: [{ cluster_id: cluster.id, namespace: 'default', workload: 'checkout-api', pod: 'checkout-pod' }] } }));
  await page.route('**/monitor/fleet/table?*', r => {
    const q = new URL(r.request().url()).searchParams;
    const grouped = q.get('group') === 'pod';
    return r.fulfill({ json: { window: '24h', group: grouped ? 'pod' : 'workload', sort: 'restarts', dir: 'desc', offset: 0, total: 1, rows: [{ cluster, cluster_id: cluster.id, namespace: 'default', workload: 'checkout-api', pod: grouped ? 'checkout-pod' : '', pods: 1, restarts: restartCounts, churn: 1, mem_last: 240000000, mem_avg: 230000000, mem_max: 270000000, rps: 24, err_pct: 0.1, latency_kind: 'p95', latency_ms: 70 }] } });
  });
  await page.route('**/monitor/fleet/series?*', r => r.fulfill({ json: { window: '24h', metric: new URL(r.request().url()).searchParams.get('metric'), unit: 'count', by: 'cluster', step_secs: 60, series: [{ key: cluster.id, label: cluster.name, points: [2, 4, 3].map((v, i) => ({ t: `2026-09-25T12:0${i}:00Z`, v })) }] } }));
  // perf K8s: the overview reads every chart in one batch call.
  await page.route('**/monitor/fleet/series/batch?*', r => r.fulfill({ json: { series: Object.fromEntries((new URL(r.request().url()).searchParams.get('metrics') ?? '').split(',').filter(Boolean).map(metric => [metric, { window: '24h', metric, unit: 'count', by: 'cluster', step_secs: 60, series: [{ key: cluster.id, label: cluster.name, points: [2, 4, 3].map((v, i) => ({ t: `2026-09-25T12:0${i}:00Z`, v })) }] }])) } }));
  await page.route('**/monitor/fleet/events?*', r => r.fulfill({ json: { window: '24h', sort: 'ts', dir: 'desc', total: 1, offset: 0, rows: [{ ...event('checkout-api'), cluster, cluster_id: cluster.id }] } }));
}

test('fleet keyboard drill-down reaches pod events and clear restores all workloads', async ({ page }) => {
  await fleet(page);
  await openPage(page, 'kubernetes/monitor/fleet/table');
  const workloadButton = page.getByRole('button', { name: 'Show pods for checkout-api', exact: true });
  await expect(workloadButton).toBeVisible();
  await workloadButton.focus(); await page.keyboard.press('Enter');
  await expect(page.getByRole('radio', { name: 'Pods', exact: true })).toHaveAttribute('aria-checked', 'true');
  const podButton = page.getByRole('button', { name: 'Show events for checkout-pod', exact: true });
  await podButton.focus(); await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/fleet\/events/);
  await expect(page.getByLabel('Pod', { exact: true })).toHaveValue('checkout-pod');
  await page.getByTestId('k8s-fleet-clear').click();
  await expect(page.getByLabel('Workload', { exact: true })).toHaveValue('');
  await page.getByTestId('k8s-fleet-tab-overview').click();
  await expect(page.getByTestId('k8s-fleet-kpis')).toContainText('24.0/s');
  await expect(page.getByTestId('k8s-fleet-charts').locator('.chart')).toHaveCount(5);
  await page.screenshot({ path: '/tmp/otto-ux-r3-cloud-fleet-desktop.png' });
  await page.setViewportSize({ width: 375, height: 812 });
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: '/tmp/otto-ux-r3-cloud-fleet-phone.png' });
});

test('phone event classification and resource identity occupy separate readable tracks', async ({ page }) => {
  await monitoring(page);
  await page.setViewportSize({ width: 375, height: 812 });
  await openPage(page, 'kubernetes/monitor/ux-cluster/events');
  const row = page.locator('.timeline li').first();
  await expect(row).toContainText('checkout-api');
  const overlaps = await row.evaluate(el => {
    const range = document.createRange();
      range.selectNodeContents(el.querySelector('.tclass')!);
      const a = range.getBoundingClientRect();
    const b = el.querySelector('.twl')!.getBoundingClientRect();
    return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
  });
  expect(overlaps).toBe(false);
});

test('AWS account shortcuts and actions have touch-sized targets on a tablet', async ({ page }) => {
  await page.setViewportSize({ width: 820, height: 900 });
  await openPage(page, 'aws');
  const card = page.getByTestId('aws-account-card');
  await expect(card).toBeVisible();
  const targets = card.locator('a.perm, button');
  await expect(targets).toHaveCount(10);
  const small = await targets.evaluateAll(nodes => nodes.filter(node => {
    const rect = node.getBoundingClientRect();
    return rect.height < 36 || rect.width < 36;
  }).map(node => node.getAttribute('aria-label') ?? node.textContent));
  expect(small).toEqual([]);
  await expectNoHorizontalOverflow(page);
  await card.getByRole('button', { name: 'Open', exact: true }).click();
  await expect(page).toHaveURL(/#\/aws\/ux-account\/s3/);
});

test('Kubernetes logs distinguish a pod total from a measured container zero', async ({ page }) => {
  await page.route('**/resources?*', r => r.fulfill({ json: { kind: 'pods', items: [{ ...pod, restarts: 14 }], has_metrics: false } }));
  await page.route('**/resource?*', r => r.fulfill({ json: { manifest: {
    metadata: { name: pod.name }, spec: { containers: [{ name: 'app' }, { name: 'proxy' }] },
    status: { containerStatuses: [{ name: 'proxy', restartCount: 0 }] },
  } } }));
  await openPage(page, `kubernetes/ux-cluster/pods/default/${pod.name}`);
  const drawer = page.getByTestId('k8s-drawer');
  await drawer.getByRole('tab', { name: 'Logs', exact: true }).click();
  const badge = drawer.locator('.instance span');
  const container = drawer.getByRole('combobox', { name: 'Container', exact: true });
  await expect(badge).toHaveText('Current instance · 14 pod restarts');
  await container.selectOption('proxy');
  await expect(badge).toHaveText('Current instance · 0 restarts');
  await page.setViewportSize({ width: 390, height: 844 });
  await container.selectOption('app');
  await expect(badge).toHaveText('Current instance · 14 pod restarts');
  await expectFullyInViewport(page, badge);
  await expectNoHorizontalOverflow(page);
});

test('Kubernetes log exports follow the filter and a previous log switches back to current', async ({ page }) => {
  await page.route('**/resource?*', r => r.fulfill({ json: { manifest: {
    metadata: { name: pod.name }, spec: { containers: [{ name: 'app' }] },
    status: { containerStatuses: [{ name: 'app', restartCount: 14, ready: true }] },
  } } }));
  await page.route('**/logs?*', r => r.fulfill({ contentType: 'text/plain', body: new URL(r.request().url()).searchParams.get('previous') === 'true' ? 'previous crash\n' : 'current output\n' }));
  await openPage(page, `kubernetes/ux-cluster/pods/default/${pod.name}`);
  const drawer = page.getByTestId('k8s-drawer');
  const logs = drawer.getByRole('tab', { name: 'Logs', exact: true });
  await logs.click();
  await expect(drawer).toContainText('current output');
  await expect(drawer).toContainText('14 restarts');
  const download = drawer.getByRole('button', { name: 'Download logs' });
  await drawer.getByLabel('Search logs').fill('missing');
  await expect(drawer).toContainText('No matching lines');
  await expect(download).toBeDisabled();
  await expect(drawer.getByRole('button', { name: 'Copy logs' })).toBeDisabled();
  await drawer.getByRole('button', { name: 'Clear search' }).click();
  await expect(download).toBeEnabled();
  await expect(download).toHaveAttribute('title', 'Download 1 line');
  await drawer.getByRole('button', { name: 'Previous', exact: true }).click();
  await expect(drawer).toContainText('previous crash');
  await drawer.getByRole('button', { name: 'View current logs' }).click();
  await expect(drawer).toContainText('current output');
  await page.route('**/logs?*', r => r.fulfill({ status: 404, json: {
    code: 'unavailable', message: 'previous terminated container app not found',
  } }), { times: 1 });
  await drawer.getByRole('button', { name: 'Previous', exact: true }).click();
  await expect(drawer.locator('.err-wrap')).toBeVisible();
  await drawer.getByRole('button', { name: 'View current logs' }).click();
  await expect(drawer).toContainText('current output');
  await page.setViewportSize({ width: 1440, height: 900 });
  const oldWidth = await drawer.evaluate(el => el.clientWidth);
  await drawer.getByRole('button', { name: 'Expand logs' }).click();
  await expect.poll(() => drawer.evaluate(el => el.clientWidth)).toBeGreaterThan(oldWidth);
  await drawer.getByRole('button', { name: 'Restore split view' }).click();
  for (const width of [1360, 834, 390]) {
    await page.setViewportSize({ width, height: 844 });
    await drawer.getByRole('button', { name: 'All detail views' }).click();
    await page.getByRole('menuitemcheckbox', { name: 'Events' }).click();
    await expect(drawer.getByRole('tab', { name: 'Events' })).toHaveAttribute('aria-selected', 'true');
    await drawer.getByRole('tab', { name: 'Events' }).press('ArrowRight');
    await expect(logs).toHaveAttribute('aria-selected', 'true');
    await expectFullyInViewport(page, logs);
    await expect(drawer.locator('.instance')).toContainText('14 restarts');
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: test.info().outputPath('worker-' + width + '.png'), animations: 'disabled' });
    await logs.press('ArrowRight');
    const terminal = drawer.getByRole('tab', { name: 'Terminal', exact: true });
    await expect(terminal).toHaveAttribute('aria-selected', 'true');
    await expectFullyInViewport(page, terminal);
  }
});

test('mobile S3 source identifies the bucket and multiline records stay aligned', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/s3/buckets/*/objects*', r => r.fulfill({ json: {
    prefix: '', prefixes: [], is_truncated: false,
    objects: [{ key: '2026/report.csv', size: 128, last_modified: '2026-09-25T12:00:00Z', storage_class: 'STANDARD' }],
  } }));
  await page.route('**/s3/buckets/*/preview?*', r => r.fulfill({ json: { binary: false, text: 'id,name,amount\r\n1,"north\r\nwest",15.5\r\n2,east,6.75', content_type: 'text/csv', truncated: false } }));
  for (const bucket of ['review-artifacts', 'other-artifacts']) {
    await openPage(page, 'aws/ux-account/s3/' + bucket);
    await page.getByRole('row').filter({ hasText: 'report.csv' }).click();
    const panel = page.getByTestId('aws-s3-preview');
    await expect(panel.locator('summary')).toContainText('Cloud review account · ' + bucket);
    await panel.locator('summary').click();
    await expect(panel.getByText('2026/report.csv', { exact: true })).toBeVisible();
    await expect(panel.locator('tbody tr')).toHaveCount(2);
    await expect(panel.locator('tbody tr').first().locator('td').nth(2)).toHaveText('15.5');
    await expectNoHorizontalOverflow(page);
  }
});

for (const status of [403, 409]) {
  test(`S3 delayed ${status} retains the original upload destination`, async ({ page }) => {
    let resolvePending!: () => void;
    const pending = new Promise<void>(resolve => { resolvePending = resolve; });
    let resolveStart!: () => void;
    const start = new Promise<void>(resolve => { resolveStart = resolve; });
    await page.route('**/s3/buckets/*/objects*', r => r.fulfill({ json: { prefix: '', objects: [], prefixes: [], is_truncated: false } }));
    await page.route('**/s3/buckets/review-artifacts/object?*', async r => {
      resolveStart();
      await pending;
      await r.fulfill({ status, json: { code: 'upload_error', message: 'Denied by original bucket' } });
    });
    await openPage(page, 'aws/ux-account/s3/review-artifacts');
    await page.getByLabel('Files to upload').setInputFiles({ name: 'demo.csv', mimeType: 'text/csv', buffer: Buffer.from('field') });
    await start;
    await page.evaluate(() => { location.hash = '#/aws/ux-account/s3/other-artifacts'; });
    await expect(page.getByRole('navigation', { name: 'Prefix' })).toContainText('other-artifacts');
    resolvePending();
    if (status === 403) {
      await expect(page.locator('.toast').filter({ hasText: 'review-artifacts on Cloud review account' })).toBeVisible();
    } else {
      const prompt = page.getByRole('dialog');
      await expect(prompt).toContainText('s3://review-artifacts/demo.csv');
      await expect(prompt).toContainText('Cloud review account');
      await prompt.getByRole('button', { name: 'Cancel' }).click();
    }
    await expect(page.getByRole('button', { name: 'Upload', exact: true })).toBeEnabled();
  });
}
