import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// A session is Working while an agent it started is working: the row says why,
// and every "N working" counts it, a structured thread before Threads was opened.

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let sid = '';
const SHOTS = process.env.OTTO_E2E_SHOTS;

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'one desktop engine');
  ({ ctx, base } = await apiCtx());
  wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Pirlo', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBe(true);
  sid = ((await r.json()) as { id: string }).id;
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_rail_expanded', '1');
  }, wsId);
  const thread = (id: string, kind: string) => ({
    id, workspace_id: wsId, provider: 'claude', title: `Thread with a ${kind}`, cwd: '/tmp', status: 'idle', access_mode: 'default',
    created_by: 'u', created_at: '2026-12-22T10:00:00Z', last_active_at: '2026-12-22T10:00:00Z', last_sequence: 1, meta: {},
    background_tasks: [{ id: 'b1', kind, label: 'b1', started_at: '2026-12-22T10:00:00Z' }],
    capabilities: {},
  });
  await page.route(/\/api\/v1\/runtime-sessions(\?.*)?$/, (route) =>
    route.request().method() === 'GET' ? route.fulfill({ json: [thread('rt-agent', 'agent'), thread('rt-command', 'command')] }) : route.fallback());
});

test.afterEach(async () => {
  await ctx?.dispose();
});

test('working agents show on the row and in every count', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/home');
  const activity = page.getByRole('button', { name: /working/ }).filter({ hasText: 'All activity' });
  // The thread whose agent works; not the one with a background command.
  await expect(activity).toContainText('1 working', { timeout: 20_000 });

  await page.goto('/#/agents');
  const word = page.getByTestId(`agents-status-${sid}`);
  await expect(word).toHaveText(/\S/, { timeout: 20_000 });
  const send = (ev: object) => page.evaluate(async (e) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.applyEvent(e);
  }, { session_id: sid, workspace_id: wsId, ...ev });
  await send({ type: 'session_agents', working_agents: 2 });
  await send({ type: 'session_status', status: 'working' });
  await expect(word).toHaveText(/Working/);
  await expect(page.locator('[title*="Working: 2 agents running"]').first()).toBeAttached();
  await expect(activity).toContainText('2 working');
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/child-agents-${s}.png`, animations: 'disabled' });
  }
});
