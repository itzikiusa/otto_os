import { test, expect, type APIResponse } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { isDesktopProject } from './perf';
import { apiCtx, tempDir } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import type { FactoryItemDetail, FlowPreset, FlowRunSnapshot } from '../src/lib/api/types';

// A Factory run that waits for the person is seen from any page: the Factory
// entry's badge, and in Threads the folded group's note, the run's row and
// "Only what needs you". A failed one reads Failed and is not counted.
// The REAL daemon and engine with scripted agents: no Otto route is mocked.
const SHOTS = process.env.OTTO_E2E_SHOTS;

test('real daemon: a waiting run is signalled outside Factory, live; a failed one only reads Failed', async ({ page }, info) => {
  test.skip(!isDesktopProject(info.project.name), 'desktop navigator');
  test.setTimeout(150_000);
  const { ctx, base } = await apiCtx();
  const json = async (r: APIResponse) => { expect(r.ok(), await r.text()).toBe(true); return r.json(); };
  const api = `${base}/api/v1`;
  const dir = tempDir('otto-e2e-factory-needs-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args]);
  git('init', '-q', '-b', 'main');
  writeFileSync(join(dir, 'search.ts'), 'export const first = (items: string[]) => items[0];\n');
  git('add', '.');
  git('-c', 'user.name=Test User', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'Baseline');
  const wid: string = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Search tools', root_path: dir } }))).id;
  const repo: string = (await json(await ctx.post(`${api}/workspaces/${wid}/repos`, { data: { path: dir, name: 'search' } }))).id;
  const presets: FlowPreset[] = (await json(await ctx.get(`${api}/thread-flows/presets?workspace_id=${wid}`))).presets;
  const perf = presets.find((p) => p.id === 'performance-optimization')!;
  const flow = async (name: string, script: string): Promise<string> => (await json(await ctx.post(`${api}/thread-flows/presets`, { data: {
    workspace_id: wid, name, category: 'performance', config: {
      ...perf.config, read_only: true, max_ram_percent: 100, min_free_disk_gb: 0, steps: perf.config.steps.filter((s) => s.key === 'perf_scan'),
      roles: { ...perf.config.roles, planner: { provider: 'claude', model: null, effort: null } },
      instructions: `Local test only.\nOTTO_FAKE: ${script}`,
    } } }))).id;
  const asks = await flow('Asks', `reply ${JSON.stringify({ questions: [{ question: 'Which index?', options: ['Trigram', 'Prefix'] }] })}`);
  const fails = await flow('Fails', 'fail auth');
  const runOf = async (id: string): Promise<FlowRunSnapshot> => json(await ctx.get(`${api}/thread-flows/${id}`));
  const item = async (id: string): Promise<FactoryItemDetail> => json(await ctx.get(`${api}/factory/items/${id}`));
  const create = async (title: string, flow_id: string): Promise<FactoryItemDetail> =>
    json(await ctx.post(`${api}/workspaces/${wid}/factory/items`, { data: { title, request: title, repo_id: repo, flow_id } }));
  const state = (id: string, want: string) => expect.poll(async () => (await item(id)).state, { timeout: 60_000 }).toBe(want);

  const broken = await create('Broken lookup', fails);
  await state(broken.id, 'failed');
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '0'); // the rail's entry speaks its badge
    localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
  }, wid);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  // Only a failed run: the folded group and its row say so, the badge stays quiet.
  await page.goto('/#/threads/new');
  const group = page.getByTestId('threads-group-factory-runs');
  const toggle = group.getByRole('button', { name: /Factory runs/ });
  const note = page.getByTestId('threads-group-note-factory-runs');
  const entry = page.getByTestId('rail-factory');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false', { timeout: 45_000 });
  await expect(note).toHaveText('1 failed');
  await toggle.click();
  const failedLead = (await runOf((await item(broken.id)).flow_run_id!)).run.root_session_id!;
  await expect(page.getByTestId(`thread-status-${failedLead}`)).toHaveText('Failed');
  await toggle.click();
  await expect(entry).toBeVisible();
  await expect(entry).not.toHaveAccessibleName(/waiting on you/);

  // An item asks: the badge and the group say so without a reload.
  const asking = await create('Add an index', asks);
  await state(asking.id, 'needs_you');
  await expect(entry).toHaveAccessibleName(/, 1 waiting on you$/);
  await expect(note).toHaveText('1 needs you');
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/factory-needs-you-folded.png` });

  // A run Factory did not start counts too, once.
  const started: FlowRunSnapshot = await json(await ctx.post(`${api}/workspaces/${wid}/thread-flows/start`, { data: { preset_id: asks, prompt: 'Pick an index', cwd: dir } }));
  await expect.poll(async () => (await runOf(started.run.id)).run.status, { timeout: 60_000 }).toBe('waiting_input');
  await expect(entry).toHaveAccessibleName(/, 2 waiting on you$/);
  await expect(note).toHaveText('2 need you');

  // "Only what needs you" keeps both runs and drops the failed one.
  await page.getByTestId('threads-needs-filter').click();
  await toggle.click();
  await expect(page.getByTestId(`thread-status-${started.run.root_session_id}`)).toHaveText('Needs you');
  await expect(page.getByTestId(`thread-row-${failedLead}`)).toHaveCount(0);
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/factory-needs-you-filter.png` });
  await expectNoHorizontalOverflow(page);
  await page.getByTestId('threads-needs-filter').click();

  // The same from a cold start on another page, then both are settled.
  await page.goto('/#/git');
  await page.reload();
  await expect(entry).toHaveAccessibleName(/, 2 waiting on you$/, { timeout: 45_000 });
  await json(await ctx.post(`${api}/thread-flows/${started.run.id}/control`, { data: { action: 'cancel' } }));
  await expect(entry).toHaveAccessibleName(/, 1 waiting on you$/);
  await json(await ctx.post(`${api}/factory/items/${asking.id}/control`, { data: { action: 'stop' } }));
  await expect(entry).not.toHaveAccessibleName(/waiting on you/);

  // The failed one goes on, or starts over: a run of its own for the same request.
  const first = await item(broken.id);
  await page.goto(`/#/factory/${broken.id}`);
  await expect(page.getByTestId('result-continue')).toHaveText('Continue', { timeout: 20_000 });
  await page.getByTestId('result-start_over').click();
  await expect.poll(async () => { const d = await item(broken.id); return d.state === 'failed' && !!d.flow_run_id && d.flow_run_id !== first.flow_run_id; }, { timeout: 60_000 }).toBe(true);
  expect((await item(broken.id)).request).toBe(first.request);
  expect(errors).toEqual([]);
  await ctx.dispose();
});
