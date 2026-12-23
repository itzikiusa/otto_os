import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { RAW_REPLY, setupRun } from './factory-run-fixture';
import { isDesktopProject } from './perf';
import { apiCtx, tempDir } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import type { FlowPreset, FlowRunSnapshot } from '../src/lib/api/types';

// Threads next to Factory: flows start and are followed in Factory, a run's
// threads fold into one group and link to their run, and the new-thread stage
// hands a draft over. The last tests use the REAL daemon with scripted agents.

const SHOTS = process.env.OTTO_E2E_SHOTS;

test.beforeEach(async ({}, info) => {
  test.skip(!isDesktopProject(info.project.name), 'desktop fixture');
});

test('a run’s threads fold into Factory runs, never Working or History; one that needs you opens the group', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await setupRun(page, 'inbox');
  await page.goto('/#/threads/plain-root');
  const group = page.getByTestId('threads-group-factory-runs');
  const active = page.getByTestId('threads-active-list');
  await expect(active.getByTestId('thread-row-plain-root')).toBeVisible({ timeout: 45_000 });
  await expect(active.getByTestId('thread-row-attached-flow')).toBeVisible();
  // One of its agents waits for an approval: the group is open and says so.
  await expect(group.getByTestId('thread-row-flow-root')).toBeVisible();
  await expect(group.getByTestId('thread-status-flow-root')).toHaveText('Needs you');
  await expect(group.getByRole('button', { name: /Factory runs/ })).toContainText('1');
  await expect(group.getByTestId('thread-flow-badge-flow-root')).toHaveText('Ship it');
  await expect(page.getByTestId('threads-working-list')).toHaveCount(0);
  await expect(active.getByTestId('thread-row-flow-worker')).toHaveCount(0);
  await page.getByTestId('thread-family-fold-flow-root').click();
  await expect(group.getByTestId('thread-status-waiting-worker')).toHaveText('Needs you');
  await expect(group.getByTestId('thread-status-flow-worker')).toHaveText('Working');

  // Folding it holds; opening one of its threads from a link opens it again.
  await group.getByRole('button', { name: /Factory runs/ }).click();
  await expect(group.getByTestId('thread-row-flow-root')).toHaveCount(0);
  await page.goto('/#/threads/flow-worker');
  await expect(group.getByTestId('thread-row-flow-worker')).toBeVisible();

  // The needs-you filter reaches it, and History never lists a run's agent.
  await page.getByTestId('threads-needs-filter').click();
  await expect(page.getByTestId('thread-row-waiting-worker')).toBeVisible();
  await expect(page.getByTestId('thread-row-plain-root')).toHaveCount(0);
  await page.getByTestId('threads-needs-filter').click();
  await page.getByTestId('threads-history-toggle').click();
  const history = page.getByTestId('threads-history-list');
  await expect(history.getByTestId('thread-history-closed-plain')).toBeVisible();
  await expect(history.getByTestId('thread-history-archived-worker')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('a run’s replies show Markdown with raw JSON and copy, and only qualified references link', async ({ page, context, browserName }) => {
  if (browserName === 'webkit') {
    // WebKit does not expose clipboard permission grants to Playwright.
    // Capture the exact payload in this page, including context-menu copies.
    await page.addInitScript(() => {
      let text = '';
      Object.defineProperty(navigator, 'clipboard', { value: {
        writeText: async (input: string) => { text = input; },
        readText: async () => text,
      } });
    });
  } else {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  }
  await setupRun(page, 'replies');
  await page.goto('/#/threads/flow-root');
  const flow = page.getByTestId('runtime-thread-flow-root');
  const reply = flow.locator('[data-rt-msg="json-reply"]');
  await expect(reply.getByRole('heading', { name: 'Tasks' })).toBeVisible();
  await expect(reply.locator('li')).toHaveText('Verify the rollout — Check readiness');
  await reply.getByText('Raw JSON', { exact: true }).click();
  await expect(reply.locator('details pre')).toHaveText(RAW_REPLY);
  await reply.getByTestId('runtime-copy-reply').click();
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
  await expect.poll(clipboard).toBe(RAW_REPLY);

  const references = flow.locator('[data-rt-msg="references"]');
  await expect(references).toContainText('Steps #1 and #2.');
  await expect(references.getByRole('link')).toHaveCount(3);
  await expect(references.getByRole('link', { name: 'owner/repo#99' })).toHaveAttribute('href', 'https://github.com/owner/repo/issues/99');
  for (const [label, path] of [['#265', 'pull/265'], ['#42', 'issues/42']]) {
    const chip = references.getByRole('link', { name: label, exact: true });
    // The chip's destination is resolved against the thread's repo at click time.
    await chip.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Copy link', exact: true }).click();
    await expect.poll(clipboard).toBe(`https://github.com/otto-fixture/flow-fixture/${path}`);
  }

  await page.getByTestId('thread-row-plain-root').click();
  const plain = page.getByTestId('runtime-thread-plain-root').locator('[data-rt-msg="json-reply"]');
  await expect(plain).toContainText(RAW_REPLY);
  await expect(plain.getByText('Raw JSON', { exact: true })).toHaveCount(0);
  await expect(plain.getByRole('heading', { name: 'Tasks' })).toHaveCount(0);
});

/** A Git project on the real daemon, and a one-step flow its fake agent answers. */
async function project(page: Page, stored: Record<string, unknown> = {}) {
  const { ctx, base } = await apiCtx();
  const dir = tempDir('otto-e2e-threads-factory-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args]);
  git('init', '-q', '-b', 'main');
  writeFileSync(join(dir, 'search.ts'), 'export const first = (items: string[]) => items[0];\n');
  git('add', '.');
  git('-c', 'user.name=Test User', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'Baseline');
  const created = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Search tools', root_path: dir } });
  expect(created.ok(), await created.text()).toBe(true);
  const workspaceId: string = (await created.json()).id;
  await page.addInitScript(([id, threads]) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!sessionStorage.getItem('tf-init')) {
      sessionStorage.setItem('tf-init', '1');
      localStorage.setItem('otto_threads_v1', threads);
    }
  }, [workspaceId, JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false, ...stored })] as const);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  return { ctx, base, dir, workspaceId, errors };
}

test('real daemon: a run’s thread says which run it is part of and opens it in Factory; a stored Flow tab is dropped', async ({ page }) => {
  test.setTimeout(90_000);
  const { ctx, base, dir, workspaceId, errors } = await project(page, { rightOpen: true, inspectorTab: 'flow' });
  const presets = `${base}/api/v1/thread-flows/presets`;
  const list: FlowPreset[] = (await (await ctx.get(`${presets}?workspace_id=${workspaceId}`)).json()).presets;
  const perf = list.find((p) => p.id === 'performance-optimization')!;
  const saved = await ctx.post(presets, { data: { workspace_id: workspaceId, name: 'Discovery', category: 'performance', config: {
    ...perf.config, read_only: true, max_ram_percent: 100, min_free_disk_gb: 0, steps: perf.config.steps.filter((s) => s.key === 'perf_scan'),
    roles: { ...perf.config.roles, planner: { provider: 'claude', model: null, effort: null } },
    instructions: `Local test only.\nOTTO_FAKE: reply ${JSON.stringify({ summary: 'Nothing slow here.', findings: [] })}`,
  } } });
  expect(saved.ok(), await saved.text()).toBe(true);
  const started = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/thread-flows/start`, { data: { preset_id: (await saved.json()).id, prompt: 'Find slow paths in search', cwd: dir } });
  expect(started.ok(), await started.text()).toBe(true);
  const { run }: FlowRunSnapshot = await started.json();
  const read = async (): Promise<FlowRunSnapshot> => (await ctx.get(`${base}/api/v1/thread-flows/${run.id}`)).json();
  await expect.poll(async () => (await read()).run.status, { timeout: 60_000 }).toBe('completed');

  await page.goto(`/#/threads/${run.root_session_id}`);
  const line = page.getByTestId('thread-run-line');
  await expect(line).toContainText('Find slow paths in search', { timeout: 45_000 });
  await expect(page.getByTestId('thread-run-status')).toHaveText('Completed');
  // The panel is open, on something that exists.
  const inspector = page.getByTestId('threads-inspector');
  await expect(inspector).toBeVisible();
  await expect(inspector.getByRole('tab', { name: /flow/i })).toHaveCount(0);
  await expect(page.getByTestId('thread-flow-monitor')).toHaveCount(0);
  await expect(page.getByTestId('threads-group-factory-runs')).toContainText('1');

  await page.getByTestId('thread-run-open').click();
  await expect(page).toHaveURL(new RegExp(`#/factory/run/${run.id}`));
  await expect(page.getByTestId('thread-flow-status')).toHaveText('Completed');
  await page.getByTestId('thread-flow-more').click();
  await page.getByRole('menuitem', { name: 'Open lead thread' }).click();
  await expect(line).toBeVisible();
  await expectNoHorizontalOverflow(page);
  expect(errors).toEqual([]);
  await ctx.dispose();
});

test('real daemon: the stage starts threads only; a draft and an old flow shortcut go to Factory, never silently a message', async ({ page }) => {
  test.setTimeout(90_000);
  const { ctx, base, workspaceId, errors } = await project(page);
  await page.goto('/#/threads/new');
  const stage = page.getByTestId('new-thread-stage');
  const input = page.getByTestId('new-thread-input');
  await expect(stage).toBeVisible({ timeout: 45_000 });
  await expect(page.getByTestId('flow-preset-bar')).toHaveCount(0);
  await expect(page.getByText('Run a flow')).toHaveCount(0);

  // Send to Factory from the + menu, with the draft.
  await input.fill('Add single sign-on');
  await expect(page.getByTestId('new-thread-flow-note')).toHaveCount(0);
  await stage.getByTestId('new-thread-attach').click();
  const item = page.getByRole('menuitem', { name: 'Send to Factory…' });
  await expectFullyInViewport(page, item, 'Send to Factory');
  await item.click();
  await expect(page).toHaveURL(/#\/factory\/new/);
  await expect(page.getByLabel('What should change?')).toHaveValue('Add single sign-on');

  // `/` lists the flows, under where they run; choosing one fills its shortcut.
  await page.goto('/#/threads/new');
  await input.fill('/');
  const popup = page.getByRole('listbox', { name: 'Slash commands' });
  await expect(popup.getByTestId('slash-group')).toHaveText('Send to Factory');
  await expect(popup.getByTestId('slash-group')).toBeInViewport();
  const feat = popup.getByRole('option', { name: /^\/feat / });
  await expect(feat).toContainText('Feature Implementation');
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/stage-slash.png` });
  await feat.click();
  await expect(input).toHaveValue('/feat ');
  await expect(popup).toHaveCount(0);

  // An old shortcut says where it runs now.
  await input.fill('/feat Add single sign-on');
  await expect(page.getByTestId('new-thread-flow-note')).toContainText('/feat runs in Factory now');
  await expect(page.getByTestId('new-thread-to-factory')).toHaveText('Send to Factory with Feature Implementation');
  await input.press('Enter');
  const ask = page.getByRole('dialog').filter({ hasText: 'Send to Factory with Feature Implementation?' });
  await expect(ask).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(ask).toBeHidden();
  await expect(input).toHaveValue('/feat Add single sign-on');
  const sessions = async (): Promise<unknown[]> => (await ctx.get(`${base}/api/v1/workspaces/${workspaceId}/runtime-sessions`)).json();
  expect(await sessions(), 'nothing started').toHaveLength(0);
  await input.press('Enter');
  await ask.getByRole('button', { name: 'Send to Factory' }).click();
  await expect(page).toHaveURL(/#\/factory\/new/);
  // The flow is picked, and its shortcut is no longer part of the request.
  await expect(page.getByLabel('What should change?')).toHaveValue('Add single sign-on');
  await expect(page.getByTestId('factory-flow')).toContainText('Feature Implementation');

  // A flow added meanwhile (Factory, another window) answers to its shortcut
  // without a reload, even for the text already in the box.
  await page.goto('/#/threads/new');
  await input.fill('/tidy the docs');
  await expect(page.getByTestId('new-thread-flow-note')).toHaveCount(0);
  const flows: FlowPreset[] = (await (await ctx.get(`${base}/api/v1/thread-flows/presets?workspace_id=${workspaceId}`)).json()).presets;
  const tidy = await ctx.post(`${base}/api/v1/thread-flows/presets`, { data: {
    workspace_id: workspaceId, name: 'Tidy up', shortcut: '/tidy', category: flows[0].category, config: flows[0].config,
  } });
  expect(tidy.ok(), await tidy.text()).toBe(true);
  await expect(page.getByTestId('new-thread-to-factory')).toHaveText('Send to Factory with Tidy up');

  const presetName = (shortcut: string): string => flows.find((p) => p.shortcut === shortcut)!.name;

  // A plain draft still starts a thread.
  await page.goto('/#/threads/new');
  await input.fill('Explain the index');
  await input.press('Enter');
  await expect(page.locator('[data-testid^="runtime-thread-"]').first()).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('thread-run-line')).toHaveCount(0);
  expect(await sessions()).toHaveLength(1);

  // In a running thread the same group opens New work item: from the popup at
  // once, from a sent message after asking.
  const box = page.locator('[data-testid^="runtime-thread-"]').first().getByRole('textbox');
  await box.fill('/bugf');
  await popup.getByRole('option', { name: /^\/bugfix / }).click();
  await expect(page).toHaveURL(/#\/factory\/new/);
  await expect(page.getByTestId('factory-flow')).toContainText(presetName('/bugfix'));
  await page.goBack();
  await expect(box).toHaveValue('');
  await box.fill('/feat Rank exact matches first');
  await box.press('Enter');
  await expect(ask).toContainText('The agent here would get the text');
  await ask.getByRole('button', { name: 'Send to Factory' }).click();
  await expect(page).toHaveURL(/#\/factory\/new/);
  await expect(page.getByLabel('What should change?')).toHaveValue('Rank exact matches first');
  await expect(page.getByTestId('factory-flow')).toContainText('Feature Implementation');
  expect(errors).toEqual([]);
  await ctx.dispose();
});

test('real daemon: an item created from a thread’s draft follows its run live on its page', async ({ page }) => {
  test.setTimeout(90_000);
  const { ctx, base, workspaceId, errors } = await project(page);
  const presets = `${base}/api/v1/thread-flows/presets`;
  const list: FlowPreset[] = (await (await ctx.get(`${presets}?workspace_id=${workspaceId}`)).json()).presets;
  const perf = list.find((p) => p.id === 'performance-optimization')!;
  const saved = await ctx.post(presets, { data: { workspace_id: workspaceId, name: 'Asks', shortcut: '/asks', category: 'performance', config: {
    ...perf.config, read_only: true, max_ram_percent: 100, min_free_disk_gb: 0, steps: perf.config.steps.filter((s) => s.key === 'perf_scan'),
    roles: { ...perf.config.roles, planner: { provider: 'claude', model: null, effort: null } },
    // Long enough for the page to be open before the question arrives.
    instructions: `Local test only.\nOTTO_FAKE: sleep 4000\nOTTO_FAKE: reply ${JSON.stringify({ questions: [{ question: 'Which index?', options: ['Trigram', 'Prefix'] }] })}`,
  } } });
  expect(saved.ok(), await saved.text()).toBe(true);
  await page.goto('/#/threads/new');
  await page.getByTestId('new-thread-input').fill('/asks Add an index');
  await page.getByTestId('new-thread-to-factory').click();
  await expect(page.getByTestId('factory-flow')).toContainText('Asks');
  await page.getByTestId('factory-create').click();
  await expect(page.getByRole('heading', { name: /Add an index/ })).toBeVisible();
  await expect(page.getByText('Which index?').first()).toBeHidden();
  await expect(page.getByText('Which index?').first()).toBeVisible({ timeout: 20_000 });
  expect(errors).toEqual([]);
  await ctx.dispose();
});
