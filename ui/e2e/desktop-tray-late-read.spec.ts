// Tray late-read isolation across show -> hide -> re-show (X12) on the isolated
// daemon, outside the Tauri shell: the menu-bar popover page (#/tray) at
// 360x520 with a synthetic Tauri event/invoke bridge and deferred route stubs.
//
// Proves that when show #1's tray list GETs are still in flight at hide time:
//   1. Hiding closes the socket, drops partial show #1 state, and emits 0
//      hidden requests or native invokes.
//   2. Re-showing fetches fresh show #2 lists and renders show #2's rows.
//   3. Releasing delayed show #1 responses AFTER show #2 renders — both
//      late-resolve (stale rows) and late-reject (HTTP 502/503 error) — never
//      overwrites show #2's fresh rows, never flashes stale items, and never
//      injects a stale error banner.
//
// Synthetic fixtures only: no real sessions, approvals, notifications, or
// mutations. Every non-GET API call is refused and recorded.
import { expect, test, type Page, type Route, type WebSocketRoute } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);

const now = new Date().toISOString();
const later = (ms: number) => new Date(Date.parse(now) + ms).toISOString();

const WORKSPACE = {
  id: 'ws-fixture',
  name: 'Fixture workspace',
  root_path: '/fixture/repo',
  my_role: 'owner',
  settings: {},
};

const STALE_APPROVAL = {
  id: 'stale-approval-1',
  title: 'stale-approval-1: Run kubectl delete pod (synthetic)',
  server_name: 'k8s-stale',
  status: 'pending',
  created_at: now,
};
const FRESH_APPROVAL = {
  id: 'fresh-approval-2',
  title: 'fresh-approval-2: Rotate fixture token (synthetic)',
  server_name: 'vault-fresh',
  status: 'pending',
  created_at: later(1_000),
};

const STALE_NOTICE = {
  id: 'stale-notice-1',
  kind: 'session',
  severity: 'info',
  title: 'stale-notice-1: Deploy fix is waiting',
  body: 'Stale waiting input',
  read: false,
  created_at: now,
  source_key: 'session:sess-stale-1:waiting',
  action: { type: 'open_route', route: 'threads/th-stale-1' },
};
const FRESH_NOTICE = {
  id: 'fresh-notice-2',
  kind: 'system',
  severity: 'warn',
  title: 'fresh-notice-2: Release verification ready',
  body: 'Fresh synthetic alert',
  read: false,
  created_at: later(2_000),
  source_key: null,
  action: null,
};

const STALE_SESSION = {
  id: 'stale-session-1',
  title: 'stale-session-1: Legacy build',
  status: 'working',
  archived: false,
  provider: 'codex',
  workspace_id: WORKSPACE.id,
};
const FRESH_SESSION = {
  id: 'fresh-session-2',
  title: 'fresh-session-2: Active test run',
  status: 'working',
  archived: false,
  provider: 'codex',
  workspace_id: WORKSPACE.id,
};

const TRAY_READS = [
  '/api/v1/mcp/approvals?status=pending',
  '/api/v1/notifications',
  '/api/v1/sessions?archived=false&status=working',
  '/api/v1/workspaces',
];

const HIDDEN_MS = 1_200;
const SETTLE_MS = 800;

interface Deferred {
  promise: Promise<void>;
  release: () => void;
}

function deferred(): Deferred {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { promise, release };
}

type TrayAction = 'hide-both' | 'show-both' | 'native-hidden' | 'native-shown';

async function installTrayBridge(page: Page): Promise<void> {
  await page.addInitScript(() => {
    let hidden = false;
    let id = 0;
    const callbacks = new Map<number, (event: { payload: unknown }) => void>();
    const events = new Map<string, number>();
    const invokes: { cmd: string; t: number }[] = [];
    Object.defineProperties(document, {
      hidden: { configurable: true, get: () => hidden },
      visibilityState: { configurable: true, get: () => (hidden ? 'hidden' : 'visible') },
    });
    const emit = (name: string): void => {
      const handler = events.get(name);
      if (!handler) throw new Error(`Missing tray listener for ${name}`);
      callbacks.get(handler)?.({ payload: null });
    };
    document.addEventListener('test-tray-late-read', (event) => {
      const action = (event as CustomEvent<string>).detail;
      if (action === 'hide-both') {
        hidden = true;
        document.dispatchEvent(new Event('visibilitychange'));
        emit('otto://tray-hidden');
      } else if (action === 'show-both') {
        hidden = false;
        document.dispatchEvent(new Event('visibilitychange'));
        emit('otto://tray-shown');
      } else if (action === 'native-hidden') {
        emit('otto://tray-hidden');
      } else if (action === 'native-shown') {
        emit('otto://tray-shown');
      }
    });
    const panel = { label: 'otto-tray' };
    Object.assign(window, {
      __OTTO_WIN__: panel.label,
      __invokes: invokes,
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: panel, currentWebview: panel },
        transformCallback(fn: (value: { payload: unknown }) => void) {
          callbacks.set(++id, fn);
          return id;
        },
        unregisterCallback(key: number) {
          callbacks.delete(key);
        },
        async invoke(cmd: string, args: Record<string, unknown> = {}) {
          invokes.push({ cmd, t: Date.now() });
          if (cmd === 'plugin:event|listen') {
            events.set(String(args.event), Number(args.handler));
            if (events.has('otto://tray-shown') && events.has('otto://tray-hidden')) {
              document.documentElement.dataset.trayReady = 'yes';
            }
            return ++id;
          }
          if (cmd === 'keep_awake_state') return { active: false, until_ms: null };
          return cmd === 'shortcuts_list' ? [] : null;
        },
      },
    });
  });
}

async function sendTrayAction(page: Page, action: TrayAction): Promise<void> {
  await page.evaluate((detail) => {
    document.dispatchEvent(new CustomEvent('test-tray-late-read', { detail }));
  }, action);
}

async function invokesSince(page: Page, from: number): Promise<string[]> {
  return page.evaluate(
    (f) => (window as Window & { __invokes?: { cmd: string; t: number }[] }).__invokes!
      .filter((c) => c.t >= f)
      .map((c) => c.cmd),
    from,
  );
}

interface LateOutcome {
  endpoint: string;
  attempt: number;
  outcome: 'fulfilled' | 'aborted-before-fulfill';
}

async function safeFulfill(
  route: Route,
  body: { status?: number; json: unknown },
  record: (outcome: 'fulfilled' | 'aborted-before-fulfill') => void,
): Promise<void> {
  try {
    await route.fulfill(body);
    record('fulfilled');
  } catch {
    // Expected when the browser already aborted show #1's fetch on hide.
    record('aborted-before-fulfill');
  }
}

interface FixtureOpts {
  /** Which endpoints to hold on show #1 (attempt === 1). Note: api.bg admits 2
   *  concurrent reads, so holding 2 endpoints after fast siblings guarantees
   *  both held requests are genuinely in flight on the wire. */
  holdFirst: ('approvals' | 'notices' | 'sessions')[];
  /** Response returned when show #1's held request is released after show #2. */
  lateResponse: (endpoint: 'approvals' | 'notices' | 'sessions') => { status?: number; json: unknown };
}

async function mountLateReadFixture(page: Page, opts: FixtureOpts) {
  await taskTheme(page);
  await installTrayBridge(page);
  await page.setViewportSize({ width: 360, height: 520 });

  const pageErrors: string[] = [];
  page.on('pageerror', (err) => pageErrors.push(err.message));

  const reqs: { t: number; path: string; method: string }[] = [];
  const failedReqs: { path: string; errorText: string }[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname.startsWith('/api/')) {
      reqs.push({ t: Date.now(), path: u.pathname + u.search, method: r.method() });
    }
  });
  page.on('requestfailed', (r) => {
    const u = new URL(r.url());
    if (u.pathname.startsWith('/api/')) {
      failedReqs.push({ path: u.pathname + u.search, errorText: r.failure()?.errorText ?? 'unknown' });
    }
  });

  const sockets: { opened: number; closed: number | null; route: WebSocketRoute; subscribed: string[] }[] = [];
  let maxOpen = 0;
  const openCount = () => sockets.filter((s) => s.closed === null).length;
  await page.routeWebSocket(/\/ws\/events/, (route) => {
    const rec = { opened: Date.now(), closed: null as number | null, route, subscribed: [] as string[] };
    sockets.push(rec);
    maxOpen = Math.max(maxOpen, openCount());
    route.onMessage((m) => {
      const msg = typeof m === 'string' ? JSON.parse(m) : null;
      if (msg?.type === 'subscribe') {
        rec.subscribed = msg.topics;
        route.send(JSON.stringify({ type: 'subscribe_ack', boot_id: 'boot-late-read' }));
      }
    });
    route.onClose(() => {
      rec.closed ??= Date.now();
    });
  });

  const holdSet = new Set(opts.holdFirst);
  const gates = new Map<string, Deferred>();
  const heldArrived = new Set<string>();
  const lateOutcomes: LateOutcome[] = [];
  const counts = { workspaces: 0, sessions: 0, approvals: 0, notices: 0 };
  let phase: 1 | 2 = 1;

  for (const ep of opts.holdFirst) {
    gates.set(ep, deferred());
  }

  const refuse = (r: Route) => r.fulfill({ status: 405, json: {} });

  await page.route(/\/api\/v1\/workspaces(\?|$)/, (route) => {
    if (route.request().method() !== 'GET') return refuse(route);
    counts.workspaces++;
    return route.fulfill({ json: [WORKSPACE] });
  });

  await page.route(/\/api\/v1\/sessions\?archived=false&status=working$/, async (route) => {
    if (route.request().method() !== 'GET') return refuse(route);
    const attempt = ++counts.sessions;
    if (attempt === 1 && holdSet.has('sessions')) {
      heldArrived.add('sessions');
      await gates.get('sessions')!.promise;
      await safeFulfill(route, opts.lateResponse('sessions'), (outcome) =>
        lateOutcomes.push({ endpoint: 'sessions', attempt, outcome }),
      );
      return;
    }
    return route.fulfill({ json: phase === 1 ? [STALE_SESSION] : [FRESH_SESSION] });
  });

  await page.route(/\/api\/v1\/mcp\/approvals(\?|\/|$)/, async (route) => {
    if (route.request().method() !== 'GET') return refuse(route);
    const attempt = ++counts.approvals;
    if (attempt === 1 && holdSet.has('approvals')) {
      heldArrived.add('approvals');
      await gates.get('approvals')!.promise;
      await safeFulfill(route, opts.lateResponse('approvals'), (outcome) =>
        lateOutcomes.push({ endpoint: 'approvals', attempt, outcome }),
      );
      return;
    }
    return route.fulfill({ json: phase === 1 ? [STALE_APPROVAL] : [FRESH_APPROVAL] });
  });

  await page.route(/\/api\/v1\/notifications(\?|\/|$)/, async (route) => {
    if (route.request().method() !== 'GET') return refuse(route);
    const attempt = ++counts.notices;
    if (attempt === 1 && holdSet.has('notices')) {
      heldArrived.add('notices');
      await gates.get('notices')!.promise;
      await safeFulfill(route, opts.lateResponse('notices'), (outcome) =>
        lateOutcomes.push({ endpoint: 'notices', attempt, outcome }),
      );
      return;
    }
    return route.fulfill({ json: phase === 1 ? [STALE_NOTICE] : [FRESH_NOTICE] });
  });

  return {
    setPhase(next: 1 | 2) {
      phase = next;
    },
    heldArrived: () => [...heldArrived].sort(),
    releaseAllHeld() {
      for (const g of gates.values()) g.release();
    },
    counts,
    lateOutcomes,
    reqs,
    failedReqs,
    pageErrors,
    sockets,
    openCount,
    maxOpen: () => maxOpen,
    since: (t: number) => reqs.filter((r) => r.t >= t),
    readsSince: (t: number) => reqs.filter((r) => r.t >= t && TRAY_READS.includes(r.path)).map((r) => r.path).sort(),
    writes: () => reqs.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.path}`),
  };
}

async function expectHealthyFreshRows(page: Page): Promise<void> {
  await expect(page.locator('#tray-needs')).toHaveText('Needs you · 2');
  await expect(page.locator('#tray-running')).toHaveText('Running · 1');
  const needs = page.locator('section[aria-labelledby="tray-needs"]');
  const running = page.locator('section[aria-labelledby="tray-running"]');
  await expect(needs.getByRole('button', { name: new RegExp(FRESH_APPROVAL.id) })).toHaveCount(1);
  await expect(needs.getByRole('button', { name: new RegExp(FRESH_NOTICE.id) })).toHaveCount(1);
  await expect(running.getByRole('button', { name: new RegExp(FRESH_SESSION.id) })).toHaveCount(1);
  await expect(page.getByText(/stale-approval-1|stale-notice-1|stale-session-1/)).toHaveCount(0);
  await expect(page.getByRole('alert')).toHaveCount(0);
}

test('tray late-resolve after hide and re-show: fresh show #2 rows stay rendered when delayed show #1 resolves late', async ({ page, browserName }, info) => {
  const fx = await mountLateReadFixture(page, {
    holdFirst: ['approvals', 'notices'],
    lateResponse: (ep) => ({ json: ep === 'approvals' ? [STALE_APPROVAL] : [STALE_NOTICE] }),
  });

  try {
    await page.goto('/#/tray');
    await expect(page.locator('html')).toHaveAttribute('data-tray-ready', 'yes');
    // Both held show #1 GETs must genuinely be in flight on the wire before hiding.
    await expect.poll(() => fx.heldArrived()).toEqual(['approvals', 'notices']);
    await expect.poll(fx.openCount).toBe(1);
    await expect(page.getByRole('status', { name: 'Loading your work' })).toBeAttached();
    await expect(page.locator('#tray-needs')).toHaveCount(0);

    // Hide tray while show #1 approvals & notices are still in flight.
    const hideFrom = Date.now();
    await sendTrayAction(page, 'hide-both');
    await expect.poll(fx.openCount).toBe(0);
    await expect(page.locator('#tray-needs')).toHaveCount(0);
    await expect(page.getByText('1 running')).toHaveCount(0);
    await expect(page.getByRole('status', { name: 'Loading your work', includeHidden: true })).toHaveCount(0);
    await expect.poll(() =>
      page.evaluate(() =>
        document.getAnimations().filter((a) =>
          a instanceof CSSAnimation && a.animationName.startsWith('otto-shimmer') && a.playState === 'running',
        ).length,
      ),
    ).toBe(0);

    await page.waitForTimeout(HIDDEN_MS); // ui-guards: allow — proving 0 requests and 0 invokes while hidden
    const hiddenRequests = fx.since(hideFrom).map((r) => `${r.method} ${r.path}`);
    const hiddenInvokes = await invokesSince(page, hideFrom);
    expect(hiddenRequests, 'requests while hidden').toEqual([]);
    expect(hiddenInvokes, 'native invokes while hidden').toEqual([]);

    // Re-show tray: allow fresh show #2 GETs to resolve first while show #1 is still held.
    fx.setPhase(2);
    const revealFrom = Date.now();
    await sendTrayAction(page, 'show-both');
    await expectHealthyFreshRows(page);
    await expect.poll(fx.openCount).toBe(1);
    await expect.poll(() => fx.readsSince(revealFrom)).toEqual(TRAY_READS);

    // Now release delayed show #1 responses (stale rows) AFTER show #2 rendered.
    const afterReleaseFrom = Date.now();
    fx.releaseAllHeld();
    await expect.poll(() => fx.lateOutcomes.length).toBe(2);
    await page.waitForTimeout(SETTLE_MS); // ui-guards: allow — proving late show #1 resolve never overwrites or flashes stale rows

    await expectHealthyFreshRows(page);
    expect(fx.readsSince(afterReleaseFrom), 'no follow-up reads triggered by late show #1').toEqual([]);
    expect(fx.sockets).toHaveLength(2);
    expect(fx.maxOpen()).toBe(1);
    expect(fx.writes()).toEqual([]);
    expect(fx.pageErrors).toEqual([]);
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'tray-late-resolve');

    writeFileSync(
      info.outputPath('late-resolve-measurements.json'),
      JSON.stringify({
        browser: browserName,
        counts: fx.counts,
        hiddenRequests,
        hiddenInvokes,
        revealReads: fx.readsSince(revealFrom),
        lateOutcomes: fx.lateOutcomes,
        failedReqs: fx.failedReqs,
        socketsOpened: fx.sockets.length,
        maxOpenSockets: fx.maxOpen(),
        writes: fx.writes(),
        pageErrors: fx.pageErrors,
      }, null, 2),
    );
  } finally {
    fx.releaseAllHeld();
  }
});

test('tray late-reject after hide and re-show: delayed show #1 failure never injects a stale error banner over show #2', async ({ page, browserName }, info) => {
  const fx = await mountLateReadFixture(page, {
    holdFirst: ['approvals', 'notices'],
    lateResponse: (ep) => ({
      status: 502,
      json: { code: 'upstream', message: `Stale show #1 ${ep} failure` },
    }),
  });

  try {
    await page.goto('/#/tray');
    await expect(page.locator('html')).toHaveAttribute('data-tray-ready', 'yes');
    await expect.poll(() => fx.heldArrived()).toEqual(['approvals', 'notices']);
    await expect.poll(fx.openCount).toBe(1);

    const hideFrom = Date.now();
    await sendTrayAction(page, 'hide-both');
    await expect.poll(fx.openCount).toBe(0);
    await expect(page.locator('#tray-needs')).toHaveCount(0);

    await page.waitForTimeout(HIDDEN_MS); // ui-guards: allow — proving 0 requests while hidden
    const hiddenRequests = fx.since(hideFrom).map((r) => `${r.method} ${r.path}`);
    expect(hiddenRequests, 'requests while hidden').toEqual([]);

    fx.setPhase(2);
    const revealFrom = Date.now();
    await sendTrayAction(page, 'show-both');
    await expectHealthyFreshRows(page);
    await expect.poll(fx.openCount).toBe(1);
    await expect.poll(() => fx.readsSince(revealFrom)).toEqual(TRAY_READS);

    // Release delayed show #1 with HTTP 502 error payloads AFTER show #2 rendered.
    const afterReleaseFrom = Date.now();
    fx.releaseAllHeld();
    await expect.poll(() => fx.lateOutcomes.length).toBe(2);
    await page.waitForTimeout(SETTLE_MS); // ui-guards: allow — proving late show #1 rejection never injects error banner

    await expectHealthyFreshRows(page);
    await expect(page.getByText(/Stale show #1|Couldn’t|502/)).toHaveCount(0);
    expect(fx.readsSince(afterReleaseFrom), 'no follow-up reads triggered by late show #1 failure').toEqual([]);
    expect(fx.sockets).toHaveLength(2);
    expect(fx.maxOpen()).toBe(1);
    expect(fx.writes()).toEqual([]);
    expect(fx.pageErrors).toEqual([]);
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'tray-late-reject');

    writeFileSync(
      info.outputPath('late-reject-measurements.json'),
      JSON.stringify({
        browser: browserName,
        counts: fx.counts,
        hiddenRequests,
        revealReads: fx.readsSince(revealFrom),
        lateOutcomes: fx.lateOutcomes,
        failedReqs: fx.failedReqs,
        socketsOpened: fx.sockets.length,
        maxOpenSockets: fx.maxOpen(),
        writes: fx.writes(),
        pageErrors: fx.pageErrors,
      }, null, 2),
    );
  } finally {
    fx.releaseAllHeld();
  }
});

test('tray native-only otto://tray-hidden and otto://tray-shown isolate delayed sessions and approvals late settlements', async ({ page, browserName }, info) => {
  // Exercises the macOS non-activating NSPanel path where otto://tray-hidden
  // and otto://tray-shown drive `shown` without toggling document.visibilityState.
  // Holds show #1 sessions (late-resolve stale row) and approvals (late-reject 503).
  const fx = await mountLateReadFixture(page, {
    holdFirst: ['sessions', 'approvals'],
    lateResponse: (ep) =>
      ep === 'sessions'
        ? { json: [STALE_SESSION] }
        : { status: 503, json: { code: 'unavailable', message: 'Stale show #1 approvals 503' } },
  });

  try {
    await page.goto('/#/tray');
    await expect(page.locator('html')).toHaveAttribute('data-tray-ready', 'yes');
    await expect.poll(() => fx.heldArrived()).toEqual(['approvals', 'sessions']);
    await expect.poll(fx.openCount).toBe(1);

    const hideFrom = Date.now();
    await sendTrayAction(page, 'native-hidden');
    await expect.poll(fx.openCount).toBe(0);
    await expect(page.locator('#tray-needs')).toHaveCount(0);

    await page.waitForTimeout(HIDDEN_MS); // ui-guards: allow — proving 0 requests while hidden via native event
    const hiddenRequests = fx.since(hideFrom).map((r) => `${r.method} ${r.path}`);
    expect(hiddenRequests, 'requests while native-hidden').toEqual([]);

    fx.setPhase(2);
    const revealFrom = Date.now();
    await sendTrayAction(page, 'native-shown');
    await expectHealthyFreshRows(page);
    await expect.poll(fx.openCount).toBe(1);
    await expect.poll(() => fx.readsSince(revealFrom)).toEqual(TRAY_READS);

    const afterReleaseFrom = Date.now();
    fx.releaseAllHeld();
    await expect.poll(() => fx.lateOutcomes.length).toBe(2);
    await page.waitForTimeout(SETTLE_MS); // ui-guards: allow — proving mixed late resolve + late reject stay isolated

    await expectHealthyFreshRows(page);
    await expect(page.getByText(/Stale show #1|503/)).toHaveCount(0);
    expect(fx.readsSince(afterReleaseFrom)).toEqual([]);
    expect(fx.sockets).toHaveLength(2);
    expect(fx.maxOpen()).toBe(1);
    expect(fx.writes()).toEqual([]);
    expect(fx.pageErrors).toEqual([]);
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'tray-native-late-read');

    writeFileSync(
      info.outputPath('native-late-read-measurements.json'),
      JSON.stringify({
        browser: browserName,
        counts: fx.counts,
        hiddenRequests,
        revealReads: fx.readsSince(revealFrom),
        lateOutcomes: fx.lateOutcomes,
        failedReqs: fx.failedReqs,
        socketsOpened: fx.sockets.length,
        maxOpenSockets: fx.maxOpen(),
        writes: fx.writes(),
        pageErrors: fx.pageErrors,
      }, null, 2),
    );
  } finally {
    fx.releaseAllHeld();
  }
});

test('native tray reveal reads a preview preference changed while hidden without a storage event', async ({ page }) => {
  const fx = await mountLateReadFixture(page, { holdFirst: [], lateResponse: () => ({ json: [] }) });
  fx.setPhase(2);
  await page.goto('/#/tray');
  await expect(page.locator('html')).toHaveAttribute('data-tray-ready', 'yes');
  await expectHealthyFreshRows(page);

  // Writing in this document deliberately sends no storage event to it.
  for (const hide of [true, false]) {
    await sendTrayAction(page, 'native-hidden');
    await expect.poll(fx.openCount).toBe(0);
    await expect(page.locator('#tray-needs')).toHaveCount(0);
    await page.evaluate(value => {
      if (value) localStorage.setItem('otto.hideNotificationPreviews', '1');
      else localStorage.removeItem('otto.hideNotificationPreviews');
    }, hide);
    await sendTrayAction(page, 'native-shown');
    await expect.poll(fx.openCount).toBe(1);
    if (hide) {
      // The status dot contributes “Working” to the button's accessible name.
      const running = page.getByRole('button', { name: /Running session$/ });
      await expect(running).toBeVisible();
      await expect(running).toHaveAttribute('title', 'Running session');
      await expect(page.getByRole('button', { name: /Approval request/ })).toBeVisible();
      await expect(page.getByText(/fresh-(approval|session|notice)-2/)).toHaveCount(0);
      await expect(page.locator('[title*="fresh-"]')).toHaveCount(0);
      await taskEvidence(page, 'tray-private-native-reveal');
    } else {
      await expectHealthyFreshRows(page);
    }
  }
  expect(fx.maxOpen()).toBe(1);
  expect(fx.writes()).toEqual([]);
  expect(fx.pageErrors).toEqual([]);
});
