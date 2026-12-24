// Pickers inside forms: the searchable select (lib/pick/SearchSelect) and the
// Browse… button beside a path (PathField).
import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openProject } from './securityReviewFixture';

const V1 = '/api/v1';
let base = '';
let ws = '';

test.beforeAll(async () => {
  const api = await apiCtx();
  base = api.base;
  ws = await seedWorkspace(api.ctx, base);
  await api.ctx.dispose();
});
test.beforeEach(async ({ page }) => {
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
});

test('.env Browse… opens in the project folder, empty or with a relative path', async ({ page }) => {
  const { ctx } = await apiCtx();
  const root = join(realpathSync(tempDir('otto-env-browse-')), 'payments');
  mkdirSync(root);
  writeFileSync(join(root, 'go.mod'), 'module example.com/payments\n\ngo 1.22\n');
  writeFileSync(join(root, 'main.go'), 'package main\n\nfunc main() {}\n');
  writeFileSync(join(root, 'sample.env'), 'A=1\n');
  const made = await ctx.post(`${base}${V1}/ide/projects`, { data: { name: 'Env browse', primary_root: root, folders: [root], pinned: true } });
  await expect(made).toBeOK();
  await openProject(page, (await made.json()).project, 'Env browse');
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: /Edit run configurations/ }).click();
  const dialog = page.getByRole('dialog', { name: /run configurations/i });
  const field = dialog.getByTestId('ide-cfg-field-env_file');
  const advanced = dialog.getByTestId('ide-cfg-advanced-toggle');
  if ((await advanced.getAttribute('aria-expanded')) !== 'true') await advanced.click();

  for (const value of ['', '.env']) {
    await field.locator('#cfg-env-file').fill(value);
    await field.getByRole('button', { name: 'Browse…' }).click();
    const picker = page.getByRole('dialog', { name: 'Choose file', exact: true });
    await expect(picker.locator('.crumb'), `value "${value}"`).toHaveAttribute('data-path', root);
    await expect(picker.locator('.row', { hasText: 'sample.env' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(picker).toHaveCount(0);
  }
  await ctx.dispose();
});

test('a time zone is found by the name it is stored under', async ({ page }) => {
  const { ctx } = await apiCtx();
  const made = await ctx.post(`${base}${V1}/workspaces/${ws}/personal-agents`, { data: { name: 'Zone picker', provider: 'claude' } });
  await expect(made).toBeOK();
  const agent = await made.json();
  await ctx.dispose();
  await page.goto(`/#/personal-agents/${agent.id}/routines`);
  await page.getByRole('button', { name: 'Add routine', exact: true }).click();
  const zone = page.getByTestId('pa-routine-form').getByLabel('Timezone', { exact: true });
  await expect(zone).toHaveAttribute('aria-expanded', 'false');
  await zone.click();
  await expect(zone).toHaveAttribute('aria-expanded', 'true');
  await page.getByPlaceholder('Filter timezones…').fill('America/New_York');
  await page.getByRole('menuitemcheckbox', { name: /New York/ }).or(page.getByRole('menuitem', { name: /New York/ })).first().click();
  await expect(zone).toHaveAttribute('data-value', 'America/New_York');
});

test('“Custom path or archive…” stays in the skill list whatever is typed', async ({ page }) => {
  await page.route(`**${V1}/workspaces/${ws}/skill-sources`, (r) => r.fulfill({ json: {
    sources: Array.from({ length: 16 }, (_, i) => ({ kind: 'library', name: `sample-skill-${String.fromCharCode(97 + i)}`, description: 'A sample skill' })),
  } }));
  await page.goto('/#/skills-eval');
  await page.getByTestId('tab-evaluator').click();
  const picker = page.locator('#se-source');
  await picker.click();
  await page.getByPlaceholder('Filter skills…').fill('sample-skill-c');
  const menu = page.getByRole('menu');
  await expect(menu).toContainText('sample-skill-c');
  await expect(menu).not.toContainText('sample-skill-d');
  await menu.getByText(/^Custom path or archive/).click();
  await expect(picker).toHaveAttribute('data-value', 'custom');
});

const workflows = (n: number) => Array.from({ length: n }, (_, i) => ({ id: `wf-${i}`, name: `Sample workflow ${i}` }));

async function openTask(page: Page): Promise<void> {
  const { ctx } = await apiCtx();
  const wf = await ctx.post(`${base}${V1}/workspaces/${ws}/workflows`, { data: { name: 'Nightly checks', graph: { nodes: [], edges: [] } } });
  await expect(wf).toBeOK();
  const made = await ctx.post(`${base}${V1}/workspaces/${ws}/scheduled-tasks`, { data: {
    name: 'Hand off nightly', kind: 'workflow', workflow_id: (await wf.json()).id,
    schedule: { cadence: 'interval', every_min: 60 }, destination: { type: 'none' }, enabled: false,
  } });
  await expect(made).toBeOK();
  const task = await made.json();
  await ctx.dispose();
  // A paused task is in the list, not in the week.
  await page.addInitScript(() => localStorage.setItem('otto.schedule.view', 'list'));
  await page.goto('/#/scheduled-tasks');
  const row = page.locator(`[data-task-id="${task.id}"]`);
  await row.getByRole('button', { name: /^(More actions|Actions|More)/ }).first().click();
  await page.getByRole('menuitem', { name: /^Edit/ }).click();
}

test('a saved workflow is not called deleted while the list loads or after it failed', async ({ page }) => {
  let answer: 'hold' | 'fail' | 'list' = 'hold';
  let release = (): void => {};
  const held = new Promise<void>((done) => { release = done; });
  await page.route((url) => url.pathname === `${V1}/workspaces/${ws}/workflows`, async (r) => {
    if (r.request().method() !== 'GET') return r.fallback();
    if (answer === 'hold') await held;
    return answer === 'list' ? r.fulfill({ json: workflows(14) }) : r.fulfill({ status: 503, json: { code: 'unavailable', message: 'Workflows are starting' } });
  });
  await openTask(page);
  const picker = page.locator('#sched-workflow');
  await expect(picker).toContainText('loading workflows');
  await expect(picker).not.toContainText('deleted');

  answer = 'fail';
  release();
  await expect(picker).toContainText('couldn’t load workflows');
  await expect(picker).not.toContainText('deleted');

  // Only a list that really arrived can say the workflow is not in it.
  answer = 'list';
  await page.getByRole('button', { name: 'Retry', exact: true }).first().click();
  await expect(picker).toContainText('deleted or in another workspace');
});

test('a long picker says it is invalid when nothing is chosen', async ({ page }) => {
  await page.route((url) => url.pathname === `${V1}/workspaces/${ws}/workflows`, (r) => r.fulfill({ json: workflows(14) }));
  await page.goto('/#/scheduled-tasks');
  await page.getByRole('button', { name: 'New task' }).first().click();
  await page.getByPlaceholder('Nightly ticket review').fill('Pick one');
  await page.locator('select').filter({ hasText: 'Hand off to a workflow' }).selectOption('workflow');
  const picker = page.locator('button#sched-workflow');
  await expect(picker).toBeVisible();
  await page.getByRole('button', { name: 'Create task' }).click();
  await expect(picker).toHaveAttribute('aria-invalid', 'true');
});
