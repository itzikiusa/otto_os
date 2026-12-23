import { test, expect, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { agentStep, cancelStarted, chain, createWorkflow, settled, startRun, waitRun, wfApi, type WfApi } from './workflowsFixture';
import { openRun, runRow, runsTab } from './workflowsUi';

// Who started a run (the owner's ask: "show the actual name, either the user
// or channel"): the run header and every Runs row say it in one phrase —
// "Dana Levi in #payments (Slack)", "by <person>", "scheduled" — the raw ids
// only in the title, "Open in Slack" only when the run has the message's
// link. The daemon resolves Slack names; the bare harness has no Slack, so
// the Slack-started runs are served through page.route over real runs
// (test-plan.md §7), once with names and once with ids only. A manual run's
// "by <name>" is the daemon's own.

const NAMED = {
  kind: 'chat', source: 'slack', user_id: 'U03D6L7RH', channel_id: 'C0BJ0N7NFKR',
  user_name: 'Dana Levi', channel_name: '#payments',
  thread_url: 'https://acme.slack.com/archives/C0BJ0N7NFKR/p1764400000000100',
};
const IDS = { kind: 'chat', source: 'slack', user_id: 'U03D6L7RH', channel_id: 'C0BJ0N7NFKR', user_name: 'U03D6L7RH', channel_name: 'C0BJ0N7NFKR' };
const SHOTS = process.env.OTTO_SHOTS_DIR;

let api: WfApi;
test.beforeAll(async ({}, info) => {
  if (!(info.project.name === 'desktop-browser')) return;
  api = await wfApi('E2E Run origin');
});
test.afterEach(async () => {
  await cancelStarted(api);
});
test.afterAll(async () => {
  await api?.ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(!(info.project.name === 'desktop-browser'), 'not this project');
  await page.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, api.ws);
});

/** Serve run `id`'s page with `origin` as its overview's origin. */
async function serveOrigin(page: Page, id: string, origin: object): Promise<void> {
  await page.route(`**/api/v1/workflow-runs/${id}`, async (route) => {
    const res = await route.fetch();
    const r = await res.json();
    r.overview = { ...r.overview, origin };
    await route.fulfill({ response: res, json: r });
  });
}

async function shoot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  await mkdir(SHOTS, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme, reducedMotion: 'reduce' });
    await page.evaluate((value) => {
      localStorage.setItem('otto_scheme', value);
      document.documentElement.dataset.scheme = value;
    }, scheme);
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.screenshot({ path: `${SHOTS}/${name}-${scheme}.png`, animations: 'disabled' });
  }
}

test('the run header names who started it; the ids stay in the title; Open in Slack only with the link', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Origin header', chain(agentStep('a', 'Answer')));
  const run = await startRun(api, wf);
  await waitRun(api, run, settled);

  // A person's run from Otto: the daemon's own "by <name>".
  await openRun(page, wf, run);
  await expect(page.getByTestId('wf-run-origin')).toHaveText(/^by \S/);

  await serveOrigin(page, run, NAMED);
  await page.reload();
  const fact = page.getByTestId('wf-run-origin');
  await expect(fact).toContainText('Dana Levi in #payments (Slack)');
  await expect(fact).not.toContainText('U03D6L7RH');
  await expect(fact).toHaveAttribute('title', 'Slack user U03D6L7RH · Slack channel C0BJ0N7NFKR');
  await expect(page.getByTestId('wf-run-origin-link')).toHaveText('Open in Slack');
  await expect(page.getByTestId('wf-run-origin-link')).toHaveAttribute('href', NAMED.thread_url);
  await shoot(page, 'run-header');

  // No name known yet, no message link: the ids show as before, no link.
  await page.unroute(`**/api/v1/workflow-runs/${run}`);
  await serveOrigin(page, run, IDS);
  await page.reload();
  await expect(page.getByTestId('wf-run-origin')).toContainText('U03D6L7RH in C0BJ0N7NFKR (Slack)');
  await expect(page.getByTestId('wf-run-origin-link')).toHaveCount(0);
});

test('every Runs row says who started it: beside the workflow when it wasn’t started here, else in its tooltip; Open in Slack is in its menu', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Origin rows', chain(agentStep('a', 'Answer')));
  const [slack, manual, scheduled] = [await startRun(api, wf), await startRun(api, wf), await startRun(api, wf)];
  for (const id of [slack, manual, scheduled]) await waitRun(api, id, settled);
  const served: Record<string, object> = { [slack]: NAMED, [scheduled]: { kind: 'schedule' } };
  await page.route((u) => u.pathname.endsWith(`/workspaces/${api.ws}/workflow-runs`), async (route) => {
    const res = await route.fetch();
    const body = await res.json();
    for (const it of body.items) if (served[it.id]) it.origin = served[it.id];
    await route.fulfill({ response: res, json: body });
  });
  await runsTab(page);
  const ctx = (id: string) => runRow(page, id).getByTestId('wf-run-row-context');
  await expect(runRow(page, slack).locator('.tr-title')).toHaveText('E2E Origin rows');
  await expect(ctx(slack)).toHaveText('Dana Levi in #payments (Slack)');
  await expect(ctx(slack)).toHaveAttribute('title', /U03D6L7RH/);
  await expect(ctx(manual)).toHaveCount(0);
  await expect(runRow(page, manual).locator('.tr-main')).toHaveAttribute('title', /^E2E Origin rows · by \S/);
  await expect(ctx(scheduled)).toHaveText('scheduled');
  await shoot(page, 'runs-list');

  await runRow(page, slack).click({ button: 'right' });
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Open in Slack' })).toBeVisible();
  await page.keyboard.press('Escape');
  await runRow(page, manual).click({ button: 'right' });
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Open' }).first()).toBeVisible();
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Open in Slack' })).toHaveCount(0);
});
