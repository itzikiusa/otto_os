import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace, seedShellSession } from './seed';
import { openNewSessionSheet, openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Workspace-less ("scratch") sessions (desktop-browser only).
//
// A session started with "No workspace" in the New Session sheet lives in the
// daemon's hidden, system-owned scratch workspace (`id: "scratch"`, root =
// the daemon $HOME): it shows under the sidebar's "No workspace" group, is
// listed by `GET /workspaces/scratch/sessions`, survives a reload, and can be
// archived like any other session. The scratch workspace itself never shows in
// `GET /workspaces` and rejects edits with 409.
// ─────────────────────────────────────────────────────────────────────────────

let ctx: APIRequestContext;
let base = '';
let wsA = '';
// Unique per run: scratch sessions are global on the shared daemon, and a
// failed attempt's session (or its archived row) must not match the retry's.
const TITLE = `e2e scratch ${Date.now().toString(36)}`;

test.beforeAll(async () => {
  const a = await apiCtx();
  ctx = a.ctx;
  base = a.base;
  wsA = await seedWorkspace(ctx, base);
  // An existing session so the Agents page renders panes (not the first-run coach).
  await seedShellSession(ctx, base, wsA);
});

test.afterAll(async () => {
  await ctx?.dispose();
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    // The sidebar lists EVERY workspace's sessions by default, and the suite runs
    // 4 parallel workers against ONE daemon — pin it to this workspace. The
    // "No workspace" group stays global (scratch sessions always are), which is
    // why every assertion below filters by TITLE and never counts rows.
    localStorage.setItem('otto_nav_all_ws', '0');
  }, wsA);
});

/** The Agents inbox's "No workspace" rows (each row names it on line 1). */
function scratchGroup(page: Page) {
  const rows = page.locator('[data-testid="agents-list"] .ai-row[data-workspace="scratch"] .tr-main');
  return { label: rows.first(), rows };
}

async function scratchSessions(): Promise<{ id: string; title: string; workspace_id: string; archived: boolean }[]> {
  const r = await ctx.get(`${base}/api/v1/workspaces/scratch/sessions`);
  if (!r.ok()) throw new Error(`GET /workspaces/scratch/sessions → ${r.status()} ${await r.text()}`);
  return r.json();
}

test.describe('scratch sessions', () => {
  test('New Session → No workspace: home notice, sidebar group, API listing, reload, archive', async ({ page }) => {
    await openPage(page, 'agents');

    // Open the sheet via ⌘T (falls back to the TabBar + button).
    const dialog = await openNewSessionSheet(page);

    // The Workspace switch (under Options): current workspace vs no workspace.
    await dialog.getByTestId('ns-options').click();
    const noWs = dialog.getByRole('radio', { name: 'No workspace' });
    await expect(noWs).toHaveAttribute('aria-checked', 'false');
    await noWs.click();
    await expect(noWs).toHaveAttribute('aria-checked', 'true');

    // Scratch mode defaults the cwd to the daemon's home folder and says what
    // that means for trust/sandbox (the notice keys on the cwd being ~).
    const scratchWs = await (await ctx.get(`${base}/api/v1/workspaces/scratch`)).json();
    await expect(dialog.locator('#ns-cwd')).toHaveValue(scratchWs.root_path);
    await expect(dialog.locator('.home-notice')).toContainText('trusted for, and may write anywhere under, ~');

    // Pick the plain shell (no external CLI needed in the throwaway daemon).
    await dialog.locator('.provider-card', { hasText: 'shell' }).locator('.card-main').click();
    await dialog.locator('#ns-title').fill(TITLE);
    await dialog.getByRole('button', { name: 'Start session' }).click();
    await expect(dialog).toHaveCount(0, { timeout: 10_000 });

    // Sidebar: the "No workspace" group lists it (not the flat Agents list).
    const group = scratchGroup(page);
    await expect(group.label).toBeVisible({ timeout: 10_000 });
    await expect(group.rows.filter({ hasText: TITLE })).toHaveCount(1);

    // API: it belongs to the hidden scratch workspace.
    const created = (await scratchSessions()).find((s) => s.title === TITLE);
    expect(created?.workspace_id).toBe('scratch');

    // Reload → still listed under the group (loaded beside the workspace's).
    await page.reload();
    await expect(scratchGroup(page).rows.filter({ hasText: TITLE })).toHaveCount(1, { timeout: 20_000 });

    // Archive via the row menu → leaves the group, lands in Archived.
    await scratchGroup(page).rows.filter({ hasText: TITLE }).first().click({ button: 'right' });
    await expect(page.locator('.ctx-menu')).toBeVisible();
    await page.getByRole('menuitem', { name: 'Archive', exact: true }).click();
    await expect(scratchGroup(page).rows.filter({ hasText: TITLE })).toHaveCount(0, { timeout: 10_000 });
    await expect.poll(
      async () => (await scratchSessions()).find((s) => s.id === created!.id)?.archived,
      { timeout: 15_000 },
    ).toBe(true);
    await page.getByTestId('archived-toggle').click();
    await expect(page.locator('[data-testid="agents-history-list"] [data-state="archived"]', { hasText: TITLE })).toBeVisible();
  });

  test('the scratch workspace is hidden from GET /workspaces and system-owned (409 on edit)', async () => {
    const list = await (await ctx.get(`${base}/api/v1/workspaces`)).json();
    expect((list as { id: string }[]).some((w) => w.id === 'scratch')).toBe(false);

    const scratch = await ctx.get(`${base}/api/v1/workspaces/scratch`);
    expect(scratch.ok()).toBe(true);
    expect((await scratch.json()).id).toBe('scratch');

    const patch = await ctx.patch(`${base}/api/v1/workspaces/scratch`, { data: { name: 'renamed' } });
    expect(patch.status()).toBe(409);

    // Only the session routes exist under `scratch`: the implicit Editor every
    // user holds there must not reach another workspace-scoped API.
    for (const path of ['workflows', 'connections', 'mcp-servers']) {
      const r = await ctx.get(`${base}/api/v1/workspaces/scratch/${path}`);
      expect(r.status(), `/workspaces/scratch/${path}`).toBe(404);
    }
    // The API client works without a workspace, but Scratch holds none of its
    // rows: what is saved through it lands in the caller's own workspace.
    const env = await ctx.post(`${base}/api/v1/workspaces/scratch/api-client/environments`, { data: { name: 'From scratch', variables: {} } });
    expect(env.ok(), await env.text()).toBe(true);
    const saved = await env.json() as { id: string; workspace_id: string };
    expect(saved.workspace_id).not.toBe('scratch');
    expect((list as { id: string }[]).map((w) => w.id)).toContain(saved.workspace_id);
    await ctx.delete(`${base}/api/v1/workspaces/${saved.workspace_id}/api-client/environments/${saved.id}`);
    const del = await ctx.delete(`${base}/api/v1/workspaces/scratch`);
    expect(del.status()).toBe(409);
    const members = await ctx.put(`${base}/api/v1/workspaces/scratch/members`, { data: { members: [] } });
    expect(members.status()).toBe(409);
  });
});
