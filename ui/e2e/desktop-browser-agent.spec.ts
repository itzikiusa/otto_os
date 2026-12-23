import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace, seedShellSession } from './seed';
import { openPage } from './helpers';

// Browser ⇄ agent embedding:
//  - the Browser page hosts an agent dock (attach/start a session, its
//    terminal, and an ask bar that submits page + marks + question);
//  - the right panel embeds the Browser module with an ask bar aimed at the
//    active session. The classic panel requires the native desktop shell.
//
// The reader-mode page fetch is mocked in the browser context (see
// desktop-browser-reader.spec.ts for why — the daemon's fetch is netguard-
// checked and never pointed at a local fixture). Session creation, marks, and
// the `/browser/ask` POST are REAL calls against the isolated test daemon;
// the ask target is a `shell` provider session (a `cat` PTY), so the block
// the daemon writes echoes back in its scrollback.

const FIXTURE_URL = 'https://example.invalid/agent-fixture';

test.describe.configure({ mode: 'serial' });

let ctx: APIRequestContext;
let base: string;
let wsId = '';
let shellId = '';
let loads = 0;

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  wsId = await seedWorkspace(ctx, base);
  shellId = await seedShellSession(ctx, base, wsId);

  loads = 0;
  await page.route('**/browser/page?url=**', (route) => {
    const load = ++loads;
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        url: FIXTURE_URL,
        title: 'Agent Fixture',
        markdown: `Fixture body for the browser-agent E2E. Load ${load}.`,
        html: `<p>Fixture body for the browser-agent E2E. Load ${load}.</p>`,
        engine: 'mock',
        degraded: false,
      }),
    });
  });

  // The daemon refuses to move a tab to a host it can't resolve, and the page
  // then goes back to the tab's saved address, ending a mark in progress. The
  // page read is mocked, so its tab update has to succeed as well.
  await page.route('**/api/v1/browser/tabs/*', async (route) => {
    if (route.request().method() !== 'PATCH') return route.fallback();
    const id = new URL(route.request().url()).pathname.split('/').pop();
    const tabs = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/browser/tabs`)).json()) as { id: string }[];
    await route.fulfill({ json: { ...tabs.find((t) => t.id === id), ...route.request().postDataJSON() } });
  });

  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_right_open', '1');
    localStorage.setItem('otto.pagePrefs', JSON.stringify({ browser: { view: 'reader' } }));
  }, wsId);
});

test.afterEach(async () => {
  await ctx?.dispose();
});

async function openFixture(page: Page): Promise<void> {
  await page.getByPlaceholder('e.g. https://example.com').fill(FIXTURE_URL);
  const before = loads;
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  // Wait for THIS load: a tab restored after a reload already shows the same
  // page, and a new load ends any mark started on the old one.
  await expect.poll(() => loads).toBeGreaterThan(before);
  await expect(page.locator('.reader')).toContainText(`Load ${loads}.`, { timeout: 15_000 });
  await expect(page.locator('.reader .page-title')).toHaveText('Agent Fixture');
}

async function markHeading(page: Page, note: string): Promise<void> {
  await page.getByRole('button', { name: 'Mark passage' }).click();
  await page.locator('.reader .page-title').click();
  await page.getByLabel('Note for this mark').fill(note);
  await page.getByRole('button', { name: 'Save mark' }).click();
  await expect(page.locator('.notes-rail')).toContainText(note);
}

/** The agent is the Browser's Detail pane (Agent view): open it when the
 *  window is too narrow for it to open by itself. */
async function showAgent(page: Page): Promise<void> {
  await expect(page.getByPlaceholder('e.g. https://example.com')).toBeVisible({ timeout: 15_000 });
  const show = page.getByRole('button', { name: 'Show agent', exact: true });
  if (await show.isVisible()) await show.click();
}

test('browser page: dock starts detached, attaches a session, ask sends page + marks', async ({ page }) => {
  // Room for the page and its Detail pane side by side (no Side panel).
  await page.addInitScript(() => localStorage.setItem('otto_right_open', '0'));
  await page.goto('/#/browser');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
  await showAgent(page);

  const dock = page.getByRole('region', { name: 'Browser agent' });
  await expect(dock).toContainText('No session attached');
  // Detached → the ask bar is disabled with a hint, never a dead input.
  const ask = page.getByLabel('Ask the agent about this page');
  await expect(ask).toBeDisabled();
  await expect(ask).toHaveAttribute('placeholder', /Attach or start an agent/);

  // Attach the seeded shell session via the picker (the shared ctxMenu).
  await dock.getByRole('button', { name: 'Attach…' }).click();
  await page.getByRole('menuitem', { name: /E2E Shell/ }).click();
  await expect(dock).toContainText('E2E Shell');
  // Its terminal mounts inside the dock.
  await expect(dock.locator('.xterm')).toBeVisible({ timeout: 15_000 });

  // A user-requested session follows the view between a sheet and a rail.
  await openFixture(page);
  await ask.fill('Still drafting');
  await page.getByTestId('open-side-panel').click();
  await expect(page.locator('.rpanel')).toBeVisible();
  await page.getByTestId('open-side-panel').click();
  await expect(ask).toHaveValue('Still drafting');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('dialog', { name: 'Agent' })).toContainText('E2E Shell');
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(dock).toContainText('E2E Shell');
  await expect(ask).toHaveValue('Still drafting');
  // The binding survives a reload (persisted per workspace).
  await page.reload();
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
  await showAgent(page);
  await expect(page.getByRole('region', { name: 'Browser agent' })).toContainText('E2E Shell');
  await expect(page.locator('.reader .page-title')).toHaveText('Agent Fixture', { timeout: 15_000 });

  await openFixture(page);
  await markHeading(page, 'this heading');

  // A fresh mark nudges the ask bar: focused, with the "just marked" hint,
  // and the marks chip counts it.
  await expect(ask).toBeFocused();
  await expect(ask).toHaveAttribute('placeholder', /element you just marked/);
  await expect(page.locator('.askbar .marks-chip')).toContainText('1 mark');

  const askReq = page.waitForRequest(
    (req) => req.url().includes('/browser/ask') && req.method() === 'POST',
  );
  await ask.fill('what does the marked element do?');
  await ask.press('Enter');
  const req = await askReq;
  const body = req.postDataJSON() as { session_id: string; url: string; text: string; annotation_ids: string[] };
  expect(body.session_id).toBe(shellId);
  expect(body.url).toBe(FIXTURE_URL);
  expect(body.text).toBe('what does the marked element do?');
  expect(body.annotation_ids).toHaveLength(1);
  const resp = await req.response();
  expect(resp?.ok()).toBeTruthy();
  // Sent → cleared.
  await expect(ask).toHaveValue('');

  // The daemon wrote the fenced block + question into the session — the
  // shell echoes it back, so it's visible in the embedded terminal. Assert on
  // the TAIL of the block (the head scrolls out of xterm's rendered rows).
  await expect(dock.locator('.xterm')).toContainText('Question from user', { timeout: 15_000 });
  await expect(dock.locator('.xterm')).toContainText('what does the marked element do?');
  await expect(dock.locator('.xterm')).toContainText('Selector: h2');

  // Detach → back to the empty state; the session itself is untouched.
  await dock.getByRole('button', { name: 'Detach session' }).click();
  await expect(dock).toContainText('No session attached');
  const still = await ctx.get(`${base}/api/v1/sessions/${shellId}`);
  expect(still.ok()).toBeTruthy();
});

test('browser page: "New agent" creates a session bound to the dock without leaving the page', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_right_open', '0'));
  await page.goto('/#/browser');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
  await showAgent(page);
  const dock = page.getByRole('region', { name: 'Browser agent' });

  // The default provider is whatever the daemon reports; the test daemon's
  // shell provider is what a fresh install falls back to when no agent CLI
  // is installed, so this stays hermetic either way.
  const createReq = page.waitForRequest(
    (req) => req.url().endsWith(`/workspaces/${wsId}/sessions`) && req.method() === 'POST',
  );
  await dock.getByRole('button', { name: 'New agent' }).click();
  const req = await createReq;
  const body = req.postDataJSON() as { kind: string; title: string; meta: Record<string, unknown> };
  expect(body.kind).toBe('agent');
  expect(body.title).toBe('Browser agent');
  expect(body.meta.origin).toBe('browser');
  expect(body.meta.browser).toBe(true);
  const resp = await req.response();
  if (resp?.ok()) {
    await expect(dock).toContainText('Browser agent');
    // Still on the Browser page — quiet create never routes to the session.
    await expect(page).toHaveURL(/#\/browser/);
  } else {
    // No spawnable provider in this environment: surfaced as a toast, dock
    // stays detached rather than binding a phantom session.
    await expect(page.locator('.toast, [role="alert"]').first()).toBeVisible();
    await expect(dock).toContainText('No session attached');
  }
});

async function openBrowserPanel(page: Page): Promise<void> {
  const panel = page.locator('#side-panel-content');
  if (!(await panel.isVisible())) await page.getByTestId('open-side-panel').click();
  await panel.getByRole('button', { name: 'Open another tab' }).click();
  await page.getByRole('menuitemcheckbox', { name: /^Browser(?: \d+)?$/ }).click();
  await expect(page.getByTestId('rpanel-tab-browser')).toHaveAttribute('aria-selected', 'true');
}

test('agent mode: the Side panel stays on the Browser module in a web session', async ({ page }) => {
  await page.route('**/api/v1/workspaces/*/browser/tabs', (route) => route.fulfill({ json: [] }));
  await openPage(page, 'agents');
  await page.getByRole('button', { name: /E2E Shell/ }).first().click();
  const panel = page.locator('.rpanel');
  await expect(panel).toBeVisible();
  await openBrowserPanel(page);

  // No version switch inside the panel any more — the choice is a setting.
  await expect(panel.getByRole('group', { name: 'Browser version' })).toHaveCount(0);
  // The default is the Browser module: its URL bar + an ask bar aimed at the
  // active session.
  await expect(panel.getByPlaceholder('e.g. https://example.com', { exact: true })).toBeVisible();
  await expect(panel.getByPlaceholder('Search or enter URL…')).toHaveCount(0);
  const ask = panel.getByLabel('Ask the agent about this page');
  await expect(ask).toBeVisible();
  await expect(ask).toBeDisabled();
  // No page open yet → disabled with the "open a page" hint, not the
  // "attach a session" one (the session is the pane beside it).
  await expect(ask).toHaveAttribute('placeholder', /Open a page first/);
  // No embedded dock inside the panel — the session IS the main pane.
  await expect(panel.getByRole('region', { name: 'Browser agent' })).toHaveCount(0);

  // The classic panel uses native tabs. A web session keeps the module even
  // when this device has the classic preference.
  await openPage(page, 'settings/browser');
  await expect(page.getByRole('radio', { name: /Classic session browser/ })).toBeDisabled();
  await page.evaluate(() => localStorage.setItem('otto_browser_panel_version', 'v1'));
  await page.reload();
  await expect(page.getByRole('radio', { name: /The Browser module/ })).toBeChecked();
  await openPage(page, 'agents');
  await page.getByRole('button', { name: /E2E Shell/ }).first().click();
  await openBrowserPanel(page);
  await expect(panel.getByPlaceholder('e.g. https://example.com', { exact: true })).toBeVisible();
});
