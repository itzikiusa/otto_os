// Companion tray resume budget (X12 V2 + (c) + (g)) on the isolated daemon,
// outside the Tauri shell: the menu-bar popover page (#/tray) at 360×520 with
// a recording stand-in for the Tauri bridge. Synthetic fixtures only — the
// approvals, notifications and working-sessions lists are mocked, /ws/events
// is fully mocked (never connected to the daemon, so other workers' events
// cannot wake it), and nothing decides an approval or writes a notification.
// Hide/show is the simulated visibilitychange, not the native popover: these
// counts are browser-side request/socket/heap ceilings, not native CPU,
// memory or battery. Measurements go to resume-measurements.json.
import { expect, test, type Page, type WebSocketRoute } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
test.setTimeout(150_000);

const now = new Date().toISOString();
const later = (ms: number) => new Date(Date.parse(now) + ms).toISOString();
type Approval = { id: string; title: string; server_name: string; status: string; created_at: string };
type Notice = Record<string, unknown> & { id: string; title: string };
const STALE: Approval = { id: 'ap-stale', title: 'Run kubectl delete pod (synthetic)', server_name: 'k8s-fixture', status: 'pending', created_at: now };
const FRESH: Approval = { id: 'ap-fresh', title: 'Rotate fixture token (synthetic)', server_name: 'vault-fixture', status: 'pending', created_at: later(1_000) };
const WAIT: Notice = { id: 'n-wait', kind: 'session', severity: 'info', title: 'Deploy fix is waiting', body: 'Waiting for input', read: false, created_at: now, source_key: 'session:sess-1:waiting', action: { type: 'open_route', route: 'threads/th-1' } };
const ALERT: Notice = { id: 'n-alert', kind: 'system', severity: 'warn', title: 'Fixture disk almost full', body: 'Synthetic alert', read: false, created_at: later(2_000), source_key: null, action: null };
const REPLAY: Notice = { ...ALERT, id: 'n-replay', title: 'Fixture replay notice', body: 'Synthetic replay', created_at: later(3_000) };

// Exactly what one reveal of the tray reads (TrayPage.svelte's four liveQuery
// lists), sorted. Anything else while shown or hidden is a budget failure.
const TRAY_READS = [
  '/api/v1/mcp/approvals?status=pending',
  '/api/v1/notifications',
  '/api/v1/sessions?archived=false&status=working',
  '/api/v1/workspaces',
];
const CYCLES = 10;
const HIDDEN_MS = 1_500;
const QUIET_MS = 1_000;
// A coarse leak guard, not a memory budget: post-GC JS heap growth across the
// whole hide/show loop on Chromium (the tray page alone is a few MiB).
const HEAP_GROWTH_CEILING = 8 * 1024 * 1024;

async function hideDocument(page: Page, hidden: boolean) {
  await page.evaluate((h) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (h ? 'hidden' : 'visible') });
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => h });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

async function desktopChrome(page: Page) {
  // Record every native call the tray makes. This never invokes the shell.
  await page.addInitScript(() => {
    const panel = { label: 'otto-tray' };
    const calls: { cmd: string; t: number }[] = [];
    Object.assign(window, {
      __OTTO_WIN__: panel.label,
      __invokes: calls,
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: panel, currentWebview: panel },
        transformCallback() { return 1; },
        unregisterCallback() {},
        async invoke(cmd: string) {
          calls.push({ cmd, t: Date.now() });
          if (cmd === 'keep_awake_state') return { active: false, until_ms: null };
          return cmd === 'shortcuts_list' ? [] : null;
        },
      },
    });
  });
}
const invokesSince = (page: Page, from: number) =>
  page.evaluate(f => (window as Window & { __invokes?: { cmd: string; t: number }[] }).__invokes!.filter(c => c.t >= f).map(c => c.cmd), from);

/** The mocked tray: mutable fixture lists, every /api request and every
 *  /ws/events socket recorded, writes refused and recorded. */
async function trayFixture(
  page: Page,
  initial: { approvals: Approval[]; notices: Notice[] },
  opts?: { onSubscribe?: (index: number, route: WebSocketRoute) => void },
) {
  await taskTheme(page);
  await desktopChrome(page);
  await page.setViewportSize({ width: 360, height: 520 });
  const state = { ...initial, holdApprovals: null as Promise<void> | null };
  const reqs: { t: number; path: string; method: string }[] = [];
  page.on('request', r => {
    const u = new URL(r.url());
    if (u.pathname.startsWith('/api/')) reqs.push({ t: Date.now(), path: u.pathname + u.search, method: r.method() });
  });
  const refuse = (r: Parameters<Parameters<Page['route']>[1]>[0]) => r.fulfill({ status: 405, json: {} });
  await page.route(/\/api\/v1\/mcp\/approvals(\?|\/|$)/, async r => {
    if (r.request().method() !== 'GET') return refuse(r);
    if (state.holdApprovals) await state.holdApprovals;
    return r.fulfill({ json: state.approvals });
  });
  await page.route(/\/api\/v1\/notifications(\?|\/|$)/, r => (r.request().method() === 'GET' ? r.fulfill({ json: state.notices }) : refuse(r)));
  await page.route(/\/api\/v1\/sessions\?archived=false&status=working$/, r => r.fulfill({ json: [] }));
  // Fully mocked event socket. Count opens/closes on the route side, which
  // sees every page connection in both engines.
  const sockets: { opened: number; closed: number | null; route: WebSocketRoute; subscribed: string[] }[] = [];
  let maxOpen = 0;
  const openCount = () => sockets.filter(s => s.closed === null).length;
  await page.routeWebSocket(/\/ws\/events/, route => {
    const index = sockets.length;
    const rec = { opened: Date.now(), closed: null as number | null, route, subscribed: [] as string[] };
    sockets.push(rec);
    maxOpen = Math.max(maxOpen, openCount());
    route.onMessage(m => {
      const msg = typeof m === 'string' ? JSON.parse(m) : null;
      if (msg?.type === 'subscribe') {
        rec.subscribed = msg.topics;
        opts?.onSubscribe?.(index, route);
      }
    });
    route.onClose(() => { rec.closed ??= Date.now(); });
  });
  const since = (t: number) => reqs.filter(r => r.t >= t);
  const readsSince = (t: number) => since(t).map(r => r.path).sort();
  const writes = () => reqs.filter(r => r.method !== 'GET').map(r => r.method + ' ' + r.path);
  const current = () => sockets.filter(s => s.closed === null).at(-1);
  const send = (ev: object) => current()!.route.send(JSON.stringify(ev));
  return { state, reqs, sockets, openCount, maxOpen: () => maxOpen, since, readsSince, writes, current, send };
}

const needsHead = (page: Page) => page.locator('#tray-needs');
const row = (page: Page, title: string) => page.locator('section[aria-labelledby="tray-needs"]').getByRole('button', { name: title });

async function heap(page: Page): Promise<number | null> {
  if (page.context().browser()?.browserType().name() !== 'chromium') return null;
  const cdp = await page.context().newCDPSession(page);
  try {
    await cdp.send('HeapProfiler.collectGarbage');
    await cdp.send('Performance.enable');
    const m = await cdp.send('Performance.getMetrics');
    return m.metrics.find(x => x.name === 'JSHeapUsedSize')?.value ?? null;
  } finally { await cdp.detach(); }
}

test('tray resume budget: repeated hide/show stays silent while hidden, reads each list once per reveal and never stacks sockets', async ({ page, browserName }, info) => {
  const fx = await trayFixture(page, { approvals: [STALE], notices: [WAIT] });
  const t0 = Date.now();
  await page.goto('/#/tray');
  await expect(needsHead(page)).toHaveText('Needs you · 2');
  const firstPaintMs = Date.now() - t0;
  await expect.poll(fx.openCount).toBe(1);
  await expect.poll(() => fx.sockets[0].subscribed.length).toBeGreaterThan(0);
  // Boot reads (auth/meta) are not the tray's; the tray's own four lists each read once.
  await expect.poll(() => fx.readsSince(t0).filter(p => TRAY_READS.includes(p))).toEqual(TRAY_READS);
  const bootReads = fx.readsSince(t0);
  await taskEvidence(page, 'resume-loaded');
  const heapStart = await heap(page);

  const cycles: { cycle: number; hiddenRequests: string[]; hiddenInvokes: string[]; revealReads: string[]; revealToRowsMs: number; socketsOpened: number; openAfterReveal: number }[] = [];
  for (let cycle = 1; cycle <= CYCLES; cycle++) {
    const hideFrom = Date.now();
    await hideDocument(page, true);
    // Hidden (popover closed): the socket closes and no list renders stale.
    await expect.poll(fx.openCount).toBe(0);
    await expect(needsHead(page)).toHaveCount(0);
    await expect(page.getByRole('status', { name: 'Loading your work', includeHidden: true })).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => document.getAnimations().filter(a =>
      a instanceof CSSAnimation && a.animationName.startsWith('otto-shimmer') && a.playState === 'running').length)).toBe(0);
    await page.waitForTimeout(HIDDEN_MS); // ui-guards: allow — proving absence of traffic while hidden
    const hiddenRequests = fx.since(hideFrom).map(r => r.method + ' ' + r.path);
    const hiddenInvokes = await invokesSince(page, hideFrom);
    expect(hiddenRequests, 'cycle ' + cycle + ': requests while hidden').toEqual([]);
    expect(hiddenInvokes, 'cycle ' + cycle + ': native calls while hidden').toEqual([]);

    const revealFrom = Date.now();
    await hideDocument(page, false);
    await expect(needsHead(page)).toHaveText('Needs you · 2');
    const revealToRowsMs = Date.now() - revealFrom;
    await expect.poll(fx.openCount).toBe(1);
    await expect.poll(() => fx.readsSince(revealFrom)).toEqual(TRAY_READS);
    // Nothing trails the first reads (no resync / fallback poll on a fresh socket).
    await page.waitForTimeout(QUIET_MS); // ui-guards: allow — proving no extra reads after a reveal
    const revealReads = fx.readsSince(revealFrom);
    expect(revealReads, 'cycle ' + cycle + ': reads per reveal').toEqual(TRAY_READS);
    await expect(row(page, STALE.title)).toHaveCount(1);
    await expect(row(page, WAIT.title)).toHaveCount(1);
    cycles.push({ cycle, hiddenRequests, hiddenInvokes, revealReads, revealToRowsMs, socketsOpened: fx.sockets.length, openAfterReveal: fx.openCount() });
  }
  const heapEnd = await heap(page);
  await taskEvidence(page, 'resume-after-cycles');

  // Sockets never accumulate: one per shown period, never two at once.
  expect(fx.sockets).toHaveLength(CYCLES + 1);
  expect(fx.maxOpen()).toBe(1);
  expect(fx.sockets.slice(0, -1).every(s => s.closed !== null)).toBe(true);
  expect(fx.writes()).toEqual([]);
  if (heapStart !== null && heapEnd !== null) expect(heapEnd - heapStart).toBeLessThan(HEAP_GROWTH_CEILING);

  writeFileSync(info.outputPath('resume-measurements.json'), JSON.stringify({
    browser: browserName, cycles: CYCLES, hiddenWindowMs: HIDDEN_MS, quietWindowMs: QUIET_MS, firstPaintMs, bootReads,
    perCycle: cycles, totalRevealReads: cycles.reduce((n, c) => n + c.revealReads.length, 0),
    eventSocketsOpened: fx.sockets.length, maxEventSocketsOpenAtOnce: fx.maxOpen(), subscribedTopics: fx.sockets[0].subscribed,
    writes: fx.writes(), jsHeapUsedBytesAfterGc: { start: heapStart, end: heapEnd, growth: heapStart !== null && heapEnd !== null ? heapEnd - heapStart : null, ceiling: HEAP_GROWTH_CEILING },
  }, null, 2));
});

test('tray recovery: an approval decided elsewhere while hidden never reappears and new work shows once on reveal', async ({ page }, info) => {
  const fx = await trayFixture(page, { approvals: [STALE], notices: [WAIT] });
  await page.goto('/#/tray');
  await expect(needsHead(page)).toHaveText('Needs you · 2');
  await expect(row(page, STALE.title)).toHaveCount(1);
  await expect.poll(fx.openCount).toBe(1);

  await hideDocument(page, true);
  await expect.poll(fx.openCount).toBe(0);
  await expect(row(page, STALE.title)).toHaveCount(0);
  // Elsewhere, while the popover is closed: the stale approval is decided on
  // another device, a new one and a new alert arrive. Nothing tells the tray.
  const hiddenFrom = Date.now();
  fx.state.approvals = [FRESH];
  fx.state.notices = [WAIT, ALERT];
  let release!: () => void;
  fx.state.holdApprovals = new Promise<void>(r => (release = r));
  await page.waitForTimeout(HIDDEN_MS); // ui-guards: allow — proving absence of traffic while hidden
  expect(fx.since(hiddenFrom)).toEqual([]);

  // Reveal with the approvals read held: the old rows must not render while
  // the tray revalidates (the lists were dropped on hide).
  const revealFrom = Date.now();
  await hideDocument(page, false);
  await expect.poll(() => fx.readsSince(revealFrom)).toEqual(TRAY_READS);
  const revealReads = fx.readsSince(revealFrom);
  await expect(page.getByRole('status', { name: 'Loading your work' })).toBeAttached();
  await expect(needsHead(page)).toHaveCount(0);
  await expect(page.getByText(STALE.title)).toHaveCount(0);
  await expect(page.getByText(ALERT.title)).toHaveCount(0);
  await taskEvidence(page, 'recovery-revalidating');
  release();
  fx.state.holdApprovals = null;
  await expect(needsHead(page)).toHaveText('Needs you · 3');
  await expect(page.getByText(STALE.title)).toHaveCount(0);
  await expect(row(page, FRESH.title)).toHaveCount(1);
  await expect(row(page, ALERT.title)).toHaveCount(1);
  await expect(row(page, WAIT.title)).toHaveCount(1);
  await expect(page.getByText(ALERT.title)).toHaveCount(1);
  await taskEvidence(page, 'recovery-revealed');

  // Decided elsewhere while shown: the approval event drops the row with one
  // read of that list and no write.
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — let the reveal's reads settle before the next sample
  const eventFrom = Date.now();
  fx.state.approvals = [];
  fx.send({ type: 'mcp_approval_changed', id: FRESH.id, status: 'approved' });
  await expect(row(page, FRESH.title)).toHaveCount(0);
  await expect(needsHead(page)).toHaveText('Needs you · 2');
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — proving the event woke only the approvals list
  const eventReads = fx.readsSince(eventFrom);
  expect(eventReads).toEqual(['/api/v1/mcp/approvals?status=pending']);
  expect(fx.writes()).toEqual([]);
  expect(fx.maxOpen()).toBe(1);
  writeFileSync(info.outputPath('recovery-measurements.json'), JSON.stringify({
    revealReads, eventReads, sockets: fx.sockets.length, writes: fx.writes(),
  }, null, 2));
});

test('tray replay: a notice re-delivered after the socket reconnects still renders one row', async ({ page }, info) => {
  const fx = await trayFixture(page, { approvals: [], notices: [WAIT] });
  await page.goto('/#/tray');
  await expect(needsHead(page)).toHaveText('Needs you · 1');
  await expect.poll(fx.openCount).toBe(1);
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — let the first reads settle before sampling

  // First delivery: only the notifications list re-reads.
  const firstFrom = Date.now();
  fx.state.notices = [WAIT, REPLAY];
  fx.send({ type: 'notification', notice: REPLAY });
  await expect(row(page, REPLAY.title)).toHaveCount(1);
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — proving one read per delivery
  const firstReads = fx.readsSince(firstFrom);
  expect(firstReads).toEqual(['/api/v1/notifications']);

  // The daemon drops the socket. The tray reconnects (1 s backoff) on a new
  // socket and resyncs every list; the old one is gone first.
  const dropFrom = Date.now();
  await fx.current()!.route.close({ code: 1012, reason: 'fixture restart' });
  fx.sockets[0].closed ??= Date.now();
  await expect.poll(() => fx.sockets.length, { timeout: 15_000 }).toBe(2);
  await expect.poll(fx.openCount).toBe(1);
  await expect.poll(() => fx.readsSince(dropFrom).filter(p => TRAY_READS.includes(p))).toEqual(TRAY_READS);
  await page.waitForTimeout(3_000); // ui-guards: allow — proving the coalesced reconnect resync does not duplicate any tray list read
  // Coalesced reconnect budget: a quick drop + 1 s reconnect holds off the
  // disconnect catch-up and coalesces resync so each tray list reads once
  // (4 tray GETs total), plus at most one alias-host health probe.
  const reconnectReads = fx.readsSince(dropFrom);
  const reconnectTrayReads = reconnectReads.filter(p => TRAY_READS.includes(p));
  expect(reconnectReads.filter(p => !TRAY_READS.includes(p) && p !== '/api/v1/health')).toEqual([]);
  expect(reconnectReads.filter(p => p === '/api/v1/health').length).toBeLessThanOrEqual(1);
  expect(reconnectTrayReads).toEqual(TRAY_READS);
  await expect(row(page, REPLAY.title)).toHaveCount(1);

  // Replay: the same notice twice on the new socket. The server list is
  // unchanged, so the tray still shows it once, and the badge count holds.
  const replayFrom = Date.now();
  fx.send({ type: 'notification', notice: REPLAY });
  fx.send({ type: 'notification', notice: REPLAY });
  await expect.poll(() => fx.readsSince(replayFrom).length).toBeGreaterThan(0);
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — proving the duplicate frames coalesce
  const replayReads = fx.readsSince(replayFrom);
  expect(replayReads.every(p => p === '/api/v1/notifications')).toBe(true);
  expect(replayReads.length).toBeLessThanOrEqual(2);
  await expect(row(page, REPLAY.title)).toHaveCount(1);
  await expect(page.getByText(REPLAY.title)).toHaveCount(1);
  await expect(needsHead(page)).toHaveText('Needs you · 2');
  await taskEvidence(page, 'replay-after-reconnect');
  expect(fx.sockets).toHaveLength(2);
  expect(fx.maxOpen()).toBe(1);
  expect(fx.writes()).toEqual([]);
  writeFileSync(info.outputPath('replay-measurements.json'), JSON.stringify({
    firstDeliveryReads: firstReads, reconnectReads, reconnectTrayReads, replayReads, sockets: fx.sockets.map(s => ({ openMs: s.opened - dropFrom, closedMs: s.closed === null ? null : s.closed - dropFrom })),
    writes: fx.writes(),
  }, null, 2));
});

test('tray reconnect coalescing: changed-boot reconnect and back-to-back resync read each list once with fresh rows', async ({ page }, info) => {
  const fx = await trayFixture(
    page,
    { approvals: [STALE], notices: [WAIT] },
    {
      onSubscribe(index, route) {
        if (index === 0) {
          route.send(JSON.stringify({ type: 'subscribe_ack', boot_id: 'boot-a' }));
        } else if (index === 1) {
          // Back-to-back resync triggers right after onopen: changed boot_id +
          // explicit resync frame must coalesce with onopen's resync into one
          // read per tray list.
          route.send(JSON.stringify({ type: 'subscribe_ack', boot_id: 'boot-b' }));
          route.send(JSON.stringify({ type: 'resync' }));
        }
      },
    },
  );
  await page.goto('/#/tray');
  await expect(needsHead(page)).toHaveText('Needs you · 2');
  await expect(row(page, STALE.title)).toHaveCount(1);
  await expect.poll(fx.openCount).toBe(1);
  await expect.poll(() => fx.sockets[0].subscribed.length).toBeGreaterThan(0);
  await page.waitForTimeout(QUIET_MS); // ui-guards: allow — let initial reads settle before simulating reconnect

  // While the socket drops briefly, the stale approval is replaced and an alert
  // arrives. The single coalesced reconnect resync must render the fresh rows
  // without duplicating any of the four tray list GETs.
  fx.state.approvals = [FRESH];
  fx.state.notices = [WAIT, ALERT];
  const dropFrom = Date.now();
  await fx.current()!.route.close({ code: 1012, reason: 'fixture boot change' });
  fx.sockets[0].closed ??= Date.now();
  await expect.poll(() => fx.sockets.length, { timeout: 15_000 }).toBe(2);
  await expect.poll(fx.openCount).toBe(1);
  await expect.poll(() => fx.sockets[1].subscribed.length).toBeGreaterThan(0);
  await expect(needsHead(page)).toHaveText('Needs you · 3');
  await expect(page.getByText(STALE.title)).toHaveCount(0);
  await expect(row(page, FRESH.title)).toHaveCount(1);
  await expect(row(page, ALERT.title)).toHaveCount(1);
  await expect(row(page, WAIT.title)).toHaveCount(1);
  await expect.poll(() => fx.readsSince(dropFrom).filter(p => TRAY_READS.includes(p))).toEqual(TRAY_READS);
  await page.waitForTimeout(3_000); // ui-guards: allow — proving changed-boot + lag resync frames coalesce to one read per list

  const reconnectReads = fx.readsSince(dropFrom);
  const reconnectTrayReads = reconnectReads.filter(p => TRAY_READS.includes(p));
  expect(reconnectReads.filter(p => !TRAY_READS.includes(p) && p !== '/api/v1/health' && p !== '/api/v1/meta')).toEqual([]);
  expect(reconnectReads.filter(p => p === '/api/v1/health').length).toBeLessThanOrEqual(1);
  expect(reconnectReads.filter(p => p === '/api/v1/meta').length).toBeLessThanOrEqual(1);
  expect(reconnectTrayReads).toEqual(TRAY_READS);
  await expect(row(page, FRESH.title)).toHaveCount(1);
  await expect(row(page, ALERT.title)).toHaveCount(1);
  await expect(needsHead(page)).toHaveText('Needs you · 3');
  await taskEvidence(page, 'reconnect-coalesced');
  expect(fx.sockets).toHaveLength(2);
  expect(fx.maxOpen()).toBe(1);
  expect(fx.writes()).toEqual([]);
  writeFileSync(info.outputPath('reconnect-coalesced-measurements.json'), JSON.stringify({
    reconnectReads,
    reconnectTrayReads,
    sockets: fx.sockets.map(s => ({ openMs: s.opened - dropFrom, closedMs: s.closed === null ? null : s.closed - dropFrom })),
    writes: fx.writes(),
  }, null, 2));
});
