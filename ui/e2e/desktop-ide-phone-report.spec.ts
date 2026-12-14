import { expect, test, type Page } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

async function projectWithReport(page: Page) {
  const root = '/sample/Orchard', project = 'saved-history';
  const path = '/ide/projects/' + project + '/security';
  const time = '2026-12-01T12:00:00Z';
  const engine = { version: 'example', updated_at: time, checked_at: time };
  const scan = {
    id: 'saved', status: 'completed', count: 1, created_at: time, started_at: time, finished_at: time,
    engine, engines: [], trigger: 'manual', skipped: [], scanned_roots: [root], metrics: null,
  };
  const note = {
    fingerprint: 'wrap', engine: 'sarif', check: 'sast', severity: 'low', relevance: 'applicable',
    root, path: 'sample.txt', line: 1, rule: 'Formatting', title: 'Wrap long lines', description: 'Saved example.', fix: '',
  };
  const detail = { scan, findings: [note], finding_count: 1, annotations: { existing: [], baseline: [], suppressions: {} } };
  const unexpected: string[] = [];
  page.on('pageerror', error => unexpected.push(error.message));
  await taskTheme(page);
  await page.routeWebSocket('**/*', () => {});
  await page.route('**/api/v1/**', route => {
    const request = route.request(), url = new URL(request.url()), api = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown) => route.fulfill({ json });
    if (api === '/ide/fs/file' || (api.startsWith(path) && request.method() !== 'GET')) {
      unexpected.push(request.method() + ' ' + api);
      return route.abort();
    }
    if (api === '/workspaces') return send([]);
    if (api === '/scratches') return send({ root: '/sample/scratches' });
    if (api === '/ide/projects') return send({ projects: [{ id: project, name: 'Orchard', primary_root: root, folders: [root], pinned: true }] });
    if (api === '/ide/fs/tree') return send({ root, path: root, entries: [] });
    if (api === '/ide/fs/watch') return send({ watched: [] });
    if (api === path) return send({
      settings: { checks: [], excludes: [], excluded_roots: [], root_excludes: {} },
      roots: [root], engine, scans: [scan], baseline: null, schedule: null,
      latest_detail: url.searchParams.has('include_latest_detail') ? detail : null,
    });
    if (api === path + '/scans/saved') return send(detail);
    if (api === path + '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(api) || request.method() !== 'GET') return send([]);
    return route.fallback();
  });
  await page.goto('/#/ide');
  return unexpected;
}

test('the desktop toolbar hands focus to the report on first open and reopen', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 840 });
  const unexpected = await projectWithReport(page);
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toContainText('Scratches');
  await switcher.click();
  await page.getByTestId('ide-named-project-option').filter({ hasText: 'Orchard' }).click();
  await expect(switcher).toContainText('Orchard');
  const security = page.getByRole('button', { name: 'Security', exact: true });
  const back = page.getByRole('button', { name: 'Back to IDE' });
  for (const entry of ['first', 'reopened']) {
    await security.click();
    await expect(page.getByTestId('ide-security-page')).toContainText('Wrap long lines');
    await expect(back, entry).toBeFocused();
    await back.click();
    await expect(security).toBeVisible();
  }
  expect(unexpected).toEqual([]);
});

test.describe('phone', () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 844 } });
  test('Files opens a saved report without opening or creating a file', async ({ page }) => {
    const unexpected = await projectWithReport(page);
    const switcher = page.getByTestId('ide-target-switcher');
    const more = page.getByRole('button', { name: 'More actions', exact: true });
    const menu = page.getByRole('menu');
    const security = menu.getByRole('menuitem', { name: 'Security', exact: true });
    await page.getByRole('button', { name: 'Back to Files' }).tap();
    await expect(switcher).toContainText('Scratches');
    await more.tap();
    await expect(menu).toBeVisible();
    await expect(security).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(menu).toBeHidden();
    await switcher.tap();
    await page.getByTestId('ide-named-project-option').filter({ hasText: 'Orchard' }).tap();
    await expect(switcher).toContainText('Orchard');
    await more.tap();
    await expect(security).toBeVisible();
    await expectFullyInViewport(page, menu);
    await taskEvidence(page, 'files-actions');
    await security.tap();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByRole('combobox', { name: 'Report' })).toHaveValue('saved');
    await expect(panel).toContainText('Imported report');
    await expect(panel.getByText('Wrap long lines').first()).toBeVisible();
    await taskEvidence(page, 'saved-report');
    await page.getByRole('button', { name: 'Back to IDE' }).tap();
    await expect(switcher).toBeVisible();
    await expect(switcher).toContainText('Orchard');
    await more.tap();
    await security.tap();
    await expect(panel.getByRole('combobox', { name: 'Report' })).toHaveValue('saved');
    await expect(panel.getByText('Wrap long lines').first()).toBeVisible();
    await expect(page.getByRole('button', { name: 'Back to IDE' })).toBeFocused();
    expect(unexpected).toEqual([]);
  });
});
