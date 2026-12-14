import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

interface DraftBody {
  text: string;
  images: unknown[];
  context: unknown[];
  model?: string | null;
  model_default?: boolean;
  effort?: string | null;
  access_mode?: string | null;
  fresh_context?: boolean;
  provider?: string | null;
}

interface StoredDraft {
  revision: number;
  draft: DraftBody | null;
}

interface DraftFixtureOptions {
  /** Number of initial PUT /alpha/draft attempts that fail with 503. */
  alphaFailCount: number;
  /** Which 1-based PUT /alpha/draft attempt should pause until `releaseAlpha()` is called. */
  holdAlphaPut?: number;
  /** Seed split layout (`alpha` + `beta` open side-by-side) in localStorage. */
  split?: boolean;
}

function makeDraft(text: string): DraftBody {
  return {
    text,
    images: [],
    context: [],
    model_default: false,
    effort: null,
    access_mode: null,
    fresh_context: false,
    provider: null,
  };
}

// Only the disposable workspace and test user id come from the isolated E2E daemon.
// Both runtime threads, their snapshots, and draft persistence are local route stubs.
async function setupFixture(page: Page, opts: DraftFixtureOptions) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Draft retry switch');
  const owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();

  await taskTheme(page);
  await page.addInitScript(
    ({ ws, split }) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_firstrun_dismissed', '1');
      if (split) {
        localStorage.setItem(
          'otto_threads_v1',
          JSON.stringify({ paneIds: ['alpha', 'beta'], focusedSessionId: 'alpha', layoutMode: 'split', sidebarOpen: true }),
        );
      } else {
        localStorage.removeItem('otto_threads_v1');
      }
    },
    { ws: workspace, split: !!opts.split },
  );

  const time = new Date().toISOString();
  const rows = [
    {
      id: 'alpha',
      workspace_id: workspace,
      provider: 'codex',
      native_thread_id: 'native-alpha',
      title: 'Alpha release checklist',
      cwd: '/sample',
      status: 'idle',
      access_mode: 'approval-required',
      created_by: owner,
      created_at: time,
      last_active_at: time,
      last_sequence: 2,
      meta: {},
      capabilities: { efforts: [] },
    },
    {
      id: 'beta',
      workspace_id: workspace,
      provider: 'codex',
      native_thread_id: 'native-beta',
      title: 'Beta review notes',
      cwd: '/sample',
      status: 'idle',
      access_mode: 'approval-required',
      created_by: owner,
      created_at: time,
      last_active_at: time,
      last_sequence: 2,
      meta: {},
      capabilities: { efforts: [] },
    },
  ];

  const drafts: Record<string, StoredDraft> = {
    alpha: { revision: 0, draft: null },
    beta: { revision: 1, draft: makeDraft('Beta saved note') },
  };
  const alphaPuts: string[] = [];
  const betaPuts: string[] = [];
  const unexpected: string[] = [];

  let releaseAlpha!: () => void;
  const alphaHeld = new Promise<void>((resolve) => {
    releaseAlpha = resolve;
  });

  await page.route(`**/api/v1/workspaces/${workspace}/runtime-sessions`, (route) => route.fulfill({ json: rows }));
  await page.route('**/api/v1/runtime-sessions', (route) => route.fulfill({ json: rows }));
  await page.route(`**/api/v1/workspaces/${workspace}/mcp/servers`, (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/mcp/gateway/tools?*', (route) => route.fulfill({ json: { tools: [] } }));
  await page.routeWebSocket('**/ws/events*', () => {});

  for (const row of rows) {
    const path = `**/api/v1/runtime-sessions/${row.id}`;
    await page.route(path, (route) => route.fulfill({ json: row }));
    await page.route(path + '/**', async (route) => {
      const req = route.request();
      const suffix = new URL(req.url()).pathname.split('/' + row.id + '/')[1];
      if (suffix === 'events') {
        return route.fulfill({
          json: {
            kind: 'snapshot',
            snapshot_sequence: 2,
            snapshot: {
              provider_session: { status: 'ready', provider: 'codex', cwd: row.cwd, updated_at: time, last_error: null },
              provider_thread: { native_thread_id: row.native_thread_id, updated_at: time },
              turns: [{ id: `turn-${row.id}`, status: 'completed', started_at: time, completed_at: time }],
              turn_items: [
                {
                  id: `msg-${row.id}`,
                  turn_id: `turn-${row.id}`,
                  ordinal: 1,
                  type: 'assistant_message',
                  text: `Synthetic reply in ${row.title}.`,
                  created_at: time,
                },
              ],
              runtime_requests: [],
              plans: [],
              mcp_servers: [],
            },
          },
        });
      }
      if (suffix === 'draft') {
        if (req.method() === 'GET') {
          return route.fulfill({ json: drafts[row.id] });
        }
        if (req.method() === 'PUT') {
          const payload = req.postDataJSON() as { revision: number; draft: DraftBody };
          if (row.id === 'alpha') {
            alphaPuts.push(payload.draft.text);
            const attempt = alphaPuts.length;
            if (opts.holdAlphaPut === attempt) {
              await alphaHeld;
            }
            if (attempt <= opts.alphaFailCount) {
              return route.fulfill({
                status: 503,
                json: { message: 'Draft storage temporarily unavailable.' },
              });
            }
            const next: StoredDraft = { revision: drafts.alpha.revision + 1, draft: payload.draft };
            drafts.alpha = next;
            return route.fulfill({ json: next });
          }
          betaPuts.push(payload.draft.text);
          const next: StoredDraft = { revision: drafts.beta.revision + 1, draft: payload.draft };
          drafts.beta = next;
          return route.fulfill({ json: next });
        }
      }
      if (req.method() !== 'GET') unexpected.push(`${row.id}:${req.method()}:${suffix}`);
      return route.fulfill({ json: [] });
    });
  }

  return { alphaPuts, betaPuts, unexpected, releaseAlpha };
}

test('single-pane thread switch during delayed draft Retry keeps Thread B uncorrupted and recovers Thread A cleanly', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const { alphaPuts, unexpected, releaseAlpha } = await setupFixture(page, {
    alphaFailCount: 1,
    holdAlphaPut: 2,
  });

  await page.goto('/#/threads/alpha');
  const alphaThread = page.getByTestId('runtime-thread-alpha');
  await expect(alphaThread).toBeVisible({ timeout: 30_000 });
  const alphaStatus = alphaThread.getByTestId('runtime-draft-status');
  await expect(alphaStatus).toHaveAttribute('data-state', 'saved');

  const alphaText = 'Alpha draft awaiting retry';
  const alphaComposer = alphaThread.getByTestId('runtime-composer');
  await alphaComposer.fill(alphaText);

  const retryBtn = alphaStatus.getByRole('button', { name: 'Retry', exact: true });
  await expect(alphaStatus).toHaveAttribute('data-state', 'error');
  await expect(alphaStatus).toContainText('Draft not saved');
  await expect(retryBtn).toBeVisible();
  await expect.poll(() => alphaPuts.length).toBe(1);
  await taskEvidence(page, 'thread-a-draft-error');

  // Trigger Retry (held in flight) and immediately switch to Thread B.
  await retryBtn.focus();
  await expect(retryBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect.poll(() => alphaPuts.length).toBe(2);
  await expect(alphaStatus).toHaveAttribute('data-state', 'saving');

  const betaRow = page.getByTestId('thread-row-beta').locator('.tr-main');
  try {
    await betaRow.click();
    const betaThread = page.getByTestId('runtime-thread-beta');
    await expect(betaThread).toBeVisible();
    await expect(alphaThread).toHaveCount(0);

    const betaComposer = betaThread.getByTestId('runtime-composer');
    const betaStatus = betaThread.getByTestId('runtime-draft-status');
    await expect(betaComposer).toHaveValue('Beta saved note');
    await expect(betaStatus).toHaveAttribute('data-state', 'saved');
    await expect(betaComposer).toBeFocused();

    // Release Thread A's delayed 200 success while viewing Thread B.
    const alphaPutDone = page.waitForResponse(
      (resp) => resp.url().endsWith('/alpha/draft') && resp.request().method() === 'PUT',
    );
    releaseAlpha();
    expect((await alphaPutDone).status()).toBe(200);

    // Wait past microtask/tick and debounce to verify no stale status leak or focus steal.
    await page.waitForTimeout(600); // ui-guards: allow — proves no late focus steal or stale status leak on Thread B
    await expect(betaThread).toBeVisible();
    await expect(alphaThread).toHaveCount(0);
    await expect(betaComposer).toHaveValue('Beta saved note');
    await expect(betaStatus).toHaveAttribute('data-state', 'saved');
    await expect(betaStatus).not.toContainText('Draft not saved');
    await expect(betaComposer).toBeFocused();
    await taskEvidence(page, 'thread-b-unaffected');
  } finally {
    releaseAlpha();
  }

  // Return to Thread A: its retried draft is saved cleanly and focus lands in its composer.
  await page.getByTestId('thread-row-alpha').locator('.tr-main').click();
  await expect(alphaThread).toBeVisible();
  await expect(alphaComposer).toHaveValue(alphaText);
  await expect(alphaStatus).toHaveAttribute('data-state', 'saved');
  await expect(alphaStatus).not.toContainText('Draft not saved');
  await expect(alphaComposer).toBeFocused();
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'thread-a-recovered');

  expect(alphaPuts).toEqual([alphaText, alphaText]);
  expect(unexpected).toEqual([]);
});

test('split-pane switch away during delayed draft Retry does not steal focus or active pane back to Thread A', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1400, height: 860 });
  const { alphaPuts, unexpected, releaseAlpha } = await setupFixture(page, {
    alphaFailCount: 1,
    holdAlphaPut: 2,
    split: true,
  });

  await page.goto('/#/threads');
  const alphaPane = page.getByTestId('thread-pane-alpha');
  const betaPane = page.getByTestId('thread-pane-beta');
  await expect(alphaPane).toBeVisible({ timeout: 30_000 });
  await expect(betaPane).toBeVisible({ timeout: 30_000 });

  const alphaComposer = alphaPane.getByTestId('runtime-composer');
  const alphaStatus = alphaPane.getByTestId('runtime-draft-status');
  const betaComposer = betaPane.getByTestId('runtime-composer');
  const betaStatus = betaPane.getByTestId('runtime-draft-status');

  await expect(alphaStatus).toHaveAttribute('data-state', 'saved');
  await expect(betaStatus).toHaveAttribute('data-state', 'saved');
  await expect(betaComposer).toHaveValue('Beta saved note');

  const alphaText = 'Alpha split draft retry';
  await alphaComposer.click();
  await alphaComposer.fill(alphaText);

  const retryBtn = alphaStatus.getByRole('button', { name: 'Retry', exact: true });
  await expect(alphaStatus).toHaveAttribute('data-state', 'error');
  await expect(retryBtn).toBeVisible();
  await expect.poll(() => alphaPuts.length).toBe(1);

  // Trigger Retry on Thread A while keeping the PUT delayed.
  await retryBtn.focus();
  await expect(retryBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect.poll(() => alphaPuts.length).toBe(2);
  await expect(alphaStatus).toHaveAttribute('data-state', 'saving');

  try {
    // Switch to Thread B, then click non-focusable shell chrome so focus drops to <body>
    // while Thread B stays the active pane (`aria-current="true"`).
    await betaPane.getByText('Synthetic reply in Beta review notes.').click();
    await expect(betaPane).toHaveAttribute('aria-current', 'true');
    await expect(alphaPane).not.toHaveAttribute('aria-current', 'true');
    await page.locator('nav[aria-label="Modules"]').click({ position: { x: 2, y: 2 } });
    await expect
      .poll(() => page.evaluate(() => document.activeElement === document.body))
      .toBe(true);
    await expect(betaPane).toHaveAttribute('aria-current', 'true');

    const alphaPutDone = page.waitForResponse(
      (resp) => resp.url().endsWith('/alpha/draft') && resp.request().method() === 'PUT',
    );
    releaseAlpha();
    expect((await alphaPutDone).status()).toBe(200);

    await expect(alphaStatus).toHaveAttribute('data-state', 'saved');
    await page.waitForTimeout(600); // ui-guards: allow — proves Thread A's settled retry never steals focus or active pane back

    await expect(alphaComposer).toHaveValue(alphaText);
    await expect(alphaComposer).not.toBeFocused();
    await expect(betaPane).toHaveAttribute('aria-current', 'true');
    await expect(alphaPane).not.toHaveAttribute('aria-current', 'true');
    await expect(betaComposer).toHaveValue('Beta saved note');
    await expect(betaStatus).toHaveAttribute('data-state', 'saved');
    await taskEvidence(page, 'split-pane-stale-retry');
  } finally {
    releaseAlpha();
  }

  expect(alphaPuts).toEqual([alphaText, alphaText]);
  expect(unexpected).toEqual([]);
});

test('focused Retry on Thread A never drops focus to document.body across failure and recovery', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const { alphaPuts, unexpected, releaseAlpha } = await setupFixture(page, {
    alphaFailCount: 2,
    holdAlphaPut: 3,
  });

  await page.goto('/#/threads/alpha');
  const alphaThread = page.getByTestId('runtime-thread-alpha');
  await expect(alphaThread).toBeVisible({ timeout: 30_000 });
  const alphaComposer = alphaThread.getByTestId('runtime-composer');
  const alphaStatus = alphaThread.getByTestId('runtime-draft-status');
  await expect(alphaStatus).toHaveAttribute('data-state', 'saved');

  const alphaText = 'Alpha keyboard retry focus';
  await alphaComposer.fill(alphaText);
  const retryBtn = alphaStatus.getByRole('button', { name: 'Retry', exact: true });
  await expect(alphaStatus).toHaveAttribute('data-state', 'error');
  await expect(retryBtn).toBeVisible();
  await expect.poll(() => alphaPuts.length).toBe(1);

  // First Retry fails again: focus must return to the remounted Retry button, never document.body.
  await retryBtn.focus();
  await expect(retryBtn).toBeFocused();
  await page.keyboard.press('Enter');
  await expect.poll(() => alphaPuts.length).toBe(2);
  await expect(alphaStatus).toHaveAttribute('data-state', 'error');
  await expect(retryBtn).toBeFocused();

  // Second Retry succeeds after a delay: Retry button unmounts, focus moves cleanly to Thread A's composer.
  await page.keyboard.press('Enter');
  await expect.poll(() => alphaPuts.length).toBe(3);
  await expect(alphaStatus).toHaveAttribute('data-state', 'saving');
  await expect(retryBtn).toHaveCount(0);

  try {
    releaseAlpha();
    await expect(alphaStatus).toHaveAttribute('data-state', 'saved');
    await expect(alphaComposer).toBeFocused();
    const activeTag = await page.evaluate(() => document.activeElement?.tagName ?? null);
    expect(activeTag).toBe('TEXTAREA');
    await expect(alphaComposer).toHaveValue(alphaText);
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'thread-a-retry-refocus');
  } finally {
    releaseAlpha();
  }

  expect(alphaPuts).toEqual([alphaText, alphaText, alphaText]);
  expect(unexpected).toEqual([]);
});
