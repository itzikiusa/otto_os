import { expect, test, type Page } from '@playwright/test';
import type { ApiOverviewRequest, ApiRequest } from '../src/lib/api/types/api-client';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.setTimeout(120_000);
test.use({ serviceWorkers: 'block' });
test.beforeEach(async ({ page }) => taskTheme(page));

async function initWorkspace(page: Page, wsId: string) {
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_connhub_filter', 'all');
  }, wsId);
}

test('F1/F2/E9 Connections: first use, failed list never masquerades as empty, partial Kafka error keeps SSH rows usable, filter empty + Retry recover cleanly', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F12 Connections');
  await ctx.dispose();
  await initWorkspace(page, wsId);

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  // 1) Failed /connections load must NEVER show "No connections yet"
  let connMode: 'fail' | 'empty' | 'seeded' = 'fail';
  const sshName = `bastion-${Date.now()}`;
  const sshFixture = {
    id: 'conn-f12-ssh', workspace_id: wsId, name: sshName, kind: 'ssh',
    environment: 'prod', read_only: true, params: { host: 'bastion.invalid', port: 22 },
    section_id: null, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
  };
  // Sections are shared across workspaces. Even an empty section from a
  // sibling test keeps the first-use prompt from appearing after Retry.
  await page.route(`**/api/v1/workspaces/${wsId}/connection-sections`, r =>
    r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.fallback());
  await page.route(`**/api/v1/workspaces/${wsId}/connections`, (r) => {
    if (r.request().method() !== 'GET') return r.continue();
    if (connMode === 'fail') return r.fulfill({ status: 503, json: { message: 'Connections store unavailable' } });
    if (connMode === 'empty') return r.fulfill({ json: [] });
    return r.fulfill({ json: [sshFixture] });
  });
  await page.route(/\/brokers\/clusters$/, (r) =>
    connMode === 'seeded' && failKafka
      ? r.fulfill({ status: 503, json: { error: 'Brokers temporarily unreachable' } })
      : r.fulfill({ json: [] }),
  );
  let failKafka = true;

  await page.goto('/#/connections');
  await expect(page.getByRole('alert').filter({ hasText: 'Couldn’t load connections' })).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('No connections yet')).toHaveCount(0);

  // 2) Retry recovers to genuine first-use empty state with one clear primary CTA
  connMode = 'empty';
  await page.getByRole('alert').filter({ hasText: 'Couldn’t load connections' }).getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByText('No connections yet')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByRole('button', { name: 'New connection' }).first()).toBeVisible();

  // 3) Partial failure via genuine UI Refresh: isolated SSH row stays usable while Kafka /brokers/clusters returns 503
  connMode = 'seeded';
  await page.getByRole('button', { name: 'More actions' }).first().click();
  await page.getByRole('menuitem', { name: 'Refresh connections' }).click();
  const kafkaAlert = page.getByRole('alert').filter({ hasText: 'Couldn’t load Kafka clusters' });
  await expect(kafkaAlert).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.conn-row', { hasText: sshName })).toBeVisible();
  await taskEvidence(page, 'f12-connections-partial', true);

  // 4) Empty filter is distinct from failed source and Clear restores the SSH row
  const search = page.getByRole('combobox', { name: 'Search connections', exact: true });
  await search.fill('zzqqxx-missing-host');
  await expect(page.getByText('No matches')).toBeVisible();
  await page.getByRole('button', { name: 'Clear', exact: true }).click();
  await expect(page.locator('.conn-row', { hasText: sshName })).toBeVisible();

  // 5) Source-specific Retry clears Kafka alert cleanly without losing SSH rows
  failKafka = false;
  await kafkaAlert.getByRole('button', { name: 'Retry' }).click();
  await expect(kafkaAlert).toHaveCount(0);
  await expect(page.locator('.conn-row', { hasText: sshName })).toBeVisible();
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('F1/F2/E9 Database: failed saved-queries never masquerade as empty, Retry recovers cleanly while preserving unsaved SQL draft, and 403 query error stays actionable', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F12 Database');
  const connId = await seedMockDbConnection(ctx, base, wsId, 'Analytics Mock');
  const qRes = await ctx.post(`${base}/api/v1/workspaces/${wsId}/db/saved-queries`, {
    data: { connection_id: connId, name: 'Daily totals', statement: 'SELECT 1 AS total' },
  });
  expect(qRes.ok(), await qRes.text()).toBeTruthy();
  await ctx.dispose();
  await initWorkspace(page, wsId);

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  await mockDbRoutes(page, connId);
  let failSaved = true;
  await page.route(`**/api/v1/workspaces/${wsId}/db/saved-queries`, (r) => {
    if (r.request().method() === 'GET' && failSaved) {
      return r.fulfill({ status: 503, json: { message: 'Saved queries store unavailable' } });
    }
    return r.continue();
  });

  await page.goto(`/#/database/${connId}`);
  const editor = page.locator('.qe-edit .cm-content').first();
  await expect(editor).toBeVisible({ timeout: 25_000 });

  // Type an unsaved SQL draft before interacting with failed Saved tab
  await editor.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText('SELECT 2 AS unsaved_f12_draft');
  await expect(editor).toContainText('unsaved_f12_draft');

  // Switch to Saved tab -> failed read shows Retry, NEVER "No saved queries", and keeps SQL draft intact
  await page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true }).click();
  const savedAlert = page.getByRole('alert').filter({ hasText: 'Couldn’t load saved queries' });
  await expect(savedAlert).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('No saved queries')).toHaveCount(0);
  await expect(editor).toContainText('unsaved_f12_draft');
  await taskEvidence(page, 'f12-db-stale-retry', true);

  // Source-specific Retry recovers saved queries without wiping the unsaved SQL draft
  failSaved = false;
  await savedAlert.getByRole('button', { name: 'Retry' }).click();
  await expect(savedAlert).toHaveCount(0);
  await expect(page.locator('.saved-row', { hasText: 'Daily totals' })).toBeVisible({ timeout: 20_000 });
  await expect(editor).toContainText('unsaved_f12_draft');

  // Denied query execution (403) surfaces an actionable error while keeping the SQL draft editable
  await page.route(`**/connections/${connId}/db/query`, (r) =>
    r.fulfill({ status: 403, json: { code: 'forbidden', message: 'Access denied for this role' } }),
  );
  await page.getByRole('button', { name: /Run/ }).first().click();
  await expect(page.getByText(/Access denied for this role/).first()).toBeVisible({ timeout: 15_000 });
  await expect(editor).toContainText('unsaved_f12_draft');
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('F1/F2/E9 API Client: first use, failed initial load never shows onboarding, stale refresh keeps populated list and unsaved request draft across Retry', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F12 API');
  await ctx.dispose();
  await initWorkspace(page, wsId);

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  // API client uses the app-wide home workspace; isolate all API list endpoints cleanly
  const nowIso = new Date().toISOString();
  const savedReq: ApiRequest = {
    id: 'req-f12-health',
    workspace_id: wsId,
    collection_id: null,
    name: 'Health check',
    method: 'GET',
    url: 'https://example.invalid/health',
    headers: [],
    query: [],
    body_mode: 'none',
    body: '',
    auth: { type: 'none' },
    ssh_connection_id: null,
    extras: null,
    position: 0,
    created_at: nowIso,
    updated_at: nowIso,
  };
  const savedSummary: ApiOverviewRequest = {
    id: savedReq.id,
    name: savedReq.name,
    method: savedReq.method,
    url: savedReq.url,
    collection_id: null,
    auth_type: 'none',
    has_ssh: false,
    agent_authored: false,
    updated_at: nowIso,
    position: 0,
  };
  let reqMode: 'fail' | 'empty' | 'seeded' = 'fail';
  await page.route('**/api/v1/workspaces/*/api-client/collections*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.continue(),
  );
  await page.route('**/api/v1/workspaces/*/api-client/environments*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.continue(),
  );
  await page.route('**/api/v1/workspaces/*/api-client/requests/summaries*', (r) => {
    if (r.request().method() !== 'GET') return r.continue();
    if (reqMode === 'fail') return r.fulfill({ status: 503, json: { message: 'Requests store unavailable' } });
    if (reqMode === 'empty') return r.fulfill({ json: [] });
    return r.fulfill({ json: [savedSummary] });
  });
  await page.route('**/api/v1/workspaces/*/api-client/requests/req-f12-health*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: savedReq }) : r.continue(),
  );

  // 1) Failed initial load of requests must NOT masquerade as first-use onboarding
  await page.goto('/#/api');
  await expect(page.getByRole('alert').filter({ hasText: 'Requests store unavailable' })).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('Create your first request')).toHaveCount(0);

  // 2) Retry recovers to genuine first-use onboarding with clear primary CTA
  reqMode = 'empty';
  await page.getByRole('alert').filter({ hasText: 'Requests store unavailable' }).getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByText('Create your first request')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByRole('button', { name: 'New request' })).toBeVisible();

  // 3) Enter editor via genuine UI flow, populate saved request via Refresh collections, then edit blank draft -> stale refresh fails -> populated tree + Retry + draft preserved
  await page.getByRole('button', { name: 'New request' }).click();
  reqMode = 'seeded';
  await page.getByRole('button', { name: 'Requests actions' }).click();
  await page.getByRole('menuitem', { name: 'Refresh collections' }).click();
  await expect(page.getByText('Health check').first()).toBeVisible({ timeout: 20_000 });
  const urlInput = page.getByLabel('Request URL');
  await expect(urlInput).toBeVisible({ timeout: 15_000 });
  await urlInput.fill('https://example.invalid/unsaved-f12-draft');
  await expect(urlInput).toHaveValue('https://example.invalid/unsaved-f12-draft');

  // Trigger stale refresh failure via Requests pane menu -> Refresh collections while /requests/summaries returns 503
  reqMode = 'fail';
  await page.getByRole('button', { name: 'Requests actions' }).click();
  await page.getByRole('menuitem', { name: 'Refresh collections' }).click();

  const staleAlert = page.getByTestId('load-stale').filter({ hasText: 'Couldn’t refresh requests' });
  await expect(staleAlert).toBeVisible({ timeout: 20_000 });
  await expect(staleAlert).toContainText('Requests store unavailable');
  // Populated saved request AND unsaved draft URL both remain visible & preserved
  await expect(page.getByText('Health check').first()).toBeVisible();
  await expect(urlInput).toHaveValue('https://example.invalid/unsaved-f12-draft');
  await taskEvidence(page, 'f12-api-stale-retry', true);

  // Source-specific Retry clears the stale alert cleanly while preserving the unsaved draft
  reqMode = 'seeded';
  await staleAlert.getByRole('button', { name: 'Retry' }).click();
  await expect(staleAlert).toHaveCount(0);
  await expect(urlInput).toHaveValue('https://example.invalid/unsaved-f12-draft');
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('F1/F2/E9 API Client: selecting saved Health check request populates its URL and edits survive stale refresh plus Retry', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F12 API Saved');
  await ctx.dispose();
  await initWorkspace(page, wsId);

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  const olderIso = '2026-12-01T08:00:00Z';
  const newerIso = '2026-12-01T09:00:00Z';
  const healthReq: ApiRequest = {
    id: 'req-f12-health',
    workspace_id: wsId,
    collection_id: null,
    name: 'Health check',
    method: 'GET',
    url: 'https://example.invalid/health',
    headers: [{ key: 'Accept', value: 'application/json', enabled: true }],
    query: [],
    body_mode: 'none',
    body: '',
    auth: { type: 'none' },
    ssh_connection_id: null,
    extras: null,
    position: 0,
    created_at: olderIso,
    updated_at: olderIso,
  };
  const pingReq: ApiRequest = {
    ...healthReq,
    id: 'req-f12-ping',
    name: 'Status ping',
    url: 'https://example.invalid/ping',
    headers: [],
    query: [],
    position: 1,
    created_at: newerIso,
    updated_at: newerIso,
  };
  const summaries: ApiOverviewRequest[] = [
    {
      id: healthReq.id,
      name: healthReq.name,
      method: healthReq.method,
      url: healthReq.url,
      collection_id: null,
      auth_type: 'none',
      has_ssh: false,
      agent_authored: false,
      updated_at: olderIso,
      position: 0,
    },
    {
      id: pingReq.id,
      name: pingReq.name,
      method: pingReq.method,
      url: pingReq.url,
      collection_id: null,
      auth_type: 'none',
      has_ssh: false,
      agent_authored: false,
      updated_at: newerIso,
      position: 1,
    },
  ];

  let failSummaries = false;
  await page.route('**/api/v1/workspaces/*/api-client/collections*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.continue(),
  );
  await page.route('**/api/v1/workspaces/*/api-client/environments*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.continue(),
  );
  await page.route('**/api/v1/workspaces/*/api-client/requests/summaries*', (r) => {
    if (r.request().method() !== 'GET') return r.continue();
    if (failSummaries) return r.fulfill({ status: 503, json: { message: 'Requests store unavailable' } });
    return r.fulfill({ json: summaries });
  });
  await page.route('**/api/v1/workspaces/*/api-client/requests/req-f12-health*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: healthReq }) : r.continue(),
  );
  await page.route('**/api/v1/workspaces/*/api-client/requests/req-f12-ping*', (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: pingReq }) : r.continue(),
  );

  await page.goto('/#/api');
  const healthRow = page.getByRole('treeitem', { name: /Health check/ });
  await expect(healthRow).toBeVisible({ timeout: 20_000 });

  // Explicitly select Health check in the tree and assert its saved URL populates BEFORE editing
  await healthRow.click();
  const urlInput = page.getByLabel('Request URL');
  await expect(urlInput).toHaveValue('https://example.invalid/health', { timeout: 15_000 });
  await expect(page.locator('.req-tab.active .req-tab-label')).toHaveText('Health check');

  // Edit the saved request URL and trigger a stale refresh failure
  await urlInput.fill('https://example.invalid/health?edited=1');
  await expect(urlInput).toHaveValue('https://example.invalid/health?edited=1');

  failSummaries = true;
  await page.getByRole('button', { name: 'Requests actions' }).click();
  await page.getByRole('menuitem', { name: 'Refresh collections' }).click();

  const staleAlert = page.getByTestId('load-stale').filter({ hasText: 'Couldn’t refresh requests' });
  await expect(staleAlert).toBeVisible({ timeout: 20_000 });
  await expect(staleAlert).toContainText('Requests store unavailable');
  await expect(healthRow).toBeVisible();
  await expect(urlInput).toHaveValue('https://example.invalid/health?edited=1');
  await taskEvidence(page, 'f12-api-saved-detail-stale-retry', true);

  // Retry recovers list cleanly while preserving the saved request's unsaved edits
  failSummaries = false;
  await staleAlert.getByRole('button', { name: 'Retry' }).click();
  await expect(staleAlert).toHaveCount(0);
  await expect(healthRow).toBeVisible();
  await expect(urlInput).toHaveValue('https://example.invalid/health?edited=1');
  await expect(page.locator('.req-tab.active .req-tab-label')).toHaveText('Health check');
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});
