// Live-update proof: window A sits on a page, the change is made somewhere
// else (window B, the API, a file or git command on disk), and A is watched
// without a reload or a click. After a miss A is reloaded and must then show
// the change — without that, a miss proves nothing about live updates.
//
// A known gap carries its reason in `gap`: the case is marked as an expected
// failure only AFTER the reload proof, so a broken fixture or selector still
// fails the run, and a fixed gap turns up as "expected to fail, but passed".
import { appendFileSync } from 'node:fs';
import { expect, test, type Browser, type BrowserContext, type Page, type Locator } from '@playwright/test';
import { apiCtx } from './seed';

/** How long A is watched (the owner's rule); polled rows pass more. */
export const WATCH_MS = 20_000;

export interface Api {
  base: string;
  get<T = any>(path: string): Promise<T>;
  post<T = any>(path: string, data?: unknown): Promise<T>;
  put<T = any>(path: string, data?: unknown): Promise<T>;
  patch<T = any>(path: string, data?: unknown): Promise<T>;
  del(path: string): Promise<void>;
  dispose(): Promise<void>;
}

/** The daemon's REST API as the signed-in root (paths below /api/v1). */
export async function liveApi(): Promise<Api> {
  const { ctx, base } = await apiCtx();
  const call = async (method: string, path: string, data?: unknown): Promise<any> => {
    const r = await ctx.fetch(`${base}/api/v1${path}`, { method, data });
    const text = await r.text();
    if (!r.ok()) throw new Error(`${method} ${path} → ${r.status()} ${text.slice(0, 500)}`);
    try { return JSON.parse(text); } catch { return text; }
  };
  return {
    base,
    get: (p) => call('GET', p),
    post: (p, d) => call('POST', p, d ?? {}),
    put: (p, d) => call('PUT', p, d ?? {}),
    patch: (p, d) => call('PATCH', p, d ?? {}),
    del: async (p) => { await call('DELETE', p); },
    dispose: () => ctx.dispose(),
  };
}

export interface Win {
  page: Page;
  /** `type` of every event frame this window received, in order. */
  events: string[];
  /** Page errors and console errors this window raised. */
  errors: string[];
  /** Documents loaded since the window opened (a reload raises it). */
  loads: () => number;
  /** Close the event socket and refuse new ones until `restoreSocket`. */
  cutSocket(): Promise<void>;
  restoreSocket(): Promise<void>;
  /** Cut, make the change, reconnect: what heals after this is the resync.
   *  `unseen` is the case's own probe, which must still be false when A comes back. */
  whileCut(change: () => Promise<unknown>, unseen?: () => Promise<boolean>): Promise<void>;
  /** Hand this window an event as if the daemon had sent it — only for a cue
   *  the fixture cannot make the daemon send (a scheduled Insights run). */
  deliver(event: Record<string, unknown>): Promise<void>;
  close(): Promise<void>;
}

const openContexts = new Set<BrowserContext>();
/** Close what the test left open (an expected failure throws before its own close). */
export async function closeWindows(): Promise<void> {
  for (const c of openContexts) await c.close().catch(() => undefined);
  openContexts.clear();
}

/** Another signed-in window: its own context, so nothing is shared with the
 *  other window but the daemon. Resolves with the event socket answered. */
export async function openWindow(browser: Browser, hash: string, workspaceId: string, storage: Record<string, string> = {}, root = '.shell'): Promise<Win> {
  const use = test.info().project.use;
  const ctx = await browser.newContext({
    storageState: use.storageState as string,
    baseURL: use.baseURL,
    viewport: { width: 1440, height: 900 },
    serviceWorkers: 'block',
  });
  openContexts.add(ctx);
  const page = await ctx.newPage();
  const events: string[] = [];
  const errors: string[] = [];
  let loads = 0;
  let acks = 0;
  page.on('domcontentloaded', () => { loads += 1; });
  page.on('pageerror', (e) => errors.push(String(e.stack ?? e).slice(0, 600)));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text().slice(0, 600)); });
  page.on('websocket', (s) => {
    if (!new URL(s.url()).pathname.endsWith('/ws/events')) return;
    s.on('framereceived', (f) => {
      try {
        const type = String((JSON.parse(String(f.payload)) as { type?: unknown }).type);
        if (type === 'hello_ack') acks += 1;
        events.push(type);
      } catch { /* not an event */ }
    });
  });
  await page.addInitScript(([wsId, extra]) => {
    // Once per window: a reload keeps what the page itself saved.
    if (!sessionStorage.getItem('live-proof-init')) {
      sessionStorage.setItem('live-proof-init', '1');
      localStorage.setItem('otto_workspace', wsId as string);
      localStorage.setItem('otto_firstrun_dismissed', '1');
      for (const [k, v] of Object.entries(extra as Record<string, string>)) localStorage.setItem(k, v);
    }
    // Offline emulation leaves a loopback socket open: close it and refuse the
    // retries instead (as desktop-threads-sync does). HTTP is untouched.
    let offline = false;
    addEventListener('live-proof-cut', () => { offline = true; });
    addEventListener('live-proof-restore', () => { offline = false; });
    window.WebSocket = new Proxy(window.WebSocket, {
      construct(target, args) {
        const events = new URL(args[0] as string, location.href).pathname.endsWith('/ws/events');
        if (offline && events) throw new DOMException('Test socket cut', 'NetworkError');
        const ws = Reflect.construct(target, args) as WebSocket;
        if (events) {
          ws.addEventListener('open', () => { document.documentElement.dataset.liveSocket = 'open'; });
          ws.addEventListener('close', () => { document.documentElement.dataset.liveSocket = 'closed'; });
          addEventListener('live-proof-cut', () => ws.close(), { once: true });
          addEventListener('live-proof-deliver', (e) => ws.dispatchEvent(new MessageEvent('message', { data: (e as CustomEvent<string>).detail })));
        }
        return ws;
      },
    });
  }, [workspaceId, storage] as const);
  await page.goto(`/#/${hash}`);
  await expect(page.locator(root)).toBeVisible({ timeout: 60_000 });
  await expect.poll(() => acks, { message: 'the event socket answered', timeout: 30_000 }).toBeGreaterThan(0);
  const socket = page.locator('html');
  const win: Win = {
    page,
    events,
    errors,
    loads: () => loads,
    async cutSocket() {
      await page.evaluate(() => dispatchEvent(new Event('live-proof-cut')));
      await expect(socket).toHaveAttribute('data-live-socket', 'closed');
    },
    async restoreSocket() {
      const before = acks;
      await page.evaluate(() => dispatchEvent(new Event('live-proof-restore')));
      await expect.poll(() => acks, { message: 'the event socket is back', timeout: 60_000 }).toBeGreaterThan(before);
    },
    async whileCut(change, unseen) {
      await win.cutSocket();
      await change();
      // Past any request the change set off, so nothing is read after it but by the resync.
      await new Promise((r) => setTimeout(r, 2_000));
      if (unseen) expect(await unseen(), 'A must not show the change while it is cut off').toBe(false);
      await win.restoreSocket();
    },
    async deliver(event) {
      await page.evaluate((data) => dispatchEvent(new CustomEvent('live-proof-deliver', { detail: data })), JSON.stringify(event));
      events.push(`${String(event.type)} (delivered by the test)`);
    },
    close: () => ctx.close(),
  };
  return win;
}

export interface Case {
  /** The audit row, e.g. "B/G6" or "A/Workflows: All tab". */
  row: string;
  /** What changed, and from where. */
  what: string;
  a: Win;
  change: () => Promise<unknown>;
  /** True once A shows the change. Must be false before it. */
  shows: () => Promise<boolean>;
  /** What A has on screen, for the record. */
  reads?: () => Promise<string>;
  /** Bring A back to the same view after the reload (or a revisit). */
  reopen?: () => Promise<unknown>;
  watchMs?: number;
  /** A reload of A is not the proof here (the caller has another one). */
  proof?: () => Promise<unknown>;
  /** Why this fails today. Absent = the page is live and must stay so. */
  gap?: string;
}

/** Poll `probe` for `ms`; how long it took, or null when it never held. */
export async function watch(probe: () => Promise<boolean>, ms = WATCH_MS): Promise<number | null> {
  const t0 = Date.now();
  for (;;) {
    // An element that left the page must not hold the probe past the watch.
    const seen = await Promise.race([probe().catch(() => false), new Promise<boolean>((r) => setTimeout(() => r(false), 2_000))]);
    if (seen) return Date.now() - t0;
    if (Date.now() - t0 >= ms) return null;
    await new Promise((r) => setTimeout(r, 100));
  }
}

export const text = async (l: Locator): Promise<string> =>
  (await l.first().innerText({ timeout: 1_000 }).catch(() => '(not on screen)')).replace(/\s+/g, ' ').trim().slice(0, 300);

/** One line per case for the report (OTTO_LIVE_PROOF_LOG), and on the test. */
export function record(line: Record<string, unknown>): void {
  test.info().annotations.push({ type: 'live-proof', description: JSON.stringify(line) });
  if (process.env.OTTO_LIVE_PROOF_LOG) appendFileSync(process.env.OTTO_LIVE_PROOF_LOG, `${JSON.stringify(line)}\n`);
}

export async function prove(c: Case): Promise<void> {
  const { a } = c;
  const reads = c.reads ?? (async () => '');
  expect(await a.page.evaluate(() => document.visibilityState), 'A is a visible window').toBe('visible');
  expect(await c.shows(), 'A must not show the change before it is made').toBe(false);
  const before = await reads();
  const loads = a.loads();
  const url = a.page.url();
  const seen = a.events.length;
  const failed = a.errors.length;
  await c.change();
  const ms = await watch(c.shows, c.watchMs);
  const after = await reads();
  const events = [...new Set(a.events.slice(seen))];
  if (ms === null) await a.page.screenshot({ path: test.info().outputPath('a-after-the-watch.png') });
  const crashed = (await a.page.getByText('This page hit an error').count()) > 0;
  expect(a.loads(), 'A was not reloaded while watched').toBe(loads);
  expect(a.page.url(), 'A stayed where it was').toBe(url);
  if (ms === null) {
    if (c.proof) await c.proof();
    else {
      await a.page.reload();
      await expect(a.page.locator('.shell')).toBeVisible({ timeout: 60_000 });
      await c.reopen?.();
      await expect.poll(c.shows, { message: 'after a reload A shows the change', timeout: 30_000 }).toBe(true);
    }
  }
  record({ row: c.row, what: c.what, before, after, afterReload: ms === null ? await reads() : undefined, ms, watchedMs: c.watchMs ?? WATCH_MS, events, crashed: crashed || undefined, errors: crashed ? a.errors.slice(failed, failed + 4) : undefined, verdict: ms === null ? 'STALE' : 'LIVE', gap: c.gap });
  if (c.gap) test.fail(true, c.gap);
  expect(ms, `A never showed it: ${c.what}`).not.toBeNull();
}
