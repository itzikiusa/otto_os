import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// Only workspace bootstrap uses the isolated throwaway daemon. Every connection
// profile, section, and broker cluster is synthetic in-memory fixture data; all
// writes and implicit connection/engine calls are blocked and asserted empty.
test.use({ serviceWorkers: 'block' });

interface SyntheticProfile {
  id: string;
  workspace_id: string;
  section_id: string | null;
  name: string;
  kind: 'postgres' | 'mysql' | 'clickhouse' | 'redis' | 'ssh';
  environment: 'staging' | 'dev' | 'prod';
  read_only: boolean;
  position: number;
  params: { host: string; port: number; user?: string; db?: string; database?: string };
}

let workspaceId = '';

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base, 'Connections Search Return');
  await ctx.dispose();
});

function buildFixture(wsId: string): {
  profiles: SyntheticProfile[];
  clusters: Record<string, unknown>[];
} {
  const base = { workspace_id: wsId, section_id: null, read_only: false, position: 0 };
  const profiles: SyntheticProfile[] = [
    {
      ...base,
      id: 'conn-stg-pg',
      name: 'staging postgres',
      kind: 'postgres',
      environment: 'staging',
      params: { host: 'pg-stg.invalid', port: 5432, user: 'readonly', database: 'shop' },
    },
    {
      ...base,
      id: 'conn-stg-mysql',
      name: 'staging mysql',
      kind: 'mysql',
      environment: 'staging',
      params: { host: 'mysql-stg.invalid', port: 3306, user: 'readonly', database: 'orders' },
    },
    {
      ...base,
      id: 'conn-stg-wh-0',
      name: 'staging warehouse replica 0',
      kind: 'postgres',
      environment: 'staging',
      params: { host: 'wh0-stg.invalid', port: 5432, user: 'readonly', database: 'warehouse' },
    },
    {
      ...base,
      id: 'conn-stg-wh-1',
      name: 'staging warehouse replica 1',
      kind: 'postgres',
      environment: 'staging',
      params: { host: 'wh1-stg.invalid', port: 5432, user: 'readonly', database: 'warehouse' },
    },
    {
      ...base,
      id: 'conn-stg-wh-2',
      name: 'staging warehouse replica 2',
      kind: 'mysql',
      environment: 'staging',
      params: { host: 'wh2-stg.invalid', port: 3306, user: 'readonly', database: 'warehouse' },
    },
    {
      ...base,
      id: 'conn-stg-redis',
      name: 'staging cache redis',
      kind: 'redis',
      environment: 'staging',
      params: { host: 'redis-stg.invalid', port: 6379, db: '0' },
    },
    {
      ...base,
      id: 'conn-bastion',
      name: 'ops bastion ssh',
      kind: 'ssh',
      environment: 'dev',
      params: { host: 'bastion.invalid', port: 22, user: 'ops' },
    },
    {
      ...base,
      id: 'conn-analytics',
      name: 'analytics clickhouse',
      kind: 'clickhouse',
      environment: 'staging',
      read_only: true,
      params: { host: 'analytics.invalid', port: 8123, user: 'analyst', database: 'metrics' },
    },
  ];
  const clusters = [
    {
      id: 'cluster-stg-events',
      workspace_id: wsId,
      section_id: null,
      name: 'staging events kafka',
      environment: 'staging',
      bootstrap_servers: 'kafka-stg.invalid:9092',
      security_protocol: 'plaintext',
      read_only: true,
    },
  ];
  return { profiles, clusters };
}

async function setupConnections(page: Page, viewport: { width: number; height: number }) {
  await taskTheme(page);
  await page.setViewportSize(viewport);
  const { profiles, clusters } = buildFixture(workspaceId);
  const writes: string[] = [];
  const implicitOpens: string[] = [];
  let allowExplicitOpenId: string | null = null;
  const explicitTargetCalls: string[] = [];

  await page.addInitScript((wsId: string) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_connhub_filter', 'all');
    localStorage.removeItem('otto_db_open');
  }, workspaceId);

  await page.route('**/api/v1/**', (route) => {
    const req = route.request();
    const method = req.method();
    const url = new URL(req.url());
    const normalized = url.pathname.slice('/api/v1'.length).replace(/^\/workspaces\/[^/]+/, '');

    if (!['GET', 'HEAD', 'OPTIONS'].includes(method)) {
      writes.push(`${method} ${normalized}`);
      return route.abort();
    }

    if (normalized === '/connections') return route.fulfill({ json: profiles });
    if (normalized === '/connection-sections') return route.fulfill({ json: [] });
    if (normalized === '/brokers/clusters') return route.fulfill({ json: clusters });

    const isConnOp =
      /^\/connections\/[^/]+(?:\/|$)/.test(normalized) ||
      /^\/brokers\/clusters\/[^/]+(?:\/|$)/.test(normalized) ||
      /^\/ssh\/[^/]+(?:\/|$)/.test(normalized);

    if (isConnOp) {
      if (allowExplicitOpenId && normalized.includes(`/${allowExplicitOpenId}/`)) {
        explicitTargetCalls.push(`${method} ${normalized}`);
        if (normalized.endsWith('/capabilities')) {
          return route.fulfill({
            json: {
              engine: 'mysql',
              sql: true,
              joins: true,
              transactions: false,
              multi_statement: true,
              cancel: true,
              explain: true,
              default_port: 3306,
              schema_levels: ['database', 'table', 'column'],
              query_language: 'sql',
            },
          });
        }
        if (normalized.endsWith('/schema')) {
          return route.fulfill({
            json: [{ id: 'db:orders', label: 'orders', kind: 'database', has_children: true }],
          });
        }
        return route.fulfill({ json: [] });
      }
      implicitOpens.push(`${method} ${normalized}`);
      return route.abort();
    }

    return route.continue();
  });

  await page.goto('/#/connections');
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await expect(search).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.conn-row')).toHaveCount(profiles.length + clusters.length);

  const row = (id: string) => page.locator(`.conn-row[data-connection-id="${id}"]`);

  async function goHomeViaPalette(): Promise<void> {
    await page.keyboard.press('Meta+k');
    const palette = page.getByRole('combobox', { name: 'Search commands' });
    await expect(palette).toBeFocused();
    await page.keyboard.type('hom');
    await expect(page.locator('[data-cmd][aria-selected="true"]')).toContainText('Go to Home');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
  }

  async function goConnectionsViaPalette(): Promise<void> {
    await page.keyboard.press('Meta+k');
    const palette = page.getByRole('combobox', { name: 'Search commands' });
    await expect(palette).toBeFocused();
    await page.keyboard.type('connections');
    await expect(page.locator('[data-cmd][aria-selected="true"]')).toContainText('Go to Connections');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/#\/connections$/);
  }

  return {
    profiles,
    clusters,
    writes,
    implicitOpens,
    explicitTargetCalls,
    search,
    row,
    goHomeViaPalette,
    goConnectionsViaPalette,
    allowExplicitOpen: (id: string) => {
      allowExplicitOpenId = id;
    },
  };
}

test('desktop typed search (top match) restores Search focus and selection on Back with zero redundant refocus', async ({
  page,
}) => {
  const f = await setupConnections(page, { width: 1440, height: 900 });
  const target = f.row('conn-analytics');
  const detail = page.getByRole('region', { name: 'Connection details' });

  // Type a query whose top/only match is already selected — no Arrow keys pressed.
  await f.search.fill('analytics');
  await expect(page.locator('.conn-row')).toHaveCount(1);
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(detail.getByRole('heading', { name: 'analytics clickhouse', exact: true })).toBeVisible();
  await expect(detail).toContainText('analytics.invalid:8123');
  await expect(detail).toContainText('metrics');

  // Action 1: interruption to Home.
  let explicitActions = 0;
  await f.goHomeViaPalette();
  explicitActions += 1;

  // Action 2: Back to Connections.
  await page.keyboard.press('Meta+Shift+ArrowLeft');
  explicitActions += 1;

  await expect(page).toHaveURL(/#\/connections$/);
  await expect(f.search).toHaveValue('analytics');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(f.search).toHaveAttribute('aria-activedescendant', (await target.getAttribute('id'))!);
  await expect(detail.getByRole('heading', { name: 'analytics clickhouse', exact: true })).toBeVisible();
  // No redundant click/Tab to refocus Search after returning from interruption.
  await expect(f.search).toBeFocused();
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'desktop-typed-back-return');

  // Verify keyboard continuation works immediately (0 extra refocus actions):
  // refine query directly from restored focus to multi-match and step with ArrowDown.
  await f.search.press('Escape');
  await expect(f.search).toHaveValue('');
  await page.keyboard.type('staging');
  await expect(f.search).toHaveValue('staging');
  const firstId = await page.locator('.conn-row').first().getAttribute('data-connection-id');
  const secondId = await page.locator('.conn-row').nth(1).getAttribute('data-connection-id');
  expect(firstId).toBeTruthy();
  expect(secondId).toBeTruthy();
  await expect(f.row(firstId!)).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('ArrowDown');
  await expect(f.row(secondId!)).toHaveAttribute('aria-selected', 'true');

  expect(explicitActions).toBe(2);
  expect(f.writes).toEqual([]);
  expect(f.implicitOpens).toEqual([]);
});

test('compact typed search (top match) reaches Details in 1 Tab + Enter after Back with zero redundant refocus', async ({
  page,
  browserName,
}) => {
  const f = await setupConnections(page, { width: 820, height: 644 });
  const target = f.row('conn-analytics');
  const shortcut = page.getByRole('button', { name: 'Details for analytics clickhouse', exact: true });
  const dialog = page.getByRole('dialog', { name: 'Connection details' });
  const tabKey = browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';

  // Type a unique query without pressing Arrow keys.
  await f.search.fill('analytics');
  await expect(page.locator('.conn-row')).toHaveCount(1);
  await expect(target).toHaveAttribute('aria-selected', 'true');

  // Action 1: interruption to Home. Action 2: Back to Connections.
  let explicitActions = 0;
  await f.goHomeViaPalette();
  explicitActions += 1;
  await page.keyboard.press('Meta+Shift+ArrowLeft');
  explicitActions += 1;

  await expect(page).toHaveURL(/#\/connections$/);
  await expect(f.search).toHaveValue('analytics');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(f.search).toBeFocused();

  // Action 3: Inspect Details directly via 1 Tab + Enter (0 redundant clicks/refocuses).
  await page.keyboard.press(tabKey);
  await expect(shortcut).toBeFocused();
  await expectFullyInViewport(page, shortcut);
  await page.keyboard.press('Enter');
  explicitActions += 1;

  await expect(dialog.getByRole('heading', { name: 'analytics clickhouse', exact: true })).toBeVisible();
  await expect(dialog).toContainText('analytics.invalid:8123');
  await expect(dialog).toContainText('metrics');
  await taskEvidence(page, 'compact-typed-back-details');

  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(f.search).toBeFocused();
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(page).toHaveURL(/#\/connections$/);

  expect(explicitActions).toBe(3);
  expect(f.writes).toEqual([]);
  expect(f.implicitOpens).toEqual([]);
});

test('keyboard return via Command Palette Go to Connections restores Search focus and arrowed match', async ({
  page,
}) => {
  const f = await setupConnections(page, { width: 1440, height: 900 });
  const target = f.row('conn-analytics');
  const detail = page.getByRole('region', { name: 'Connection details' });

  await f.search.fill('staging');
  await expect(target).toBeVisible();
  // Wrap to the last match (analytics clickhouse matches by staging environment).
  await f.search.press('ArrowUp');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(detail.getByRole('heading', { name: 'analytics clickhouse', exact: true })).toBeVisible();

  // Action 1: Home via palette. Action 2: return via Go to Connections (module resume, not Back).
  let explicitActions = 0;
  await f.goHomeViaPalette();
  explicitActions += 1;
  await f.goConnectionsViaPalette();
  explicitActions += 1;

  await expect(f.search).toHaveValue('staging');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(f.search).toHaveAttribute('aria-activedescendant', (await target.getAttribute('id'))!);
  await expect(detail.getByRole('heading', { name: 'analytics clickhouse', exact: true })).toBeVisible();
  // Focus returns directly to Search without a redundant click/Tab.
  await expect(f.search).toBeFocused();
  await taskEvidence(page, 'desktop-resume-return');

  // Immediate keyboard stepping works with zero extra focus actions.
  await page.keyboard.press('ArrowDown');
  await expect(target).toHaveAttribute('aria-selected', 'false');
  await page.keyboard.press('ArrowUp');
  await expect(target).toHaveAttribute('aria-selected', 'true');

  expect(explicitActions).toBe(2);
  expect(f.writes).toEqual([]);
  expect(f.implicitOpens).toEqual([]);
});

test('pointer search-and-return keeps preview selection, zero writes, zero implicit opens, and opens only on explicit activation', async ({
  page,
}) => {
  const f = await setupConnections(page, { width: 1440, height: 900 });
  const target = f.row('conn-stg-mysql');
  const detail = page.getByRole('region', { name: 'Connection details' });

  await f.search.fill('staging');
  await target.locator('.tr-main').click();
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(detail.getByRole('heading', { name: 'staging mysql', exact: true })).toBeVisible();
  await expect(detail).toContainText('mysql-stg.invalid:3306');
  await expect(detail).toContainText('orders');

  // Action 1: pointer Home. Action 2: pointer Back.
  let explicitActions = 0;
  await page.locator('[data-nav-id="home"]:visible').first().click();
  explicitActions += 1;
  await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();

  await page.getByRole('button', { name: 'Go back', exact: true }).first().click();
  explicitActions += 1;

  await expect(page).toHaveURL(/#\/connections$/);
  await expect(f.search).toHaveValue('staging');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(detail.getByRole('heading', { name: 'staging mysql', exact: true })).toBeVisible();
  // Pointer selection must not unexpectedly focus Search on Back.
  await expect(f.search).not.toBeFocused();
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'desktop-pointer-return');

  // Zero writes and zero implicit connections through the entire search/preview/return journey.
  expect(explicitActions).toBe(2);
  expect(f.writes).toEqual([]);
  expect(f.implicitOpens).toEqual([]);

  // Explicit activation opens ONLY the selected connection.
  f.allowExplicitOpen('conn-stg-mysql');
  const openBtn = detail.getByRole('button', { name: 'Open staging mysql in workbench', exact: true });
  await expect(openBtn).toBeVisible();
  await openBtn.click();
  explicitActions += 1;

  await expect(page).toHaveURL(/#\/database\/conn-stg-mysql$/);
  expect(explicitActions).toBe(3);
  expect(f.writes).toEqual([]);
  expect(f.implicitOpens).toEqual([]);
});
