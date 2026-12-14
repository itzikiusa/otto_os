// Companion surfaces (X11/X12) on the isolated daemon, outside the Tauri
// shell: the menu-bar popover page (#/tray) and the phone pairing page
// (#/pair). Synthetic fixtures only — approvals / notifications are mocked,
// the pairing claim really goes to the isolated daemon (whose Tailscale CLI is
// pointed at nothing), no device, notification or account is touched.
// Measurements go to measurements.json in the test output folder.
import { expect, test, type Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { taskEvidence, taskTheme } from './task-evidence';
import { apiCtx } from './seed';
import { openRun } from './workflowsUi';
import { expectFullyInViewport } from './helpers';
import { cancelStarted, chain, createWorkflow, needsYou, node, settled, startRun, waitRun, wfApi, type WfApi } from './workflowsFixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(120_000);
let api: WfApi | undefined;
test.afterEach(async () => { await cancelStarted(api); await api?.ctx.dispose(); api = undefined; });

const now = new Date().toISOString();
const APPROVAL = { id: 'ap-1', title: 'Run kubectl delete pod (synthetic)', server_name: 'k8s-fixture', status: 'pending', created_at: now };
const NOTICES = [
  { id: 'n-wait', kind: 'session', severity: 'info', title: 'Deploy fix is waiting', body: 'Waiting for input', read: false, created_at: now, source_key: 'session:sess-1:waiting', action: { type: 'open_route', route: 'threads/th-1' } },
  { id: 'n-dup', kind: 'session', severity: 'info', title: 'Deploy fix is waiting', body: 'Waiting for input', read: false, created_at: now, source_key: 'session:sess-1:waiting', action: { type: 'open_route', route: 'threads/th-1' } },
];

async function hideDocument(page: Page, hidden: boolean) {
  await page.evaluate((h) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (h ? 'hidden' : 'visible') });
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => h });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

test('tray: visible targets, duplicate delivery, idle budget shown vs hidden', async ({ page, browserName }) => {
  api = await wfApi('Companion tray');
  await taskTheme(page);
  await page.setViewportSize({ width: 360, height: 520 });
  await page.route(/\/api\/v1\/mcp\/approvals\?status=pending/, (r) => r.fulfill({ json: [APPROVAL, APPROVAL] }));
  await page.route(/\/api\/v1\/notifications(\?|$)/, (r) => (r.request().method() === 'GET' ? r.fulfill({ json: NOTICES }) : r.fulfill({ status: 405, json: {} })));
  const apiReqs: { t: number; path: string; method: string }[] = [];
  const sockets: { url: string; opened: number; closed: number | null }[] = [];
  page.on('request', (r) => { const u = new URL(r.url()); if (u.pathname.startsWith('/api/')) apiReqs.push({ t: Date.now(), path: u.pathname + u.search, method: r.method() }); });
  page.on('websocket', (ws) => { const u = new URL(ws.url()); u.searchParams.delete('token'); u.searchParams.delete('access_token'); const rec = { url: u.pathname + u.search, opened: Date.now(), closed: null as number | null }; sockets.push(rec); ws.on('close', () => (rec.closed = Date.now())); });

  // Other workers start workflows on the same test daemon. Their approval
  // notices correctly wake the tray, so isolate those inputs during the
  // idle sample. Keep the real socket, subscription and all HTTP reads.
  const topics = new Set(['session_status', 'session_created', 'session_removed', 'notification', 'notifications_changed', 'mcp_approval_changed']);
  let idle = true;
  let notify!: () => void;
  await page.routeWebSocket(/\/ws\/events/, socket => {
    const server = socket.connectToServer();
    server.onMessage(message => {
      if (idle && typeof message === 'string' && topics.has(JSON.parse(message).type)) return;
      socket.send(message);
    });
    notify = () => socket.send(JSON.stringify({ type: 'notification', notice: NOTICES[0] }));
  });

  const t0 = Date.now();
  await page.goto('/#/tray');
  const needs = page.getByRole('region', { name: /Needs you/ }).or(page.locator('section[aria-labelledby="tray-needs"]'));
  await expect(page.locator('#tray-needs')).toHaveText(/Needs you · 2/);
  const firstPaint = Date.now() - t0;
  // Each row names its target; clicking opens that route (outside Tauri: the hash).
  const approvalRow = needs.getByRole('button', { name: /Run kubectl delete pod/ });
  await expect(approvalRow).toContainText('Approval · k8s-fixture');
  // Repeated delivery must not produce a second Needs you or Today row.
  const waitingRows = needs.getByRole('button', { name: /Deploy fix is waiting/ });
  await expect(waitingRows).toHaveCount(1);
  await expect(page.getByText('Deploy fix is waiting')).toHaveCount(1);
  const duplicateRows = await waitingRows.count();
  await taskEvidence(page, 'tray-loaded');

  // Idle while shown (socket up → event-fed, no polling expected beyond the first reads).
  const shownFrom = Date.now();
  await expect.poll(() => sockets.some((s) => s.url.includes('/ws/events') && s.closed === null), { timeout: 10_000 }).toBe(true);
  await page.waitForTimeout(5_000); // ui-guards: allow — measuring idle traffic over a fixed window
  const shownReqs = apiReqs.filter((r) => r.t >= shownFrom).length;
  expect(shownReqs).toBe(0);
  let heapShown: number | null = null;
  if (browserName === 'chromium') {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    const m = await cdp.send('Performance.getMetrics');
    heapShown = m.metrics.find((x) => x.name === 'JSHeapUsedSize')?.value ?? null;
  }

  // A delivered event must still wake exactly the affected list.
  const beforeNotice = apiReqs.length;
  notify();
  await expect.poll(() => apiReqs.slice(beforeNotice).map(r => r.path)).toEqual(['/api/v1/notifications']);
  await expect(waitingRows).toHaveCount(1);
  idle = false;

  // Hidden (window closed / popover hidden): socket closes, no requests.
  await hideDocument(page, true);
  // Give the hide a moment to close sockets, then record what is still open.
  await expect.poll(() => sockets.filter((s) => s.url.includes('/ws/events') && s.closed === null).length, { timeout: 10_000 }).toBe(0);
  const openWhileHidden = sockets.filter((s) => s.closed === null).map((s) => s.url);
  await expect(approvalRow).toHaveCount(0);
  await expect(waitingRows).toHaveCount(0);
  const hiddenFrom = Date.now();
  await page.waitForTimeout(6_000); // ui-guards: allow — proving absence of traffic while hidden
  const hiddenReqs = apiReqs.filter((r) => r.t >= hiddenFrom);
  // The tray only needs boot metadata. No provisional model warmups while hidden.
  expect(hiddenReqs).toEqual([]);

  // Shown again: one refresh, socket back.
  const reshownFrom = Date.now();
  await hideDocument(page, false);
  await expect.poll(() => sockets.filter((s) => s.url.includes('/ws/events') && s.closed === null).length, { timeout: 10_000 }).toBeGreaterThan(0);
  await expect.poll(() => apiReqs.filter((r) => r.t >= reshownFrom && r.path.includes('/mcp/approvals')).length).toBeGreaterThan(0);
  await expect(approvalRow).toHaveCount(1);
  expect(sockets.filter(s => s.url.includes('/ws/events'))).toHaveLength(2);

  // Opening an item: the approval row goes to MCP activity (where the decision is made).
  await approvalRow.click();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/mcp/activity');
  expect(apiReqs.filter((r) => r.method !== 'GET').map((r) => r.method + ' ' + r.path)).toEqual([]);

  writeFileSync(test.info().outputPath('measurements.json'), JSON.stringify({
    browser: browserName, firstPaintMs: firstPaint, shownIdle5sRequests: shownReqs, hiddenIdle6sRequests: hiddenReqs.length,
    hiddenRequestPaths: [...new Set(hiddenReqs.map((r) => r.path))], hiddenRequestOffsetsMs: hiddenReqs.map((r) => r.t - hiddenFrom),
    socketsOpenWhileHidden: openWhileHidden, sockets: sockets.map((s) => ({ url: s.url, openMs: s.opened - t0, closedMs: s.closed === null ? null : s.closed - t0 })),
    eventSocketsOpened: sockets.filter((s) => s.url.includes('/ws/events')).length, jsHeapUsedBytesShown: heapShown, duplicateWaitingRows: duplicateRows,
  }, null, 2));
});

test('the paired device list drops a missing phone after refresh and never changes the other device', async ({ page }) => {
  await taskTheme(page);
  const until = new Date(Date.now() + 86_400_000).toISOString();
  const devices = ['Missing phone', 'Office phone'].map((name, i) => ({
    id: 'demo-' + i, name, current: false, created_at: now, last_seen_at: now, idle_expires_at: until, expires_at: until,
  }));
  const writes: string[] = [];
  await page.route('**/api/v1/phone/**', route => {
    const req = route.request();
    if (req.method() !== 'GET') {
      writes.push(req.method());
      return route.abort();
    }
    if (req.url().endsWith('/devices')) return route.fulfill({ json: devices });
    if (req.url().endsWith('/status')) return route.fulfill({ json: { installed: false, serving: null } });
    return route.fulfill({ json: { device: null } });
  });
  await page.goto('/#/settings/phone-access');
  const list = page.getByRole('list', { name: 'Paired phones' });
  await expect(list.getByRole('listitem')).toHaveCount(2);
  // Loading, recovery and focus anchors belong outside the device list.
  await expect(list.locator(':scope > :not([role="listitem"])')).toHaveCount(0);
  await expect(list).toContainText('Missing phone');
  await taskEvidence(page, 'phone-list');
  // The synthetic directory changes elsewhere. No pairing or revocation is
  // performed. A read-only refresh must remove the obsolete target.
  devices.shift();
  await page.getByRole('button', { name: 'Check again' }).click();
  await expect(list.getByRole('listitem')).toHaveCount(1);
  await expect(list).toContainText('Office phone');
  await expect(list).not.toContainText('Missing phone');
  await taskEvidence(page, 'phone-list-refreshed');
  expect(writes).toEqual([]);
});

for (const mode of ['glass', 'reduced']) {
  test('phone notification drawer counts a repeated wait once on an opaque surface · ' + mode, async ({ page }) => {
    await taskTheme(page);
    await page.addInitScript(mode => localStorage.setItem('otto_reduce_transparency', mode === 'reduced' ? '1' : '0'), mode);
    await page.setViewportSize({ width: 390, height: 844 });
    const changes: string[] = [];
    await page.routeWebSocket(/\/ws\/events/, () => {});
    await page.route('**/api/v1/notifications**', route => {
      const req = route.request();
      if (req.method() === 'POST' && req.url().endsWith('/notifications/read')) return route.fulfill({ json: { changed: 2 } });
      if (req.method() !== 'GET') {
        changes.push(req.method());
        return route.abort();
      }
      if (new URL(req.url()).pathname.endsWith('/notifications')) return route.fulfill({ json: NOTICES });
      return route.continue();
    });
    await page.goto('/#/settings/appearance');
    const menu = page.getByTestId('bottomnav-menu');
    await menu.click();
    const bell = page.getByRole('button', { name: /^Notifications/ });
    await expect(bell.locator('.count-bubble')).toHaveText('1');
    await expect(menu).toHaveAttribute('title', /1 unread notification/);
    await bell.click();
    const drawer = page.getByRole('dialog', { name: 'Notifications' });
    await expectFullyInViewport(page, drawer);
    expect(await page.locator('html').getAttribute('data-transparency') === 'reduced').toBe(mode === 'reduced');
    const surface = await drawer.evaluate(panel => {
      const swatch = document.createElement('span');
      swatch.style.backgroundColor = 'var(--surface)';
      panel.append(swatch);
      const color = getComputedStyle(swatch).backgroundColor;
      swatch.remove();
      return color;
    });
    await expect(drawer).toHaveCSS('background-color', surface);
    await expect(page.locator('.nb-caret')).toHaveCSS('background-color', surface);
    await expect(drawer.locator('.nb-item.unread')).toHaveCount(1);
    await expect(drawer.locator('.nb-count')).toHaveText('×2');
    const row = drawer.locator('.nb-row').first();
    await expect(row).toBeFocused();
    await expect(row).toHaveAccessibleName(/×2.*notifications.*Unread.*Open thread/i);
    await taskEvidence(page, 'phone-duplicate-' + mode);
    await page.keyboard.press('Escape');
    await expect(drawer).toBeHidden();
    expect(changes).toEqual([]);
  });

  test('phone group read and dismissal survive reload · ' + mode, async ({ page }, info) => {
    await taskTheme(page);
    await page.addInitScript(mode => localStorage.setItem('otto_reduce_transparency', mode === 'reduced' ? '1' : '0'), mode);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.routeWebSocket(/\/ws\/events/, () => {});
    await page.route('**/api/v1/mcp/approvals?status=pending', r => r.fulfill({ json: [] }));

    // Only the intercepted bulk mutations change the next GET. An unrelated
    // read row distinguishes a successful reload from a blank or loading panel.
    let waiting = [
      NOTICES[0],
      { ...NOTICES[1], created_at: new Date(Date.parse(now) - 60_000).toISOString(), body: 'Earlier waiting notice' },
    ];
    const retained = { ...NOTICES[0], id: 'kept', read: true, kind: 'system', title: 'Kept notice', body: '', source_key: null, action: null };
    const writes: { method: string; path: string; ids: string[] }[] = [];
    const loads: { waiting: number; unread: number }[] = [];
    await page.route('**/api/v1/notifications**', route => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (req.method() === 'GET') {
        if (path !== '/api/v1/notifications') return route.continue();
        loads.push({ waiting: waiting.length, unread: waiting.filter(n => !n.read).length });
        return route.fulfill({ json: [...waiting, retained] });
      }
      const ids: string[] = req.postDataJSON()?.ids ?? [];
      writes.push({ method: req.method(), path, ids: [...ids].sort() });
      if (path === '/api/v1/notifications/read') waiting = waiting.map(n => ids.includes(n.id) ? { ...n, read: true } : n);
      else if (path === '/api/v1/notifications/dismiss') waiting = waiting.filter(n => !ids.includes(n.id));
      else return route.abort();
      return route.fulfill({ json: { changed: ids.length } });
    });
    const menu = page.getByTestId('bottomnav-menu');
    const bell = page.getByRole('button', { name: /^Notifications/ });
    const panel = page.getByRole('dialog', { name: 'Notifications' });
    const kept = panel.locator('.nb-row').filter({ hasText: 'Kept notice' });
    const group = panel.locator('.nb-item').filter({ has: page.locator('.nb-count') });
    const earlier = group.getByRole('region', { name: /^Earlier notices for/ });
    const expand = group.getByRole('button', { name: 'Show 1 earlier notice' });
    async function reopen() {
      const before = loads.length;
      await page.reload();
      await menu.click();
      await bell.click();
      await expect(kept).toBeVisible();
      expect(loads.length).toBeGreaterThan(before);
      await expect(panel.locator('.nb-item.unread')).toHaveCount(0);
      await expect(menu).not.toHaveAttribute('title', /unread notification/);
      await expect(menu.locator('.bn-dot')).toHaveCount(0);
    }
    await page.goto('/#/settings/appearance');
    await menu.click();
    await expect(bell.locator('.count-bubble')).toHaveText('1');
    await expect(menu).toHaveAttribute('title', /1 unread notification/);
    await bell.click();
    await expect(group.locator('.nb-count')).toHaveText('×2');
    await expand.press('Enter');
    await expect(earlier.locator('.nb-sub-item.unread')).toHaveText(/Earlier waiting notice/);
    await expectFullyInViewport(page, earlier);
    await expectFullyInViewport(page, panel);
    expect(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await taskEvidence(page, 'phone-expanded-' + mode);
    await group.getByRole('button', { name: 'Hide earlier notices' }).press('Space');
    await expect(expand).toBeFocused();
    await expect(earlier).toHaveCount(0);
    await expand.press('Enter');
    expect(writes).toEqual([]);
    await group.getByRole('button', { name: 'Mark group read' }).press('Enter');
    const read = { method: 'POST', path: '/api/v1/notifications/read', ids: ['n-dup', 'n-wait'] };
    await expect.poll(() => writes).toEqual([read]);
    await expect(earlier.locator('.nb-sub-item')).toHaveCount(1);
    await expect(panel.locator('.nb-item.unread, .nb-sub-item.unread')).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'Mark all read' })).toBeDisabled();
    const collapse = group.getByRole('button', { name: 'Hide earlier notices' });
    await expect(collapse).toBeFocused();
    // Plain Tab must stay inside this button-only panel, even on WebKit.
    await page.keyboard.press('Tab');
    await expect(earlier.getByRole('button', { name: 'Open thread' })).toBeFocused();
    await page.keyboard.press('Shift+Tab');
    await expect(collapse).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(panel).toBeHidden();
    await expect(bell).toBeFocused();
    await expect(bell.locator('.count-bubble')).toHaveCount(0);
    await reopen();
    await expect(group.locator('.nb-count')).toHaveText('×2');
    await expect(group.getByRole('button', { name: 'Mark group read' })).toHaveCount(0);
    await taskEvidence(page, 'phone-read-reloaded-' + mode);
    await group.getByRole('button', { name: /^Dismiss all 2 notifications/ }).press('Enter');
    const dismiss = { ...read, path: '/api/v1/notifications/dismiss' };
    await expect.poll(() => writes).toEqual([read, dismiss]);
    await expect(kept).toBeFocused();
    await reopen();
    await expect(panel.locator('.nb-item')).toHaveCount(1);
    await expect(group).toHaveCount(0);
    await taskEvidence(page, 'phone-dismissed-reloaded-' + mode);
    expect(writes).toEqual([read, dismiss]);
    writeFileSync(info.outputPath('group-history.json'), JSON.stringify({ loads, writes }, null, 2));
  });
}

async function desktopChrome(page: Page, label = 'otto-tray') {
  // Record UI intents only. This never invokes the native shell.
  await page.addInitScript(label => {
    const panel = { label };
    const menu: string[] = [];
    Object.assign(window, {
      __OTTO_WIN__: panel.label,
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: panel, currentWebview: panel },
        transformCallback() { return 1; },
        unregisterCallback() {},
        async invoke(cmd: string, args: { route?: string } = {}) {
          if (cmd === 'keep_awake_state') return { active: false, until_ms: null };
          if (['tray_popover_hide', 'open_in_otto', 'bar_show'].includes(cmd)) {
            menu.push(args.route ?? cmd);
            document.documentElement.dataset.menu = menu.join(',');
          }
          return cmd === 'shortcuts_list' ? [] : null;
        },
      },
    });
  }, label);
}

// Reference a saved image by route alone. Use an already-read phone notice so
// even the ordinary mark-read request cannot be mistaken for sharing.
const imageNotice = {
  id: 'image-review', kind: 'system', severity: 'warn', title: 'Review the sample image',
  body: 'Sample capture.png', created_at: now, action: { type: 'open_route', route: 'snip/demo-image' },
};

async function imageReview(page: Page, tray: boolean) {
  await taskTheme(page);
  const reads: string[] = [];
  const writes: string[] = [];
  // Draw a readable stand-in. No screen capture, files or clipboard involved.
  const png = await page.evaluate(() => {
    const sample = document.createElement('canvas');
    sample.width = 192;
    sample.height = 96;
    const pen = sample.getContext('2d')!;
    pen.fillStyle = 'teal';
    pen.fillRect(0, 0, sample.width, sample.height);
    pen.fillStyle = 'white';
    pen.font = '16px sans-serif';
    pen.fillText('Sample capture', 28, 54);
    return sample.toDataURL().split(',')[1];
  });
  await page.addInitScript(hidden => {
    if (hidden) localStorage.setItem('otto.hideNotificationPreviews', '1');
    const record = async () => { document.documentElement.dataset.shared = 'yes'; };
    Object.defineProperty(navigator, 'share', { value: record });
    Object.defineProperty(navigator, 'clipboard', { value: { write: record, writeText: record } });
  }, tray);
  // WebKit also routes local blob: image decoding through a **/* handler.
  await page.route(/^https?:\/\//, route => {
    const request = route.request();
    const { pathname, hostname } = new URL(request.url());
    if (request.method() !== 'GET' && request.method() !== 'OPTIONS') {
      writes.push(request.method() + ' ' + pathname);
      return route.abort();
    }
    if (!['localhost', '127.0.0.1', '[::1]'].includes(hostname)) return route.abort();
    if (pathname === '/api/v1/notifications') return route.fulfill({ json: [{ ...imageNotice, read: !tray }] });
    if (/^\/api\/v1\/.*(snips|uploads|attachments|share)\b/.test(pathname)) {
      reads.push(pathname);
      if (pathname !== '/api/v1/snips/demo-image/annotated') return route.abort();
      return route.fulfill({ contentType: 'image/png', body: Buffer.from(png, 'base64') });
    }
    return route.fallback();
  });
  return async (opened = false) => {
    await expect(page.locator('html')).not.toHaveAttribute('data-shared', 'yes');
    expect(writes).toEqual([]);
    expect(reads).toEqual(opened ? ['/api/v1/snips/demo-image/annotated'] : []);
  };
}

test('tray image review keeps previews hidden and removes an expired focused request without acting', async ({ page }) => {
  await desktopChrome(page);
  await page.setViewportSize({ width: 360, height: 520 });
  const noSharing = await imageReview(page, true);
  let pending = true;
  let expire: (() => void) | undefined;
  await page.routeWebSocket(/\/ws\/events/, socket => {
    socket.onMessage(() => {
      expire = () => socket.send(JSON.stringify({ type: 'mcp_approval_changed', approval_id: APPROVAL.id, status: 'expired' }));
    });
  });
  await page.route('**/api/v1/mcp/approvals?status=pending', route => route.request().method() === 'GET'
    ? route.fulfill({ json: pending ? [{ ...APPROVAL, title: 'Private request' }] : [] }) : route.fallback());
  await page.route('**/api/v1/sessions?archived=false&status=working', route => route.request().method() === 'GET'
    ? route.fulfill({ json: [] }) : route.fallback());
  await page.goto('/#/tray');
  const request = page.getByRole('button', { name: '1. Approval request', exact: true });
  await request.focus();
  await expect(request).toBeFocused();
  await expect(page.getByRole('button', { name: '2. Alert', exact: true })).toBeVisible();
  await expect.poll(() => !!expire).toBe(true);
  const hidden = async () => {
    const needs = page.locator('section[aria-labelledby="tray-needs"]');
    await expect(needs.locator('img, canvas')).toHaveCount(0);
    expect(await needs.innerHTML()).not.toMatch(/blob:|data:image|demo-image|capture\.png|Review the sample image|Private request/);
    await noSharing();
  };
  await hidden();
  pending = false;
  expire!();
  await expect(page.locator('#tray-needs')).toHaveText('Needs you · 1');
  await expect(page.locator('section[aria-labelledby="tray-needs"] button')).toHaveCount(1);
  const alert = page.getByRole('button', { name: 'Alert', exact: true });
  await expect(alert).toBeVisible();
  await hidden();
  await taskEvidence(page, 'tray-image-expired');
  await page.keyboard.press('Enter');
  expect(await page.locator('html').getAttribute('data-menu')).toBeNull();
  await alert.press('Enter');
  await expect(page.locator('html')).toHaveAttribute('data-menu', imageNotice.action.route);
  await noSharing();
});

test('phone image review fetches only after opening the notice and never shares on open', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.clock.install();
  const noSharing = await imageReview(page, false);
  await page.routeWebSocket(/\/ws\/events/, () => {});
  await page.goto('/#/settings/appearance');
  await page.getByTestId('bottomnav-menu').click();
  await page.getByRole('button', { name: /^Notifications/ }).click();
  const drawer = page.getByRole('dialog', { name: 'Notifications' });
  const notice = drawer.getByRole('button', { name: /Review the sample image.*Open$/ });
  await expect(notice).toContainText(imageNotice.body);
  await expect(drawer.locator('img, canvas')).toHaveCount(0);
  expect(await drawer.innerHTML()).not.toMatch(/blob:|data:image/);
  await taskEvidence(page, 'phone-image-notice');
  await noSharing();
  await notice.click();
  const canvas = page.getByLabel('Snip annotation canvas');
  await expect(canvas).toBeVisible();
  await expect.poll(() => canvas.evaluate(el =>
    Array.from((el as HTMLCanvasElement).getContext('2d')!.getImageData(0, 0, 1, 1).data),
  )).toEqual([0, 128, 128, 255]);
  // Let the editor's 800 ms auto-copy debounce elapse without any edits.
  await page.clock.fastForward(1_000);
  await taskEvidence(page, 'phone-image-review');
  await noSharing(true);
});

test('tray keyboard dismissal makes no decision and the menu dispatches only the requested target', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 360, height: 520 });
  const writes: string[] = [];
  page.on('request', r => { if (r.method() !== 'GET' && r.url().includes('/api/')) writes.push(r.method()); });
  await desktopChrome(page);
  await page.route('**/api/v1/notifications', r => r.fulfill({ json: NOTICES.map(n => ({ ...n, body: 'Private message body' })) }));
  await page.route('**/api/v1/mcp/approvals?status=pending', r => r.fulfill({ json: [{ ...APPROVAL, detail: 'Private arguments' }] }));
  await page.goto('/#/tray');
  const wait = page.getByRole('button', { name: /Deploy fix is waiting/ });
  await expect(wait).toBeVisible();
  await expect(page.getByText(/Private message body|Private arguments/)).toHaveCount(0);
  await wait.press('Escape');
  const html = page.locator('html');
  await expect(html).toHaveAttribute('data-menu', 'tray_popover_hide');
  await wait.press('Enter');
  await page.getByRole('button', { name: 'Open Otto' }).click();
  await page.getByRole('button', { name: 'Settings' }).click();
  await page.getByRole('button', { name: 'Ask Otto…' }).click();
  await expect(html).toHaveAttribute('data-menu', 'tray_popover_hide,threads/th-1,open_in_otto,settings/appearance,tray_popover_hide,bar_show');
  expect(writes).toEqual([]);
});

test('a tray handoff opens the existing thread without starting another session', async ({ page, context }) => {
  await taskTheme(page);
  await desktopChrome(page);
  const route = 'threads/rt_followup';
  await page.route('**/api/v1/notifications', r => r.fulfill({ json: NOTICES.map(n => ({ ...n, action: { ...n.action, route } })) }));
  const calls: string[] = [];
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith('/api/') && (request.method() !== 'GET' || path.includes('/runtime-sessions'))) calls.push(path);
  });
  await page.goto('/#/tray');
  await page.getByRole('button', { name: /Deploy fix is waiting/ }).press('Enter');
  await expect(page.locator('html')).toHaveAttribute('data-menu', route);
  const target = await page.locator('html').getAttribute('data-menu');
  // Replay the captured intent in a synthetic main window. Both threads
  // have the same name, so a title match would not select reliably.
  const main = await context.newPage();
  try {
    type Mock = { seed(input: object): void; creates: unknown[]; prompts: unknown[] };
    await taskTheme(main);
    await main.addInitScript(() => Object.assign(localStorage, {
      otto_mock: '1', otto_workspace: 'wsp_otto', otto_firstrun_dismissed: '1',
    }));
    await main.goto('/#/settings/appearance');
    await main.waitForFunction(() => !!(window as Window & { __mockRuntime?: Mock }).__mockRuntime?.seed);
    await main.evaluate(next => {
      const runtime = (window as Window & { __mockRuntime?: Mock }).__mockRuntime!;
      for (const id of ['rt_other', 'rt_followup']) runtime.seed({ id, title: 'Review notes', provider: 'codex' });
      location.hash = '#/' + next;
    }, target);
    await expect(main.getByTestId('runtime-thread-rt_followup')).toBeVisible();
    await expect(main.getByTestId('runtime-thread-rt_other')).toHaveCount(0);
    const usage = main.getByTestId('threads-open-usage');
    await expect(main.getByTestId('threads-usage-meter')).toBeVisible();
    const windowLabel = await usage.locator('span').first().innerText();
    const percent = await main.getByTestId('threads-usage-meter').innerText();
    await expect(usage).toHaveAccessibleName(`${windowLabel} ${percent} used. Show usage breakdown`);
    await taskEvidence(main, 'tray-thread-return');
    expect(await main.evaluate(() => {
      const runtime = (window as Window & { __mockRuntime?: Mock }).__mockRuntime!;
      return [runtime.creates.length, runtime.prompts.length];
    })).toEqual([0, 0]);
    expect(calls).toEqual([]);
  } finally { await main.close(); }
});

test('hiding previews on this Mac updates an already open tray without changing delivery or targets', async ({ page, context }) => {
  await taskTheme(page);
  await desktopChrome(page);
  await page.setViewportSize({ width: 360, height: 520 });
  const writes: string[] = [];
  const errors: string[] = [];
  context.on('weberror', e => errors.push(e.error().message));
  context.on('request', r => { if (r.method() !== 'GET' && r.url().includes('/api/v1/notifications')) writes.push(r.method()); });
  const latest = {
    ...NOTICES[0], id: 'n-replay', title: 'Private redelivery', body: 'Private replay body',
    created_at: new Date(Date.parse(now) + 1_000).toISOString(),
    action: { type: 'open_route', route: 'threads/rt_replay' },
  };
  let replay = false;
  let deliver!: () => void;
  await page.routeWebSocket(/\/ws\/events/, socket => {
    deliver = () => socket.send(JSON.stringify({ type: 'notification', notice: latest }));
  });
  await page.route('**/api/v1/notifications', r => r.fulfill({ json: [
    ...NOTICES,
    { ...NOTICES[0], id: 'warning', kind: 'system', source_key: null, severity: 'warn', title: 'Private warning', body: 'Private body' },
    { ...NOTICES[0], id: 'history', kind: 'system', source_key: null, read: true, title: 'Private history' },
    // The second alert proves the new list rendered while previews were
    // hidden. The newer wait arrives last and must replace the older route.
    ...(replay ? [latest, { ...latest, id: 'alert', kind: 'system', source_key: null, severity: 'warn', title: 'Private alert' }] : []),
  ] }));
  await page.route('**/api/v1/mcp/approvals?status=pending', r => r.fulfill({ json: [APPROVAL] }));
  await page.route('**/api/v1/sessions?archived=false&status=working', r => r.fulfill({ json: [
    { id: 'demo', title: 'Private session', status: 'working', archived: false, provider: 'codex', workspace_id: 'work' },
  ] }));
  await page.goto('/#/tray');
  await expect(page.getByText('Private body')).toBeVisible();
  await expect(page.getByText('Private session')).toBeVisible();
  const settings = await context.newPage();
  try {
    await taskTheme(settings);
    await desktopChrome(settings, 'main');
    await settings.goto('/#/settings/notifications');
    const privacy = settings.getByRole('switch', { name: 'Hide notification previews' });
    await expect(privacy).toHaveAttribute('aria-checked', 'false');
    await privacy.press('Space');
    await expect(privacy).toHaveAttribute('aria-checked', 'true');
    await taskEvidence(settings, 'preview-setting');
    const hidden = async () => {
      await expect(page.getByText('1. Approval request')).toBeVisible();
      await expect(page.getByText('2. Waiting for input')).toHaveCount(1);
      await expect(page.getByText('Running session')).toBeVisible();
      await expect(page.getByText('Notification', { exact: true })).toBeVisible();
      expect(await page.locator('body').innerHTML()).not.toMatch(/Private |Deploy fix|kubectl|k8s-fixture/);
    };
    await hidden();
    await taskEvidence(page, 'tray-hidden-previews');
    await expect(page.locator('#tray-needs')).toHaveText('Needs you · 3');
    await expect.poll(() => !!deliver).toBe(true);
    replay = true;
    deliver();
    await expect(page.getByText('4. Alert', { exact: true })).toBeVisible();
    await expect(page.locator('#tray-needs')).toHaveText('Needs you · 4');
    await hidden();
    await taskEvidence(page, 'tray-hidden-replay');
    await hideDocument(page, true);
    await expect(page.locator('#tray-needs')).toHaveCount(0);
    await hideDocument(page, false);
    await hidden();
    await expect(page.locator('#tray-needs')).toHaveText('Needs you · 4');
    await page.reload();
    await hidden();
    await page.getByRole('button', { name: '2. Waiting for input' }).press('Enter');
    await expect(page.locator('html')).toHaveAttribute('data-menu', 'threads/rt_replay');
    await privacy.press('Space');
    await expect(page.getByText('Private body')).toBeVisible();
    await expect(page.getByText('Private redelivery', { exact: true })).toHaveCount(1);
    await expect(page.getByText('Deploy fix is waiting')).toHaveCount(0);
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
  } finally { await settings.close(); }
});

test('settings still refreshes a provisional provider catalog after boot', async ({ page }) => {
  let reads = 0;
  await page.route('**/api/v1/meta', async route => {
    const response = await route.fetch();
    const meta = await response.json();
    await route.fulfill({ response, json: { ...meta, providers: ['shell'], provider_models_provisional: ++reads === 1 } });
  });
  await page.goto('/#/settings/appearance');
  await expect(page.getByRole('searchbox', { name: 'Filter settings' })).toBeVisible();
  await expect.poll(() => reads, { timeout: 15_000 }).toBeGreaterThanOrEqual(2);
});

test('tray offline: shows recovery and lets users open Otto without stale work', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 360, height: 520 });
  await page.route('**/api/v1/**', (r) => r.abort('connectionrefused'));
  await page.goto('/#/tray');
  await expect(page.getByText('The Otto daemon isn’t running yet')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByRole('button', { name: 'Retry' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Restart daemon' })).toBeVisible();
  await expect(page.locator('#tray-needs')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Open Otto' })).toBeVisible();
  await taskEvidence(page, 'tray-offline');
});

test('two devices cannot approve the same gate twice', async () => {
  api = await wfApi('Companion approval');
  const wf = await createWorkflow(api, 'E2E companion gate', chain(node('gate', 'human_approval', 'Ship it?', { prompt: 'Ship it?' }), node('done', 'log', 'Done', { message: 'shipped' })));
  const run = await startRun(api, wf);
  await waitRun(api, run, needsYou);
  // A second, independent client with the same person's credential (a second device).
  const { ctx: other } = await apiCtx();
  const url = api.base + '/api/v1/workflow-runs/' + run + '/approve';
  const body = { node_id: 'gate', approved: true };
  const [a, b] = await Promise.all([api.ctx.post(url, { data: body }), other.post(url, { data: body })]);
  const codes = [a.status(), b.status()].sort();
  expect(codes.filter((c) => c < 300)).toHaveLength(1);
  expect([400, 409]).toContain(codes[1]);
  const late = await other.post(url, { data: body });
  expect([400, 409]).toContain(late.status());
  const done = await waitRun(api, run, settled);
  expect(done.status).toBe('success');
  writeFileSync(test.info().outputPath('approval.json'), JSON.stringify({ concurrent: codes, late: late.status(), final: done.status }, null, 2));
  await other.dispose();
});

test('phone gate: cancel leaves it pending and a late approval cannot run the next step twice', async ({ page }) => {
  const owner = api = await wfApi('Companion phone');
  const wf = await createWorkflow(owner, 'Local checkpoint', chain(
    node('gate', 'human_approval', 'Check local example', { prompt: 'Continue this example?' }),
    node('done', 'log', 'Done', { message: 'Local check finished' }),
  ));
  const run = await startRun(owner, wf);
  await waitRun(owner, run, needsYou);
  await taskTheme(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, owner.ws);
  let decisions = 0;
  const endpoint = '/workflow-runs/' + run + '/approve';
  // The second client wins while this phone's request is in transit.
  await page.route('**/api/v1' + endpoint, async route => {
    decisions++;
    await owner.post(endpoint, { node_id: 'gate', approved: true });
    await route.continue();
  });
  const view = await openRun(page, wf, run);
  const card = page.locator('[data-testid="wf-run-card"][data-kind="approval"]');
  await expect(card).toContainText('Check local example');
  await card.getByRole('button', { name: 'Deny…' }).click();
  const sheet = page.getByRole('dialog');
  await expectFullyInViewport(page, sheet);
  await taskEvidence(page, 'phone-review');
  await sheet.getByRole('button', { name: 'Cancel' }).click();
  await expect(sheet).toBeHidden();
  await expect(card).toBeVisible();
  expect(decisions).toBe(0);

  const result = page.waitForResponse(res => res.url().endsWith(endpoint));
  await card.getByRole('button', { name: 'Approve', exact: true }).click();
  expect([400, 409]).toContain((await result).status());
  await expect(page.getByText('Your decision wasn’t applied.')).toBeVisible();
  await expect(view).toHaveAttribute('data-state', 'succeeded', { timeout: 15_000 });
  await expect(card).toBeHidden();
  expect(decisions).toBe(1);
  const done = await waitRun(owner, run, settled);
  expect(done.nodes.filter(n => n.node_id === 'done' && n.status === 'success')).toHaveLength(1);
  await taskEvidence(page, 'phone-resolved');
});

test('pair page: loopback claim refused, invalid and expired states, nothing paired', async ({ page }) => {
  await taskTheme(page);
  const code = 'a'.repeat(64);
  await page.goto('/#/pair/' + 'c'.repeat(64));
  const tokenBefore = await page.evaluate(() => localStorage.getItem('otto_token'));
  // Real isolated daemon: a loopback peer is not a tailnet peer → refused.
  await page.goto('/#/pair/' + code);
  await expect(page.locator('.pair-err, [role="alert"], p').filter({ hasText: /tailnet|Tailscale/i }).first()).toBeVisible({ timeout: 20_000 });
  await taskEvidence(page, 'pair-not-tailnet');
  // Synthetic: an unknown / used code.
  await page.route('**/api/v1/phone/pair/claim', (r) => r.fulfill({ status: 404, json: { code: 'not_found', message: 'Not found' } }));
  await page.reload();
  await expect(page.locator('main, body').getByText(/isn’t valid|invalid|already used|expired/i).first()).toBeVisible();
  // Synthetic: claimed, then the Mac never approved in time.
  // (the page remembers a code's outcome, so this uses a fresh code)
  await page.unroute('**/api/v1/phone/pair/claim');
  await page.route('**/api/v1/phone/pair/claim', (r) => r.fulfill({ json: { pairing_id: 'p1', poll_secret: 's'.repeat(32), confirm_code: '123456', expires_at: new Date(Date.now() + 60_000).toISOString() } }));
  await page.route('**/api/v1/phone/pair/poll', (r) => r.fulfill({ json: { status: 'expired' } }));
  await page.goto('about:blank');
  await page.goto('/#/pair/' + 'b'.repeat(64));
  await expect(page.getByRole('main').getByText('This pairing expired.')).toBeVisible({ timeout: 25_000 });
  await taskEvidence(page, 'pair-expired');
  // No new credential: the stored sign-in token (from the test profile) is unchanged.
  expect(await page.evaluate(() => localStorage.getItem('otto_token'))).toBe(tokenBefore);
});
