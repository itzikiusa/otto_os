import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import type { FlowPreset, FlowRunSnapshot } from '../src/lib/api/types';

// Real API, daemon, worktree, runtime sessions, WebSocket and browser. The
// isolated Playwright daemon resolves provider CLIs to local scripted doubles.
// No network provider or token is needed. A reply repeated by six scanners
// must yield one candidate and a visible shortfall, never six findings.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const capture = async (page: Page, name: string) => {
  await expectNoHorizontalOverflow(page);
  if (SHOTS) await page.screenshot({ path: SHOTS + '/factory-' + name + '.png' });
};

async function setupDiscovery(page: Page, durationMs: number, model: string | null = null) {
  const { ctx, base } = await apiCtx();
  const dir = tempDir('otto-e2e-discovery-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args]);
  git('init', '-q');
  writeFileSync(join(dir, 'search.ts'), 'export function first(items: string[]) { return items.slice()[0]; }\n');
  git('add', 'search.ts');
  git('-c', 'user.name=Test User', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'Baseline');
  const workspace = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Search tools', root_path: dir } });
  expect(workspace.ok()).toBe(true);
  const workspaceId: string = (await workspace.json()).id;
  const presets = base + '/api/v1/thread-flows/presets';
  const list: FlowPreset[] = (await (await ctx.get(presets + '?workspace_id=' + workspaceId)).json()).presets;
  const perf = list.find((p) => p.id === 'performance-optimization')!;
  const reply = JSON.stringify({ summary: 'Inspect allocation hot paths.', findings: [{
    title: 'Avoid copying the input', severity: 'major', file_path: 'search.ts', line_start: 1,
    claim: 'The first item can be read directly', evidence: 'slice() copies all items to access one.',
  }] });
  const config = {
    ...perf.config, read_only: true, max_ram_percent: 100, min_free_disk_gb: 0,
    steps: perf.config.steps.filter((s) => s.key === 'perf_scan'),
    roles: { ...perf.config.roles, planner: { provider: 'claude', model, effort: null } },
    instructions: 'Local test only.\nOTTO_FAKE: sleep ' + durationMs + '\nOTTO_FAKE: reply ' + reply,
  };
  const saved = await ctx.post(presets, { data: { workspace_id: workspaceId, name: 'Discovery', shortcut: '/discover', category: 'performance', config } });
  expect(saved.ok(), await saved.text()).toBe(true);
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
  }, workspaceId);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  return { ctx, base, errors, workspaceId };
}

test('an invalid model stops at launch with the request and settings intact', async ({ page }) => {
  const { ctx, base, workspaceId } = await setupDiscovery(page, 0, 'unavailable-fixture-model');
  try {
    await page.goto('/#/threads/new');
    const request = '/discover Check lookup time';
    await page.getByTestId('new-thread-input').fill(request);
    await page.getByTestId('flow-perf-example').click();
    const started = page.waitForResponse((r) => r.url().endsWith('/thread-flows/start') && r.request().method() === 'POST');
    await page.getByTestId('flow-launch').click();
    expect((await started).status()).toBe(400);
    const error = page.getByTestId('flow-launch-error');
    await expect(error).toContainText("has no model 'unavailable-fixture-model'");
    await expect(page.getByTestId('flow-quick-summary')).toContainText('1 step · 6 agents · read-only');
    await expect(page.getByTestId('new-thread-input')).toHaveValue(request);
    await expect(page.getByTestId('flow-quick-parallel')).toHaveValue('6');
    await capture(page, 'invalid-model');
    await page.getByTestId('flow-quick-options-toggle').click();
    await expect(error.getByRole('button', { name: 'Edit preset' })).toBeVisible();
    await page.getByRole('button', { name: 'Clear flow preset' }).click();
    await expect(error).toHaveCount(0);
    const list = await ctx.get(base + '/api/v1/workspaces/' + workspaceId + '/thread-flows');
    expect((await list.json()).runs).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('real flow launches six discovery turns, pauses to rethink and resumes with evidence', async ({ page }) => {
  test.setTimeout(100_000);
  const { ctx, base, errors } = await setupDiscovery(page, 3500);
  await page.goto('/#/threads/new');
  await page.getByTestId('new-thread-input').fill('/perf Improve search latency');
  await page.getByTestId('flow-perf-example').click();
  await expect(page.getByTestId('flow-passes')).toHaveValue('5');
  await expect(page.getByTestId('flow-verify-attempts')).toHaveValue('5');
  await expect(page.getByTestId('flow-speedup')).toHaveValue('10');
  await expect(page.getByTestId('flow-target')).toHaveValue('100');
  await expect(page.getByTestId('flow-capacity')).toContainText('6 writing');
  await page.getByTestId('flow-quick-worktrees').fill('2');
  await page.getByTestId('flow-quick-worktrees').blur();
  await expect(page.getByTestId('flow-capacity')).toContainText('Up to 6 active · 2 writing');
  await capture(page, 'worktrees');
  await page.getByTestId('flow-match-trees').click();
  await expect(page.getByTestId('flow-quick-worktrees')).toHaveValue('6');
  await expect(page.getByTestId('flow-quick-parallel')).toHaveValue('6');
  await capture(page, 'launch');
  await page.getByTestId('new-thread-input').fill('/discover Inspect search latency');
  await page.getByTestId('flow-perf-example').click();
  await page.getByTestId('flow-passes').fill('1');
  await page.getByTestId('flow-passes').blur();
  await expect(page.getByTestId('flow-capacity')).toContainText('6 scan turns');
  const started = page.waitForResponse((r) => r.url().endsWith('/thread-flows/start') && r.request().method() === 'POST');
  await page.getByTestId('flow-launch').click();
  const response = await started;
  expect(response.ok(), await response.text()).toBe(true);
  const start: FlowRunSnapshot = await response.json();
  const read = async (): Promise<FlowRunSnapshot> => (await ctx.get(base + '/api/v1/thread-flows/' + start.run.id)).json();
  try {
    expect(start.run.config.finding_target).toBe(100);
    expect(start.run.config.roles.planner.provider).toBe('claude');
    await expect(page.getByTestId('factory-active')).toContainText('6 / 6', { timeout: 15_000 });
    await expect(page.getByTestId('runtime-bg-waiting')).toHaveCount(0);
    await capture(page, 'discovery');
    await page.getByTestId('factory-redirect').click();
    await page.getByTestId('flow-direction-text').fill('Include the cost of copying the input.');
    await page.getByTestId('flow-rethink').check();
    await page.getByTestId('flow-direct-submit').click();
    await expect(page.getByTestId('thread-flow-resume')).toBeVisible();
    await capture(page, 'paused');
    await page.getByTestId('thread-flow-resume').click();
    await expect.poll(async () => (await read()).run.status, { timeout: 45_000 }).toBe('completed');
    await expect(page.getByTestId('factory-candidates')).toContainText('1 / 100');
    await page.getByTestId('factory-report').click();
    await expect(page.getByTestId('factory-outcome')).toContainText('99 short');
    await expect(page.getByTestId('factory-result')).toContainText('Include the cost of copying the input.');
    await capture(page, 'finished');
    const done = await read();
    expect(done.run.directions?.[0].plan).toContain('Inspect allocation');
    expect(done.findings[0].status).toBe('unverified');
    expect(done.agents.filter((a) => a.role === 'scanner' && a.status === 'done')).toHaveLength(6);
    expect(new Set(done.agents.filter((a) => a.role === 'scanner').map((a) => a.lens)).size).toBe(6);
    expect(errors).toEqual([]);
  } catch (e) {
    const state = await read();
    console.log('Run', state.run.status, state.run.error_message, state.agents.map((a) => [a.role, a.status, a.activity.slice(0, 140)]));
    throw e;
  } finally {
    await ctx.dispose();
  }
});

test('six identical discovery jobs respect both two and six active slots', async ({ page }) => {
  test.setTimeout(100_000);
  const durationMs = 2_000;
  const { ctx, base, errors } = await setupDiscovery(page, durationMs);
  async function run(slots: number) {
    await page.goto('/#/threads/new');
    await page.getByTestId('new-thread-input').fill('/discover Inspect search latency');
    await page.getByTestId('flow-perf-example').click();
    for (const [name, value] of [['passes', 1], ['quick-planners', 6], ['quick-parallel', slots]] as const) {
      const input = page.getByTestId('flow-' + name);
      await input.fill(String(value));
      await input.blur();
    }
    await expect(page.getByTestId('flow-capacity')).toContainText('6 scan turns');
    const started = page.waitForResponse((r) => r.url().endsWith('/thread-flows/start') && r.request().method() === 'POST');
    await page.getByTestId('flow-launch').click();
    const response = await started;
    expect(response.ok(), await response.text()).toBe(true);
    const start: FlowRunSnapshot = await response.json();
    expect(start.run.config.max_parallel_agents).toBe(slots);
    expect(start.run.config.extra_planners).toHaveLength(5);
    const read = async (): Promise<FlowRunSnapshot> => (await ctx.get(base + '/api/v1/thread-flows/' + start.run.id)).json();
    await expect(page.getByTestId('factory-active')).toContainText(slots + ' / ' + slots, { timeout: 20_000 });
    await capture(page, 'slots-' + slots);
    await expect.poll(async () => (await read()).run.status, { timeout: 30_000 }).toBe('completed');
    const snap = await read();
    const jobs = snap.agents.filter((a) => a.role === 'scanner' && a.status === 'done');
    expect(jobs).toHaveLength(6);
    expect(snap.findings).toHaveLength(1);
    // Measure the same six scanner turns on the daemon clock. No assumption
    // about absolute latency or minimum speedup on a loaded CI machine.
    const zero = Math.min(...jobs.map((j) => Date.parse(j.started_at)));
    const timeline = jobs.map((j) => ({
      lens: j.lens, startMs: Date.parse(j.started_at) - zero, endMs: Date.parse(j.finished_at!) - zero,
    })).sort((a, b) => a.startMs - b.startMs);
    const peak = Math.max(...timeline.map((t) => timeline.filter((j) => j.startMs <= t.startMs && j.endMs > t.startMs).length));
    expect(peak).toBe(slots);
    await page.getByTestId('factory-graph').click();
    await page.getByTestId('factory-switch-map').click();
    await expect(page.getByTestId('factory-timeline')).toContainText(slots + ' peak overlap');
    await capture(page, 'timing-' + slots);
    return { slots, peak, elapsedMs: Math.max(...timeline.map((j) => j.endMs)), timeline };
  }
  try {
    const two = await run(2);
    const six = await run(6);
    expect(two.timeline.map((t) => t.lens).sort()).toEqual(six.timeline.map((t) => t.lens).sort());
    expect(errors).toEqual([]);
    if (SHOTS) writeFileSync(join(SHOTS, 'parallel.json'), JSON.stringify({ durationMs, two, six }, null, 2));
  } finally {
    await ctx.dispose();
  }
});
