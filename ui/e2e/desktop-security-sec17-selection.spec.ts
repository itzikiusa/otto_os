import { expect, test, type Page } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

// Existing records only. The page answers even the delayed cancellation
// locally. No request for a project, a report or a job reaches the daemon.
function gate() {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  return { wait, release, seen: false };
}

async function savedHistory(page: Page, includeJob: boolean) {
  const workspace = '01ARZ3NDEKTSV4RRFFQ69G5FAV', project = 'saved-history', root = '/synthetic/orchard';
  const path = '/ide/projects/' + project + '/security';
  const engine = { version: 'fixture', updated_at: '2026-12-01T10:00:00Z', checked_at: '2026-12-01T10:00:00Z' };
  const record = (id: string, status: string, hour: number) => {
    const time = `2026-12-01T${hour}:00:00Z`;
    return { id, status, created_at: time, started_at: time, finished_at: status === 'queued' ? null : time,
      count: 0, engines: [], engine, trigger: 'manual', metrics: null, scanned_roots: [root], skipped: [] };
  };
  const latest = record('latest', 'completed', 11), older = record('older', 'completed', 10);
  let job = record('pending', 'queued', 12);
  const detail = (scan: typeof latest) => ({
    scan, findings: [], finding_count: 0, annotations: { existing: [], baseline: [], suppressions: {} },
  });
  const state = { cancel: gate(), secondary: null as ReturnType<typeof gate> | null, reads: [] as string[], writes: [] as string[] };
  await taskTheme(page);
  await page.addInitScript(({ workspace, project }) => Object.assign(localStorage, {
    otto_workspace: workspace, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1',
    otto_git_auto_fetch: JSON.stringify({ enabled: false }),
    'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': project,
  }), { workspace, project });
  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const url = new URL(request.url()), api = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });
    if (api.startsWith(path)) {
      const suffix = api.slice(path.length);
      if (request.method() !== 'GET') {
        state.writes.push(request.method() + ' ' + suffix);
        if (request.method() !== 'DELETE' || suffix !== '/scans/pending') return route.abort();
        state.cancel.seen = true;
        await state.cancel.wait;
        job = record('pending', 'cancelled', 12);
        return send({});
      }
      const scans = includeJob ? [job, latest, older] : [latest, older];
      if (!suffix) return send({
        settings: { checks: [], excludes: [], excluded_roots: [], root_excludes: {} },
        roots: [root], engine, scans, baseline: null, schedule: null,
        latest_detail: url.searchParams.has('include_latest_detail') ? detail(scans[0]) : null,
      });
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      const scan = scans.find(s => suffix === '/scans/' + s.id);
      if (!scan) return send([]);
      state.reads.push(scan.id);
      const hold = state.secondary;
      if (hold && !hold.seen && scan === latest) {
        hold.seen = true;
        await hold.wait;
        return send({ code: 'unavailable', message: 'Editor report unavailable' }, 503);
      }
      return send(detail(scan));
    }
    if (api === '/workspaces') return send([{ id: workspace, name: 'Saved', root_path: root, settings: {}, archived: false, my_role: 'admin' }]);
    if (api === '/ide/projects') return send({ projects: [{ id: project, name: 'Orchard', primary_root: root, folders: [root], pinned: true }] });
    if (api === '/ide/fs/tree') return send({ root, path: root, entries: [] });
    if (api === '/ide/fs/watch') return send({ watched: [] });
    if (api.endsWith('/thread-flows')) return send({ runs: [] });
    if (api.endsWith('/repos/detect') || api.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(api) || request.method() !== 'GET') return send([]);
    return route.fallback();
  });
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(page.getByTestId('ide-project-tree')).toBeVisible();
  if (!(await switcher.textContent())?.includes('Orchard')) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: 'Orchard' }).first().click();
  }
  await expect(switcher).toContainText('Orchard');
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  const panel = page.getByTestId('ide-security-page');
  const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
  const summary = panel.getByTestId('security-scan-summary');
  await expect(picker).toHaveValue(includeJob ? job.id : latest.id);
  return { state, picker, summary, panel };
}

test('a late cancellation response preserves the report selected while it was pending', async ({ page }) => {
  const { state, picker, summary, panel } = await savedHistory(page, true);
  try {
    await page.getByRole('button', { name: 'Cancel scan' }).click();
    await expect.poll(() => state.cancel.seen).toBe(true);
    await picker.selectOption('older');
    await expect(summary).toBeVisible();
    await expect.poll(() => state.reads.includes('older')).toBe(true);
  } finally {
    state.cancel.release();
  }
  await expect(picker.locator('[value="pending"]')).toContainText('cancelled');
  await expect(picker).toHaveValue('older');
  await expect(summary).toBeVisible();
  await expect(panel.getByText('Scan canceled')).toHaveCount(0);
  expect(state.writes).toEqual(['DELETE /scans/pending']);
  await taskEvidence(page, 'late-cancellation');
});

test('an independent editor detail failure never delays or erases the chosen report', async ({ page }) => {
  const { state, picker, summary, panel } = await savedHistory(page, false);
  const error = panel.getByTestId('load-error').filter({ hasText: 'editor diagnostics' });
  const first = state.secondary = gate();
  try {
    await picker.selectOption('older');
    await expect.poll(() => first.seen).toBe(true);
    await expect(summary).toBeVisible();
    await expect(picker).toHaveValue('older');
  } finally {
    first.release();
  }
  await expect(error).toContainText('Editor report unavailable');
  await expect(summary).toBeVisible();
  await expect(panel.getByText('Couldn’t load report')).toHaveCount(0);
  await taskEvidence(page, 'editor-retry');
  const start = state.reads.length;
  await error.getByRole('button', { name: 'Retry' }).click();
  await expect(error).toHaveCount(0);
  expect(state.reads.slice(start)).toEqual(['latest']);
  await expect(picker).toHaveValue('older');
  await expect(summary).toBeVisible();

  await picker.selectOption('latest');
  await expect(summary).toBeVisible();
  const late = state.secondary = gate();
  const stale = page.waitForResponse(response => response.status() === 503 && new URL(response.url()).pathname.endsWith('/scans/latest'));
  try {
    await picker.selectOption('older');
    await expect.poll(() => late.seen).toBe(true);
    await expect(summary).toBeVisible();
    const reads = state.reads.length;
    await picker.selectOption('latest');
    await expect.poll(() => state.reads.slice(reads)).toEqual(['latest']);
    await expect(summary).toBeVisible();
  } finally {
    late.release();
  }
  await (await stale).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
  await expect(picker).toHaveValue('latest');
  await expect(error).toHaveCount(0);
  expect(state.writes).toEqual([]);
});
