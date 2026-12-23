import { expect, test, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { filterRuns, workflowsTab, runsTab, workflowRow } from './workflowsUi';
import { chain, node, wfApi } from './workflowsFixture';

async function shot(page: Page, name: string) {
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/' + name + '.png', animations: 'disabled', scale: 'css' });
}

async function seed(page: Page, scheme = 'light') {
  const api = await wfApi('Platform engineering');
  await api.ctx.dispose();
  // Neither opening the start form nor creating a draft should execute anything.
  const starts: string[] = [];
  await page.route('**/api/v1/workflows/*/run', r => {
    starts.push(r.request().url());
    return r.abort();
  });
  await page.addInitScript(({ id, scheme }) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, { id: api.ws, scheme });
  const names = ['Release validation', 'Daily status digest', 'Incident follow-up', 'Code quality review', 'Schema review', 'SDK compatibility', 'Changelog draft', 'Dependency audit', 'Prepare next sprint', 'Feature rollout', 'Mobile test matrix', 'Weekly summary'];
  const descriptions = ['Check the signed build before distributing a release candidate.', 'Summarize service health for the on-call team.', 'Gather evidence and draft a timeline.', 'Review each pull request against our quality rules.', 'Verify backwards compatibility before changing production data.', 'Run integration checks against supported SDKs.', 'Turn merged pull requests into release notes.', 'Check new dependencies for deprecated packages.', 'Group ready issues by project.', 'Check flag ownership before increasing traffic.', 'Verify phone and tablet layouts.', 'Report weekly progress to engineering.'];
  const now = Date.now();
  const ago = (minutes: number) => new Date(now - minutes * 60000).toISOString();
  const durations = [180, 54, 112, 30, 312, 75, 80, 100, 149, 71, 356, 58];
  const errors = new Map([
    [0, 'The build signature does not match the published checksum.'],
    [5, 'Two SDKs require a newer compiler.'],
    [10, 'The tablet preview did not finish in time.'],
  ]);
  const items = names.map((name, i) => {
    const error = errors.get(i);
    const branch = ['release/rc2', 'main', 'hotfix/timeout', 'feature/timeline', 'feature/index', 'release/sdk'][i % 6];
    return {
      id: 'run' + i, workflow_id: 'flow' + i, workflow_name: name, status: error ? 'error' : i === 8 ? 'canceled' : 'success',
      started_at: ago(i * 21 + 1 + durations[i] / 60), finished_at: ago(i * 21 + 1), duration_ms: durations[i] * 1000,
      trigger: 'manual', error, repo: i % 2 === 0 ? 'platform' : 'tools', branch, message: descriptions[i],
    };
  });
  const flows = names.map((name, i) => ({
    id: 'flow' + i, workspace_id: api.ws, name, description: descriptions[i],
    graph: chain(...Array.from({length: i === 0 ? 14 : 3 + i % 7}, (_, j) =>
      node('n' + j, 'agent_prompt', ['Read the manifest', 'Compare signatures', 'Check version numbers', 'Summarize findings'][j] ?? 'Verify archive ' + (j-3), { provider:'claude', prompt: 'Review the selected artifact.' }))),
    version: 2 + i, created_at: ago(800), updated_at: ago(i * 6), running_count: 0,
    last_run: i % 4 === 3 ? null : { id: items[i].id, status: items[i].status, attention: false, ended_at: items[i].finished_at, duration_ms: items[i].duration_ms },
  }));
  await page.route('**/api/v1/workspaces/*/workflows', r => r.fulfill({ json: flows }));
  let attempts = 0;
  await page.route('**/api/v1/workspaces/*/workflows/from-template', r => {
    if (++attempts === 1) return r.fulfill({ status: 409, json: { message: 'Template version changed' } });
    return r.fulfill({ json: flows[0] });
  });
  await page.route('**/api/v1/workspaces/*/workflow-runs?*', r => {
    const status = new URL(r.request().url()).searchParams.get('status');
    return r.fulfill({ json: { items: items.filter(item => flows.find(f => f.id === item.workflow_id)?.last_run && (!status || item.status === status)), next_cursor: null } });
  });
  await page.route(/\/api\/v1\/workflow-runs\/run\d+$/, r => {
    const i = Number(r.request().url().split('/run').at(-1));
    const item = items[i];
    const overview = i === 0 ? {
      rev: 1, state: 'failed', headline: 'Compare signatures failed', steps_done: 2, steps_total: 15,
      attention: [], deliverables: [], elapsed_ms: item.duration_ms, typical_ms: 132000,
      failed_step: { node_id: 'n1', name: 'Compare signatures', error: item.error },
      subject: { repo: item.repo, branch: item.branch }, origin: { kind: 'manual', user_name: 'Alex' },
      time: { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: item.duration_ms },
      usage: { input_tokens: 100, output_tokens: 200 },
    } : undefined;
    return r.fulfill({ json: { ...item, overview, workspace_id: api.ws, input: {}, rev: 1,
      nodes: flows[i].graph.nodes.map((n, j) => ({ node_id: n.id, status: !item.error || j < 2 ? 'success' : j === 2 ? 'error' : 'skipped', error: item.error && j === 2 ? item.error : null, logs: item.error && j === 2 ? ['$ verify --manifest build.json', 'sha256 mismatch: expected 4be1, got 99c0', 'exit code 1'] : [], started_at: item.error && j > 2 ? null : item.started_at, duration_ms: item.error && j > 2 ? null : 8000 })),
    } });
  });
  await page.route('**/api/v1/workflows/*/triggers', r => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/workflows\/flow\d+$/, r => r.fulfill({ json: flows[Number(r.request().url().split('/flow').at(-1))] }));
  return starts;
}

test('Review a failed run and inspect its workflow', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await seed(page);
  await runsTab(page);
  await expect(page.getByTestId('wf-inbox-details').getByTestId('wf-run-headline')).toBeVisible();
  await expect(page.getByTestId('wf-run-headline')).toHaveText('Release validation failed at step 3');
  await expect(page.locator('[data-testid="inbox-step"][data-node-id="n1"]')).toContainText('Compare signatures');
  await shot(page, 'runs');
  await page.getByTestId('wf-runs-search').press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await expect(page.locator('[data-run-id="run5"] .tr-main')).toBeFocused();
  await expect(page.getByTestId('wf-inbox-details')).toContainText('SDK compatibility');
  await page.keyboard.press('ArrowUp');
  await expect(page.locator('[data-run-id="run0"] .tr-main')).toBeFocused();
  await filterRuns(page, 'Failed');
  await expect(page.getByTestId('wf-runs-filter-status')).toContainText('Failed');
  await expect(page.getByTestId('wf-inbox-details').getByTestId('wf-run-headline')).toBeVisible();
  await expect(page.getByTestId('wf-runs-recent')).not.toContainText('Finished');
  await shot(page, 'failed');
  await workflowsTab(page);
  const wf = workflowRow(page, 'flow0');
  await expect(wf).toBeVisible();
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'light');
  await shot(page, 'light');
  await page.getByRole('button', { name: 'New workflow', exact: true }).first().click();
  await expect(page.getByTestId('wf-new-workflow').locator('.tpl').first()).toBeVisible();
  await shot(page,'new');
  const dialog = page.getByTestId('wf-new-workflow');
  await dialog.getByLabel('Filter templates').fill('Write tests for a story');
  await expect(dialog.locator('.tpl')).toHaveCount(1);
  await dialog.getByLabel('Filter templates').fill('Missing template');
  await dialog.getByRole('button', {name:'Reset filter'}).click();
  await page.keyboard.press('Escape');
  await page.keyboard.press('/');
  const search = page.getByLabel('Filter workflows');
  await expect(search).toBeFocused();
  await search.fill('archive 10');
  await pickMenu(page, 'wf-library-filter', 'Last run failed');
  await pickMenu(page, 'wf-library-sort', 'Name A–Z');
  await expect(page.getByTestId('wf-workflow-row')).toHaveCount(1);
  await search.press('ArrowDown');
  await expect(wf.locator('.tr-main')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('wf-editor-canvas')).toBeVisible();
  await page.getByRole('button', { name: 'Jump to step' }).click();
  await expectFullyInViewport(page, page.locator('.ctx-menu'), 'step picker');
  await page.getByPlaceholder('Find a step by name or type').fill('archive 10');
  await page.keyboard.press('Enter');
  await expect(page.locator('[data-node-id="n13"] .ec-main')).toHaveAttribute('aria-pressed','true');
  await expect(page.locator('[data-node-id="n13"] .ec-main')).toBeInViewport({ratio: 1});
  await page.getByRole('button', { name: 'Previous step', exact: true }).click();
  await expect(page.locator('[data-node-id="n12"] .ec-main')).toHaveAttribute('aria-pressed','true');
  await shot(page,'editor');
  await page.goBack();
  await expect(search).toHaveValue('archive 10');
  await expect(wf.locator('.tr-main')).toBeFocused();
  await expect(page.getByTestId('wf-library-filter')).toContainText('Last run failed');
  await expect(page.getByTestId('wf-library-sort')).toContainText('Name A–Z');
  await wf.getByRole('button',{name:/Open last run/}).click();
  await expect(page.getByTestId('wf-run-page')).toHaveAttribute('data-run-id', 'run0');
  await expect(page.getByTestId('wf-run-card')).toContainText('checksum');
});

test('A failed template can be retried without losing the search or starting a run', async ({ page }) => {
  const starts = await seed(page);
  await workflowsTab(page);
  await workflowRow(page, 'flow0').getByTestId('wf-workflow-run').click();
  await expect(page.getByTestId('wf-start-form')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('wf-start-form')).toBeHidden();
  await expect(workflowRow(page, 'flow0')).toBeVisible();
  await page.getByRole('button', { name: 'New workflow', exact: true }).first().click();
  const dialog = page.getByTestId('wf-new-workflow');
  const search = dialog.getByLabel('Filter templates');
  await search.fill('Write tests for a story');
  const selected = dialog.getByRole('button', { name: /Create from Write tests for a story/ });
  await selected.click();
  await expect(dialog).toContainText('Couldn’t create workflow');
  await expect(search).toHaveValue('Write tests for a story');
  await dialog.getByRole('button',{name:/Retry/}).click();
  await expect(page.getByTestId('wf-editor-canvas')).toBeVisible();
  expect(starts).toEqual([]);
});

test('A failed library read can recover without leaving Workflows', async ({page}) => {
  await seed(page);
  await page.route('**/api/v1/workspaces/*/workflows', r => r.fulfill({status: 403, json: {message: 'Permission denied'}}), { times: 1 });
  await workflowsTab(page);
  await expect(page.getByText('Couldn’t load workflows')).toBeVisible();
  await expect(page.getByText('No workflows yet')).toHaveCount(0);
  await page.getByRole('button',{name:/Retry/}).click();
  await expect(workflowRow(page, 'flow0')).toBeVisible();
});

test('Find workflows and steps in a narrow window', async ({page}) => {
  await seed(page, 'dark');
  await page.setViewportSize({width: 1440, height: 900});
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  await workflowsTab(page);
  const wf = workflowRow(page, 'flow0');
  await expect(wf).toBeVisible();
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
  await shot(page,'dark');
  await page.setViewportSize({width: 390, height: 844});
  await expect(wf.getByRole('button',{name:/Open last run/})).toBeInViewport();
  await expect(wf.locator('.duration')).toHaveText(/^Took\s+3 min$/);
  await expect(workflowRow(page, 'flow1').locator('.duration')).toHaveText(/^Took\s+54 s$/);
  await shot(page,'narrow');
  await pickMenu(page, 'wf-library-sort', 'Recently edited');
  await expect(wf.locator('.count')).toHaveText(/^Edited\s+just now$/);
  await page.setViewportSize({width: 320, height: 680});
  await page.getByLabel('Filter workflows').fill('no matches');
  await page.getByRole('button', {name:'Clear filter'}).click();
  await expectNoHorizontalOverflow(page);
  await wf.locator('.tr-main').click();
  await page.getByTestId('wf-phone-outline').getByRole('searchbox').fill('archive 10');
  await expect(page.getByTestId('wf-phone-outline').locator('.po-row')).toHaveCount(1);
  await expectNoHorizontalOverflow(page);
});

/** A library filter / sort: its ghost button, then the menu item (the shared, clamped ctxMenu). */
async function pickMenu(page: import('@playwright/test').Page, testid: string, item: string): Promise<void> {
  await page.getByTestId(testid).click();
  await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: item }).or(page.locator('.ctx-menu').getByRole('menuitem', { name: item })).first().click();
}
