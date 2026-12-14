import { test, expect, type Page } from '@playwright/test';
import { openPage, expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// ─────────────────────────────────────────────────────────────────────────────
// The notification bell lives in the sidebar (Navigator header / collapsed
// Rail) — one spot on every page (desktop-browser only).
//
// It used to float over the top-right corner of the center column, which forced
// every non-Agents page to reserve a full-height 42px right gutter (dead space)
// and put the bell in a different place on Agents (inside the tab bar). Now:
//   • no floating anchor, and module content reaches the right edge;
//   • the bell is in the Navigator, and in the Rail when collapsed;
//   • its panel opens beside the sidebar, clamped into the viewport, and a list
//     long enough to overflow the window scrolls inside the panel.
// ─────────────────────────────────────────────────────────────────────────────

/** Serve N unread notices so the badge shows and the panel list overflows. */
async function mockNotices(page: Page, n: number): Promise<NoticeStream> {
  const stream = await isolateNoticeStream(page);
  const notices = Array.from({ length: n }, (_, i) => ({
    id: `n${i}`,
    created_at: new Date(Date.now() - i * 60_000).toISOString(),
    read: false,
    kind: 'info',
    severity: i % 5 === 0 ? 'warn' : 'info',
    title: `Notice ${i}`,
    body: 'A notice body long enough to wrap onto a second line in the panel.',
    source_key: null,
    action: null,
  }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, async (route) => {
    if (route.request().method() === 'GET') {
      await route.fulfill({ json: notices });
    } else {
      await route.fulfill({ status: 204, body: '' });
    }
  });
  await page.route(/\/api\/v1\/notifications\/read-all$/, (route) =>
    route.fulfill({ status: 204, body: '' }),
  );
  return stream;
}

async function setRail(page: Page, expanded: boolean): Promise<void> {
  await page.addInitScript((v) => {
    try {
      localStorage.setItem('otto_rail_expanded', v);
    } catch {
      /* storage blocked — the default (expanded) applies */
    }
  }, expanded ? '1' : '0');
}

test('bell sits in the Navigator and module pages keep no right gutter', async ({ page }) => {
  const stream = await mockNotices(page, 60);
  await setRail(page, true);
  await openPage(page, 'git');

  await expect(page.locator('.bell-anchor')).toHaveCount(0);
  const bell = page.locator('.navigator .nav-head').getByRole('button', { name: 'Notifications' });
  await expect(bell).toBeVisible();
  await expect(bell.locator('.count-bubble')).toHaveText('60');

  // Exercise the same server-frame filter used for the shared daemon. A
  // following unrelated event is an ordering barrier: it must reach the real
  // browser event bus before asserting the exact mocked count again.
  await page.evaluate(async () => {
    const path = '/src/lib/live.ts';
    const { appLive } = await import(/* @vite-ignore */ path);
    const off = appLive.on(['fixture_notice_barrier'], () => {
      document.documentElement.dataset.noticeBarrier = 'received';
      off();
    });
  });
  await expect.poll(() => stream.connected).toBe(true);
  for (let i = 0; i < 3; i++) {
    stream.inject({ type: 'notification', notice: {
      id: `parallel-notice-${i}`, created_at: new Date().toISOString(), read: false,
      kind: 'system', severity: 'info', title: `Unrelated parallel notice ${i}`,
      body: 'A different test created this notice.', source_key: null, action: null,
    } });
  }
  stream.inject({ type: 'fixture_notice_barrier' });
  await expect(page.locator('html')).toHaveAttribute('data-notice-barrier', 'received');
  await expect(bell.locator('.count-bubble')).toHaveText('60');

  // The content pane is not padded on the right for a bell anymore.
  const padEnd = await page
    .locator('.center > .content')
    .evaluate((el) => getComputedStyle(el).paddingInlineEnd);
  expect(padEnd).toBe('0px');

  // The panel opens beside the sidebar and stays fully on screen even though
  // 60 notices are far taller than the window — the list scrolls inside it.
  await bell.click();
  const panel = page.getByRole('dialog', { name: 'Notifications' });
  await expectFullyInViewport(page, panel, 'notification panel');
  const navBox = (await page.locator('.navigator').boundingBox())!;
  const panelBox = (await panel.boundingBox())!;
  expect(panelBox.x).toBeGreaterThanOrEqual(navBox.x + navBox.width);
  const list = panel.locator('.panel-list');
  expect(await list.evaluate((el) => el.scrollHeight > el.clientHeight)).toBe(true);

  // Escape closes it.
  await page.keyboard.press('Escape');
  await expect(panel).toHaveCount(0);
});

test('collapsed Rail carries the bell and its panel stays in the viewport', async ({ page }) => {
  await mockNotices(page, 3);
  await setRail(page, false);
  // >1024 wide: 641–1024 is the tablet shell, which always shows the Navigator.
  await page.setViewportSize({ width: 1180, height: 520 });
  await openPage(page, 'mcp');

  const bell = page.locator('.rail').getByRole('button', { name: 'Notifications' });
  await expect(bell).toBeVisible();
  await bell.click();
  await expectFullyInViewport(
    page,
    page.getByRole('dialog', { name: 'Notifications' }),
    'notification panel',
  );
});

// ─────────────────────────────────────────────────────────────────────────────
// Redesign: the panel reads as the bell's own popover (anchored + caret), unread
// survives opening, session notices group per session, long failures clamp
// behind "Show details", and Clear lives behind ⋯ + a confirm.
// ─────────────────────────────────────────────────────────────────────────────

type MockNotice = {
  id: string;
  created_at: string;
  read: boolean;
  kind: 'credential' | 'session' | 'system';
  severity: 'info' | 'warn' | 'error';
  title: string;
  body: string;
  source_key: string | null;
  action: { type: 'open_session'; session_id: string } | null;
};

/** Pass /ws/events through to the daemon but DROP its `notification` events:
 *  other specs on the shared daemon raise notices in parallel, and their live
 *  ingest added rows to a panel these tests mock exactly (unread "3" vs "2",
 *  S12-304). Everything else on the stream still flows. */
interface NoticeStream {
  readonly connected: boolean;
  inject(event: unknown): void;
}

async function isolateNoticeStream(page: Page): Promise<NoticeStream> {
  let receive: ((message: string | Buffer) => void) | undefined;
  await page.routeWebSocket(/\/ws\/events/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((m) => server.send(m));
    receive = (m) => {
      if (typeof m === 'string' && /"type"\s*:\s*"notification"/.test(m)) return;
      ws.send(m);
    };
    server.onMessage(receive);
  });
  return {
    get connected() { return receive !== undefined; },
    inject(event) {
      if (!receive) throw new Error('notification fixture event stream is not connected');
      receive(JSON.stringify(event));
    },
  };
}

/** Serve exactly `notices`; every mutation succeeds. Returns the read hit log. */
async function mockList(
  page: Page,
  notices: MockNotice[],
): Promise<{ readAll: number; readIds: string[] }> {
  const hits = { readAll: 0, readIds: [] as string[] };
  await isolateNoticeStream(page);
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, async (route) => {
    if (route.request().method() === 'GET') await route.fulfill({ json: notices });
    else await route.fulfill({ status: 204, body: '' });
  });
  await page.route(/\/api\/v1\/notifications\/(?!settings).+$/, async (route) => {
    const url = route.request().url();
    if (url.endsWith('/read-all')) hits.readAll++;
    // Bulk read (perf §15 N4): one POST /notifications/read {ids}.
    if (/\/notifications\/read$/.test(url)) {
      const ids = (route.request().postDataJSON() as { ids: string[] }).ids;
      hits.readIds.push(...ids);
      await route.fulfill({ json: { changed: ids.length } });
      return;
    }
    if (/\/notifications\/dismiss$/.test(url)) {
      const ids = (route.request().postDataJSON() as { ids: string[] }).ids;
      await route.fulfill({ json: { changed: ids.length } });
      return;
    }
    const m = /\/notifications\/([^/]+)\/read$/.exec(url);
    if (m) hits.readIds.push(m[1]);
    await route.fulfill({ status: 204, body: '' });
  });
  return hits;
}

const ago = (mins: number): string => new Date(Date.now() - mins * 60_000).toISOString();
const navBell = (page: Page) =>
  page.locator('.navigator .nav-head').getByRole('button', { name: /^Notifications/ });

test('panel is anchored to the bell with a caret, and unread survives opening', async ({ page }) => {
  const hits = await mockList(page, [
    { id: 'a', created_at: ago(1), read: false, kind: 'system', severity: 'info', title: 'Update ready', body: 'Otto 1.2 is available.', source_key: null, action: null },
    { id: 'b', created_at: ago(5), read: true, kind: 'system', severity: 'info', title: 'Old news', body: 'Already seen.', source_key: null, action: null },
  ]);
  await setRail(page, true);
  await openPage(page, 'git');

  const bell = navBell(page);
  await expect(bell.locator('.count-bubble')).toHaveText('1');
  await bell.click();
  const panel = page.getByRole('dialog', { name: 'Notifications' });
  await expectFullyInViewport(page, panel, 'notification panel');

  // Anchored: the panel starts right past the sidebar edge, a short hop from
  // the bell (which sits at the header's inline-end), and the bell's centre
  // falls inside the panel's vertical span.
  const b = (await bell.boundingBox())!;
  const p = (await panel.boundingBox())!;
  expect(p.x - (b.x + b.width)).toBeGreaterThan(0);
  expect(p.x - (b.x + b.width)).toBeLessThan(64);
  const bellMidY = b.y + b.height / 2;
  expect(bellMidY).toBeGreaterThan(p.y);
  expect(bellMidY).toBeLessThan(p.y + p.height);
  // The caret points back at the bell: vertically centred on it, poking out
  // of the panel's inline-start edge.
  const caret = (await page.locator('.nb-caret').boundingBox())!;
  expect(Math.abs(caret.y + caret.height / 2 - bellMidY)).toBeLessThan(3);
  expect(caret.x).toBeLessThan(p.x);

  // Opening does NOT mark read: the unread row keeps its dot, the badge stays
  // and "Mark all read" is live. Focus lands on the first row.
  await expect(panel.locator('.nb-item.unread')).toHaveCount(1);
  await expect(bell.locator('.count-bubble')).toHaveText('1');
  await expect(panel.getByRole('button', { name: 'Mark all read' })).toBeEnabled();
  await expect(panel.locator('.nb-row').first()).toBeFocused();
  expect(hits.readAll).toBe(0);
  expect(hits.readIds).toEqual([]);

  // Closing marks what you saw as read (per notice — never the server-wide
  // read-all), and focus returns to the bell. Wait for the intersection
  // observer's dwell confirmation. A quick close intentionally keeps it unread.
  await expect(panel.locator('.nb-item.unread')).toHaveAttribute('data-viewed', 'true');
  await page.keyboard.press('Escape');
  await expect(panel).toHaveCount(0);
  await expect(bell.locator('.count-bubble')).toHaveCount(0);
  await expect(bell).toBeFocused();
  await expect.poll(() => hits.readIds).toEqual(['a']);
  expect(hits.readAll).toBe(0);
});

test('session notices group per session; long failures clamp; Clear asks first', async ({ page }) => {
  const sk = (s: string): string => `session:s1:${s}`;
  const long = 'Codex update failed: ' + 'npm ERR! code ETIMEDOUT at registry.npmjs.org '.repeat(12);
  const go = { type: 'open_session' as const, session_id: 's1' };
  await mockList(page, [
    { id: 's3', created_at: ago(1), read: false, kind: 'session', severity: 'info', title: 'Session awaiting input', body: 'fix-login (claude) is idle and may be waiting for your input · was on: tests', source_key: sk('waiting'), action: go },
    { id: 's2', created_at: ago(8), read: false, kind: 'session', severity: 'info', title: 'Session awaiting input', body: 'fix-login (claude) is idle and may be waiting for your input.', source_key: sk('waiting'), action: go },
    { id: 's1', created_at: ago(20), read: true, kind: 'session', severity: 'info', title: 'Session awaiting input', body: 'fix-login (claude) is idle and may be waiting for your input.', source_key: sk('idle'), action: go },
    { id: 'e1', created_at: ago(3), read: false, kind: 'system', severity: 'error', title: 'CLI update failed', body: long, source_key: null, action: null },
  ]);
  await setRail(page, true);
  await openPage(page, 'git');

  const bell = navBell(page);
  // Two unread ROWS (one session group + one alert), coloured by the error.
  await expect(bell.locator('.count-bubble')).toHaveText('2');
  await expect(bell.locator('.count-bubble')).toHaveClass(/sev-error/);
  await bell.click();
  const panel = page.getByRole('dialog', { name: 'Notifications' });

  // One row for the session: its title, the short state line, and ×3.
  const rows = panel.locator('.nb-item');
  await expect(rows).toHaveCount(2);
  const session = rows.first();
  await expect(session.locator('.nb-title')).toHaveText('fix-login');
  await expect(session.locator('.nb-text')).toContainText('Waiting for your input');
  await expect(session.locator('.nb-count')).toHaveText('×3');
  await expect(session.getByRole('button', { name: /Go to session/ })).toBeVisible();
  // Compact: no per-row action button, the whole row is the target.
  expect((await session.boundingBox())!.height).toBeLessThan(64);

  // The long failure is clamped until "Show details" opens the full text.
  const alert = rows.nth(1);
  expect((await alert.locator('.nb-text').boundingBox())!.height).toBeLessThan(40);
  await alert.getByRole('button', { name: 'Show details' }).click();
  const detail = alert.locator('.nb-detail pre');
  await expect(detail).toBeVisible();
  expect((await detail.boundingBox())!.height).toBeLessThanOrEqual(161);
  await expect(alert.getByRole('button', { name: /Copy/ })).toBeVisible();

  // Clear is behind ⋯ and confirms before deleting.
  await panel.getByRole('button', { name: 'More notification actions' }).click();
  await page.getByText('Clear all notifications…').click();
  const confirm = page.getByRole('dialog', { name: 'Clear all notifications' });
  await expect(confirm).toBeVisible();
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  await expect(confirm).toHaveCount(0);
});

test('a failed load shows an error with Retry, not "all caught up"', async ({ page }) => {
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (route) =>
    route.fulfill({ status: 500, json: { error: 'boom' } }),
  );
  await setRail(page, true);
  await openPage(page, 'git');
  await navBell(page).click();
  const panel = page.getByRole('dialog', { name: 'Notifications' });
  // Other specs on the shared daemon can push notices over /ws/events while
  // the GET is failing: then the panel lists those rows with an inline
  // "Couldn’t refresh" banner instead of the empty-state error. Either way it
  // must settle (never spin forever) and offer Retry (S12-305).
  const failure = panel.locator('[role="alert"], [data-testid="load-stale"]').first();
  await expect(failure).toContainText(/Couldn’t (load|refresh) notifications/);
  await expect(failure.getByRole('button', { name: /Retry/ })).toBeVisible();
  await expect(panel.locator('[aria-busy="true"]')).toHaveCount(0);
  await expect(panel.getByText("You’re all caught up")).toHaveCount(0);
});

for (const failures of [0, 1, 2]) test(`keyboard dismiss keeps the next notice focused after ${failures} failed attempts`, async ({ page }) => {
  await taskTheme(page);
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const notices = ['a', 'b', 'c'].map<MockNotice>((id, i) => ({
    id, created_at: ago(i + 1), read: true, kind: 'system', severity: 'info',
    title: 'Notice ' + id.toUpperCase(), body: 'Already read.', source_key: null, action: null,
  }));
  const hits = await mockList(page, notices);
  const mutations: string[] = [];
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (path.startsWith('/api/v1/notifications') && !['GET', 'HEAD', 'OPTIONS'].includes(req.method())) {
      mutations.push(req.method() + ' ' + path);
    }
  });

  // Pause each DELETE so the optimistic removal and its focus target are
  // observable separately from rollback. GET reflects only a successful delete.
  let release: (() => void) | undefined;
  let calls = 0;
  const endpoint = '**/api/v1/notifications/b';
  await page.route(endpoint, async route => {
    const index = ++calls;
    await new Promise<void>(resolve => { release = resolve; });
    if (index <= failures) return route.fulfill({ status: 500, json: { error: 'Simulated failure' } });
    notices.splice(1, 1);
    await route.fulfill({ status: 204, body: '' });
  });
  await setRail(page, true);
  await openPage(page, 'git');
  const bell = navBell(page);
  await bell.press('Enter');
  const panel = page.getByRole('dialog', { name: 'Notifications', exact: true });
  const row = (name: string) => panel.locator('.nb-row').filter({ hasText: 'Notice ' + name });
  const dismiss = (name: string) => panel.getByRole('button', { name: 'Dismiss Notice ' + name, exact: true });
  const alert = panel.getByRole('alert');
  const retry = alert.getByRole('button', { name: 'Retry', exact: true });
  await expect(row('A')).toBeFocused();
  for (const next of [dismiss('A'), row('B'), dismiss('B')]) {
    await page.keyboard.press('Tab');
    await expect(next).toBeFocused();
  }
  for (let attempt = 1; attempt <= failures + 1; attempt++) {
    await page.keyboard.press('Enter');
    try {
      await expect.poll(() => calls).toBe(attempt);
      await expect(panel.locator('.nb-item')).toHaveCount(2);
      await expect(row('B')).toHaveCount(0);
      await expect(row('C')).toBeFocused();
    } finally {
      release?.();
    }
    if (attempt > failures) break;
    await expect(alert).toContainText('Couldn’t dismiss notification — it was restored.');
    await expect(panel.locator('.nb-item')).toHaveCount(3);
    await expect(row('B')).toBeVisible();
    await expect(row('C')).toBeFocused();
    await taskEvidence(page, 'restored-' + attempt);
    for (const next of [dismiss('C'), panel.getByRole('button', { name: 'More notification actions' }), retry]) {
      await page.keyboard.press('Tab');
      await expect(next).toBeFocused();
    }
  }
  await expect.poll(() => notices.length).toBe(2);
  await expect(alert).toHaveCount(0);
  await expect(row('C')).toBeFocused();
  await taskEvidence(page, 'dismissed');
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
  await expect(bell).toBeFocused();
  await page.reload();
  await bell.press('Enter');
  await expect(panel.locator('.nb-item')).toHaveCount(2);
  await expect(row('A')).toBeVisible();
  await expect(row('C')).toBeVisible();
  await expect(row('B')).toHaveCount(0);
  expect(mutations).toEqual(Array(failures + 1).fill('DELETE /api/v1/notifications/b'));
  expect(hits).toEqual({ readAll: 0, readIds: [] });
  expect(errors).toEqual([]);
});
