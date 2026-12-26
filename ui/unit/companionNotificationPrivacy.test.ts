// Isolated offline source-level unit tests for X12 companion paths:
// 1. User-visible notification preview privacy (notificationPreviews, nativeNotice,
//    TrayPage preview/route helpers, notifications wantsNative/fireNative/reset)
// 2. Tray repeated delivery & bounded lists (trayNotices, trayStatusCounts,
//    trayStatusWriter, notifications ingest/buildRows/capNotices/mergeInFlight/dismissMany)
// 3. Missing-device cases (phoneDevice, phoneHandoff, PhoneHandoffModal,
//    PhoneAccess, PairPage, phonePair, claimNonce)
//
// Zero real devices, zero live sessions, zero auth actions, zero network, zero builds.
import assert from 'node:assert/strict';
import { describe, test } from 'node:test';
import { loadSource, deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { trayNotices, trayStatusCounts, trayStatusWriter } from '../src/lib/trayStatus.ts';
import {
  continueUrl,
  loadPairState,
  pairUrl,
  parsePairRoute,
  resetPairMemory,
  savePairState,
  secondsLeft,
  validNext,
  type PairStorage,
} from '../src/lib/phonePair.ts';
import { claimNonceFor, clearClaimNonce, type NonceStorage } from '../src/modules/phone/claimNonce.ts';
import type { Notice, PhoneDevice } from '../src/lib/api/types';

const CODE = 'a'.repeat(43);

class FakeApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

function makeNotice(over: Partial<Notice> = {}): Notice {
  return {
    id: 'n1',
    created_at: '2026-09-24T10:00:00Z',
    read: false,
    kind: 'session',
    severity: 'info',
    title: 'Deploy fix is waiting',
    body: 'Deploy fix · waiting for input',
    source_key: 'session:s1:waiting',
    action: { type: 'open_session', session_id: 's1' },
    ...over,
  };
}

function makeDevice(over: Partial<PhoneDevice> = {}): PhoneDevice {
  return {
    id: 'dev-1',
    name: 'Office phone',
    user_agent: 'Safari/18.0',
    created_at: '2026-09-20T10:00:00Z',
    last_seen_at: '2026-09-24T09:50:00Z',
    last_ip: '100.64.0.9',
    idle_expires_at: '2026-10-08T10:00:00Z',
    expires_at: '2026-12-20T10:00:00Z',
    current: false,
    ...over,
  };
}

function fakeStorage(): PairStorage & NonceStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => void data.set(k, v),
    removeItem: (k: string) => void data.delete(k),
  };
}

function throwingStorage(): PairStorage & NonceStorage {
  return {
    getItem: () => { throw new Error('SecurityError'); },
    setItem: () => { throw new Error('QuotaExceededError'); },
    removeItem: () => { throw new Error('SecurityError'); },
  };
}

function createPreviewFixture(opts: { initial?: string | null; withWindow?: boolean; docHidden?: boolean } = {}) {
  const store = new Map<string, string>();
  if (opts.initial !== undefined && opts.initial !== null) {
    store.set('otto.hideNotificationPreviews', opts.initial);
  }
  let blockSet = false;
  let blockRemove = false;
  const writes: Array<[string, string]> = [];
  const winListeners = new Map<string, Array<(e: Record<string, unknown>) => void>>();
  const docListeners = new Map<string, Array<() => void>>();
  const doc = {
    hidden: opts.docHidden ?? false,
    addEventListener(type: string, cb: () => void) {
      const list = docListeners.get(type) ?? [];
      list.push(cb);
      docListeners.set(type, list);
    },
  };
  const win = opts.withWindow
    ? {
        addEventListener(type: string, cb: (e: Record<string, unknown>) => void) {
          const list = winListeners.get(type) ?? [];
          list.push(cb);
          winListeners.set(type, list);
        },
      }
    : undefined;

  const { notificationPreviews } = loadSource(
    new URL('../src/lib/stores/notificationPreviews.svelte.ts', import.meta.url),
    {
      '../storage': {
        lsGet: (k: string) => store.get(k) ?? null,
        lsSet: (k: string, v: string) => {
          writes.push([k, v]);
          if (!blockSet) store.set(k, v);
        },
        lsRemove: (k: string) => {
          if (!blockRemove) store.delete(k);
        },
      },
    },
    { window: win, document: doc },
  );

  const calls: string[] = [];
  const banners: Array<Record<string, unknown>> = [];
  const permission: {
    granted: () => boolean | null | Promise<boolean | null>;
    request: () => string | null | Promise<string | null>;
  } = {
    granted: () => true,
    request: () => 'denied',
  };

  const { sendNativeNotice } = loadSource(
    new URL('../src/lib/stores/nativeNotice.ts', import.meta.url),
    {
      './notificationPreviews.svelte': { notificationPreviews },
      '#desktop/core': {
        invoke: async (cmd: string, payload: Record<string, unknown>) => {
          calls.push(cmd);
          if (cmd.endsWith('|is_permission_granted')) return permission.granted();
          if (cmd.endsWith('|request_permission')) return permission.request();
          if (cmd.endsWith('|notify')) banners.push(structuredClone(payload));
          return undefined;
        },
      },
    },
  );

  return {
    notificationPreviews,
    sendNativeNotice,
    store,
    writes,
    calls,
    banners,
    permission,
    doc,
    setBlockSet: (v: boolean) => { blockSet = v; },
    setBlockRemove: (v: boolean) => { blockRemove = v; },
    emitStorage: (key: string | null) => {
      for (const cb of winListeners.get('storage') ?? []) cb({ key });
    },
    emitVisibility: (hidden: boolean) => {
      doc.hidden = hidden;
      for (const cb of docListeners.get('visibilitychange') ?? []) cb();
    },
  };
}

function createNotificationsStore(opts: {
  get?: (path: string) => Promise<unknown>;
  post?: (path: string, body?: unknown) => Promise<unknown>;
  del?: (path: string) => Promise<unknown>;
  activeSessionId?: string | null;
  doc?: { hidden: boolean; hasFocus: () => boolean };
  isDesktopApp?: boolean;
  isEmbedded?: boolean;
  sendNativeNotice?: (n: Notice) => Promise<void>;
} = {}) {
  const sentNative: Notice[] = [];
  const api = {
    get: opts.get ?? (async () => []),
    post: opts.post ?? (async () => ({ changed: 0 })),
    del: opts.del ?? (async () => ({})),
    put: async (_p: string, body: unknown) => body,
  };
  const globals: Record<string, unknown> = {};
  if (opts.isDesktopApp) globals.window = { __OTTO_DESKTOP__: {} };
  if (opts.doc) globals.document = opts.doc;

  const mod = loadSource(
    new URL('../src/lib/stores/notifications.svelte.ts', import.meta.url),
    {
      svelte: { untrack: <T>(fn: () => T) => fn() },
      '../api/client': { api },
      '../toast.svelte': { toasts: { warn() {}, info() {}, error() {} } },
      '../toastError': { toastError() {} },
      '../external': { openExternal: async () => {} },
      './workspace.svelte': {
        ws: {
          sessions: [],
          sessionById: new Map(),
          statusMap: {},
          activeSessionId: opts.activeSessionId ?? null,
          getSession: () => null,
          markNeedsYou() {},
        },
      },
      '../desktop': { isEmbedded: opts.isEmbedded ?? false },
      '../router.svelte': { router: { go() {} } },
      '../noticeRoute': { parseNoticeRoute: () => ({ kind: 'route', route: '' }) },
      '../confirm.svelte': { confirmer: { ask: async () => true } },
      './nativeNotice': {
        sendNativeNotice: opts.sendNativeNotice ?? (async (n: Notice) => void sentNative.push(n)),
      },
    },
    globals,
  );
  return {
    notifications: mod.notifications,
    buildRows: mod.buildRows,
    capNotices: mod.capNotices,
    mergeInFlight: mod.mergeInFlight,
    NOTICE_CAP: mod.NOTICE_CAP as number,
    sentNative,
  };
}

// ============================================================================
// 1. NOTIFICATION PREVIEW PRIVACY
// ============================================================================

describe('1. Notification preview privacy', () => {
  test('notificationPreviews decodes only exact "1" as hidden and persists no notice content', () => {
    for (const raw of [null, '', '0', 'true', 'yes', '1 ', 'false', '{"hidden":true}']) {
      const f = createPreviewFixture({ initial: raw });
      assert.equal(f.notificationPreviews.hidden, false, `initial=${String(raw)} must stay visible`);
      assert.equal(f.notificationPreviews.read(), false);
    }

    const enabled = createPreviewFixture({ initial: '1' });
    assert.equal(enabled.notificationPreviews.hidden, true);
    assert.equal(enabled.notificationPreviews.read(), true);

    const f = createPreviewFixture();
    assert.equal(f.notificationPreviews.set(true), true);
    assert.deepEqual(f.writes, [['otto.hideNotificationPreviews', '1']]);
    assert.equal(f.store.get('otto.hideNotificationPreviews'), '1');

    // Blocked removal fails closed: preference stays hidden and reports false.
    f.setBlockRemove(true);
    assert.equal(f.notificationPreviews.set(false), false);
    assert.equal(f.notificationPreviews.hidden, true);
    assert.equal(f.store.get('otto.hideNotificationPreviews'), '1');
  });

  test('notificationPreviews refreshes on native tray reveal after missing both preference changes', () => {
    const f = createPreviewFixture({ withWindow: true, docHidden: true });
    const key = 'otto.hideNotificationPreviews';

    // Another window changes the setting without a storage or visibility event here.
    f.store.set(key, '1');
    assert.equal(f.notificationPreviews.hidden, false);
    f.notificationPreviews.refresh();
    assert.equal(f.notificationPreviews.hidden, true);
    assert.deepEqual([...f.store], [[key, '1']]);

    f.store.delete(key);
    assert.equal(f.notificationPreviews.hidden, true);
    f.notificationPreviews.refresh();
    assert.equal(f.notificationPreviews.hidden, false);
    assert.equal(f.store.size, 0);
    assert.deepEqual(f.writes, []);
  });

  test('notificationPreviews syncs across windows via storage and visibilitychange without reacting to unrelated keys', () => {
    const f = createPreviewFixture({ withWindow: true });
    assert.equal(f.notificationPreviews.hidden, false);

    // Unrelated key mutation is ignored even if storage changed behind the scenes.
    f.store.set('otto.hideNotificationPreviews', '1');
    f.emitStorage('otto.theme');
    assert.equal(f.notificationPreviews.hidden, false, 'unrelated storage key ignored');

    // Matching key updates immediately.
    f.emitStorage('otto.hideNotificationPreviews');
    assert.equal(f.notificationPreviews.hidden, true);

    // localStorage.clear() delivers event.key === null and resets to false.
    f.store.clear();
    f.emitStorage(null);
    assert.equal(f.notificationPreviews.hidden, false);

    // visibilitychange refreshes ONLY when becoming visible, not while hidden.
    f.store.set('otto.hideNotificationPreviews', '1');
    f.emitVisibility(true);
    assert.equal(f.notificationPreviews.hidden, false, 'hidden document skips refresh');
    f.emitVisibility(false);
    assert.equal(f.notificationPreviews.hidden, true, 'revealed document picks up privacy bit');
  });

  test('sendNativeNotice masks sensitive, RTL, long, multiline, empty & extra fields when hidden and strips extra fields when shown', async () => {
    const f = createPreviewFixture({ initial: '1' });
    const sensitiveCases = [
      {
        title: 'Secret PROD DB password rotated',
        body: 'Bearer sk-live-999999\nSELECT * FROM secrets',
        argument: 'kubectl delete prod',
        source_key: 'session:secret-id:waiting',
        token: 'otto_dev_supersecret',
      },
      {
        title: 'סוד אבטחה: התראה דחופה',
        body: 'תוכן פרטי בעברית עם מזהה 42-RTL',
        secret: 'rtl-secret',
      },
      {
        title: 'A'.repeat(2048),
        body: 'B'.repeat(4096),
      },
      {
        title: '',
        body: '',
      },
    ];

    for (const payload of sensitiveCases) {
      await f.sendNativeNotice(payload);
    }

    assert.equal(f.banners.length, sensitiveCases.length);
    for (const banner of f.banners) {
      assert.deepEqual(banner, {
        options: { title: 'Otto', body: 'Open Otto to view this notification.' },
      });
    }
    const serialized = JSON.stringify(f.banners);
    assert.doesNotMatch(serialized, /Secret|sk-live|kubectl|otto_dev|סוד|תוכן|AAAA|BBBB/);

    // When previews are visible, ONLY title and body are forwarded — extra fields never leak.
    assert.equal(f.notificationPreviews.set(false), true);
    f.banners.length = 0;
    await f.sendNativeNotice(sensitiveCases[0]);
    await f.sendNativeNotice(sensitiveCases[1]);
    await f.sendNativeNotice(sensitiveCases[3]);

    assert.deepEqual(f.banners, [
      { options: { title: sensitiveCases[0].title, body: sensitiveCases[0].body } },
      { options: { title: sensitiveCases[1].title, body: sensitiveCases[1].body } },
      { options: { title: '', body: '' } },
    ]);
    assert.doesNotMatch(JSON.stringify(f.banners), /kubectl|otto_dev_supersecret|rtl-secret/);
  });

  test('sendNativeNotice handles null/default permission, mid-check privacy flip, and later OS permission grant', async () => {
    const f = createPreviewFixture();
    // 1. is_permission_granted returns null, request_permission returns 'default' -> never notifies.
    f.permission.granted = () => null;
    f.permission.request = () => 'default';
    await f.sendNativeNotice({ title: 'Private', body: 'Body' });
    assert.deepEqual(f.banners, []);
    assert.equal(f.calls.filter((c) => c.endsWith('|request_permission')).length, 1);

    // 2. Subsequent call while still ungranted does not re-prompt.
    await f.sendNativeNotice({ title: 'Private 2', body: 'Body 2' });
    assert.equal(f.calls.filter((c) => c.endsWith('|request_permission')).length, 1);
    assert.deepEqual(f.banners, []);

    // 3. User later grants permission in macOS System Settings, and flips privacy ON while check is in flight.
    const gate = deferred<boolean>();
    f.permission.granted = () => gate.promise;
    const pending = f.sendNativeNotice({ title: 'Private 3', body: 'Secret body 3' });
    f.notificationPreviews.set(true);
    gate.resolve(true);
    await pending;

    assert.deepEqual(f.banners, [
      { options: { title: 'Otto', body: 'Open Otto to view this notification.' } },
    ]);
    assert.equal(f.calls.filter((c) => c.endsWith('|request_permission')).length, 1);
  });

  test('TrayPage preview() hides private, RTL, and long titles behind generic single/numbered labels and passes through when visible', () => {
    const previewState = { hidden: true };
    const ctx = componentFunctions(
      new URL('../src/modules/desktop/TrayPage.svelte', import.meta.url),
      ['preview'],
      { notificationPreviews: previewState },
    );

    // Single item in section -> unnumbered generic category.
    assert.equal(ctx.preview('Secret prod deploy', 'Approval request', 0, 1), 'Approval request');
    assert.equal(ctx.preview('סוד בעברית', 'Waiting for input', 0, 1), 'Waiting for input');
    assert.equal(ctx.preview('X'.repeat(500), 'Alert', 0, 1), 'Alert');
    assert.equal(ctx.preview('', 'Notification', 0, 1), 'Notification');
    assert.equal(ctx.preview('Private repo session', 'Running session', 0, 1), 'Running session');

    // Multiple items in section -> 1-based numbered generic labels, zero private text.
    assert.equal(ctx.preview('k8s-fixture deploy', 'Approval request', 0, 3), '1. Approval request');
    assert.equal(ctx.preview('Deploy fix is waiting', 'Waiting for input', 1, 3), '2. Waiting for input');
    assert.equal(ctx.preview('Private stack trace', 'Alert', 2, 3), '3. Alert');

    // Previews visible -> returns verbatim title (including RTL, long, and empty string).
    previewState.hidden = false;
    assert.equal(ctx.preview('Deploy fix is waiting', 'Waiting for input', 0, 2), 'Deploy fix is waiting');
    assert.equal(ctx.preview('סוד בעברית', 'Notification', 0, 1), 'סוד בעברית');
    assert.equal(ctx.preview('', 'Notification', 0, 1), '');
  });

  test('notifications.wantsNative respects document.hidden / focus; fireNative skips embedded iframe; resetForIdentity wipes private rows', async () => {
    const waiting = makeNotice({ action: { type: 'open_session', session_id: 's1' } });

    // Watching s1 in focused visible window -> no native banner.
    const focused = createNotificationsStore({
      activeSessionId: 's1',
      doc: { hidden: false, hasFocus: () => true },
    });
    assert.equal(focused.notifications.wantsNative(waiting), false);

    // Watching s1 while window is hidden -> earns native banner.
    const hiddenWin = createNotificationsStore({
      activeSessionId: 's1',
      doc: { hidden: true, hasFocus: () => true },
    });
    assert.equal(hiddenWin.notifications.wantsNative(waiting), true);

    // Watching s1 while window is unfocused (another app active) -> earns native banner.
    const unfocused = createNotificationsStore({
      activeSessionId: 's1',
      doc: { hidden: false, hasFocus: () => false },
    });
    assert.equal(unfocused.notifications.wantsNative(waiting), true);

    // Embedded side-by-side iframe never fires duplicate native OS banners.
    const embedded = createNotificationsStore({
      isDesktopApp: true,
      isEmbedded: true,
      activeSessionId: 's2',
    });
    embedded.notifications.ingest(makeNotice({ id: 'warn-1', severity: 'warn', title: 'Private alert' }));
    await new Promise((r) => setImmediate(r));
    assert.equal(embedded.sentNative.length, 0, 'embedded pane suppresses native banner');

    // Outside Rune (browser / paired phone) never invokes native OS banners either.
    const browserOnly = createNotificationsStore({
      isDesktopApp: false,
      isEmbedded: false,
      activeSessionId: 's2',
    });
    browserOnly.notifications.ingest(makeNotice({ id: 'warn-b', severity: 'error', title: 'Browser alert' }));
    await new Promise((r) => setImmediate(r));
    assert.equal(browserOnly.sentNative.length, 0, 'non-Rune browser never invokes native banner');

    // Main Rune desktop window DOES route warn/unwatched waiting notices to sendNativeNotice.
    const desktopMain = createNotificationsStore({
      isDesktopApp: true,
      isEmbedded: false,
      activeSessionId: 's2',
    });
    desktopMain.notifications.ingest(makeNotice({ id: 'warn-m', severity: 'warn', title: 'Desktop alert' }));
    await new Promise((r) => setImmediate(r));
    assert.equal(desktopMain.sentNative.length, 1);
    assert.equal(desktopMain.sentNative[0].id, 'warn-m');

    // Identity switch / sign-out immediately wipes private notices and settings readiness.
    embedded.notifications.prefsLoaded = true;
    embedded.notifications.loaded = true;
    embedded.notifications.settled = true;
    embedded.notifications.resetForIdentity();
    assert.equal(embedded.notifications.notices.length, 0);
    assert.equal(embedded.notifications.loaded, false);
    assert.equal(embedded.notifications.settled, false);
    assert.equal(embedded.notifications.prefsLoaded, false);
  });
});

// ============================================================================
// 2. TRAY REPEATED DELIVERY & BOUNDED LISTS
// ============================================================================

describe('2. Tray repeated delivery & bounded lists', () => {
  test('trayNotices collapses repeated waiting deliveries across IDs keeping newest timestamp and original slot', () => {
    const older = makeNotice({
      id: 'n-wait-1',
      created_at: '2026-09-24T10:00:00Z',
      title: 'Old wait',
      action: { type: 'open_route', route: 'threads/t-old' },
    });
    const middle = makeNotice({
      id: 'n-alert',
      kind: 'system',
      severity: 'warn',
      source_key: null,
      created_at: '2026-09-24T10:05:00Z',
      title: 'Witness alert',
    });
    const newer = makeNotice({
      id: 'n-wait-2',
      created_at: '2026-09-24T10:10:00Z',
      title: 'Refreshed wait',
      action: { type: 'open_route', route: 'threads/t-new' },
    });

    // Older first, newer last -> newer wins, keeps original insertion slot before middle.
    const merged = trayNotices([older, middle, newer]);
    assert.equal(merged.length, 2);
    assert.equal(merged[0].id, 'n-wait-2');
    assert.equal(merged[0].title, 'Refreshed wait');
    assert.equal(merged[1].id, 'n-alert');

    // Newer first, older last -> older replay cannot downgrade newer copy.
    const reversed = trayNotices([newer, middle, older]);
    assert.equal(reversed.length, 2);
    assert.equal(reversed[0].id, 'n-wait-2');

    // Equal timestamps (and unparsable timestamps) keep the first copy deterministically.
    const tieA = makeNotice({ id: 'tie-a', created_at: '2026-09-24T10:00:00Z', title: 'First tie' });
    const tieB = makeNotice({ id: 'tie-b', created_at: '2026-09-24T10:00:00Z', title: 'Second tie' });
    assert.equal(trayNotices([tieA, tieB])[0].id, 'tie-a');

    const badA = makeNotice({ id: 'bad-a', created_at: 'not-a-date', title: 'Bad A' });
    const badB = makeNotice({ id: 'bad-b', created_at: 'also-bad', title: 'Bad B' });
    assert.equal(trayNotices([badA, badB])[0].id, 'bad-a');
  });

  test('trayNotices deduplicates repeated alert IDs and updates needsYou across read/unread re-deliveries', () => {
    const alertOld = makeNotice({
      id: 'alert-1',
      kind: 'system',
      severity: 'error',
      source_key: 'wf:run1',
      created_at: '2026-09-24T10:00:00Z',
      title: 'Workflow failed (v1)',
    });
    const alertNew = makeNotice({
      ...alertOld,
      created_at: '2026-09-24T10:05:00Z',
      title: 'Workflow failed (v2)',
    });
    const distinctAlert = makeNotice({
      id: 'alert-2',
      kind: 'system',
      severity: 'error',
      source_key: 'wf:run1', // same source_key, different id -> stays distinct
      created_at: '2026-09-24T10:06:00Z',
      title: 'Second alert',
    });

    const deduped = trayNotices([alertOld, alertNew, distinctAlert]);
    assert.equal(deduped.length, 2);
    assert.equal(deduped[0].title, 'Workflow failed (v2)');
    assert.equal(deduped[1].id, 'alert-2');
    assert.equal(trayStatusCounts({ running: 1, approvalsCount: 1, notices: [alertOld, alertNew, distinctAlert] }).needsYou, 3);

    // Re-delivery after read: newer unread resurrects needsYou (0 -> 1).
    const readWait = makeNotice({ id: 'w1', read: true, created_at: '2026-09-24T10:00:00Z' });
    const refiredWait = makeNotice({ id: 'w2', read: false, created_at: '2026-09-24T10:05:00Z' });
    assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: [readWait] }).needsYou, 0);
    assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: [readWait, refiredWait] }).needsYou, 1);

    // Newer read beats older unread replay (stays 0).
    const newerRead = makeNotice({ id: 'w3', read: true, created_at: '2026-09-24T10:10:00Z' });
    assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: [newerRead, refiredWait] }).needsYou, 0);
  });

  test('trayNotices vs trayStatusCounts waiting-key regex parity (pins non-canonical :waiting edge case)', () => {
    // Canonical `session:<id>:waiting` deduplicates in both trayNotices and trayStatusCounts.
    const canonical = [
      makeNotice({ id: 'c1', source_key: 'session:abc:waiting', created_at: '2026-09-24T10:00:00Z' }),
      makeNotice({ id: 'c2', source_key: 'session:abc:waiting', created_at: '2026-09-24T10:01:00Z' }),
    ];
    assert.equal(trayNotices(canonical).length, 1);
    assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: canonical }).needsYou, 1);

    // Non-canonical `kind: 'session'` with `:waiting` suffix lacking `session:<nonempty>:`
    // fails `/^session:.+:waiting$/` in trayNotices (kept separate by id) yet matches
    // `.endsWith(':waiting')` in trayStatusCounts and TrayPage.svelte (counted twice).
    const nonCanonical = [
      makeNotice({ id: 'nc1', source_key: 'thread:t1:waiting', created_at: '2026-09-24T10:00:00Z' }),
      makeNotice({ id: 'nc2', source_key: 'thread:t1:waiting', created_at: '2026-09-24T10:01:00Z' }),
    ];
    assert.equal(trayNotices(nonCanonical).length, 2);
    assert.equal(trayStatusCounts({ running: 0, approvalsCount: 0, notices: nonCanonical }).needsYou, 2);
  });

  test('TrayPage noticeRouteOf() preserves thread/session routes on replay and part() retains last good data across transient errors', async () => {
    let calls = 0;
    let shouldFail = false;
    let saved: unknown = ['initial'];
    const ctx = componentFunctions(
      new URL('../src/modules/desktop/TrayPage.svelte', import.meta.url),
      ['noticeRouteOf', 'isToday', 'prettyChord', 'part'],
      {
        Date,
        auth: { phase: 'ready' },
        errors: {} as Record<string, string>,
        api: {
          bg: {
            get: async () => {
              calls++;
              if (shouldFail) throw new Error('daemon busy');
              return ['fresh'];
            },
          },
        },
        isAbortError: (e: unknown) => e instanceof Error && e.name === 'AbortError',
        loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
      },
    );

    assert.equal(
      ctx.noticeRouteOf(makeNotice({ action: { type: 'open_route', route: 'threads/rt_replay' } })),
      'threads/rt_replay',
    );
    assert.equal(
      ctx.noticeRouteOf(makeNotice({ action: { type: 'open_session', session_id: 's9' } })),
      'agents/s9',
    );
    assert.equal(
      ctx.noticeRouteOf(makeNotice({ action: null, source_key: 'session:s7:waiting' })),
      'agents/s7',
    );
    assert.equal(
      ctx.noticeRouteOf(makeNotice({ action: null, kind: 'system', source_key: null })),
      undefined,
    );
    assert.equal(ctx.prettyChord('Cmd+Option+Space'), '⌘⌥Space');
    assert.equal(ctx.isToday(new Date().toISOString()), true);
    assert.equal(ctx.isToday('2020-01-01T00:00:00Z'), false);
    assert.equal(ctx.isToday('not-a-timestamp'), false);

    const run = ctx.part('notices', '/notifications', (v: unknown) => { saved = v; });

    // Failure keeps last good value and records error.
    shouldFail = true;
    const ok1 = await run(new AbortController().signal);
    assert.equal(ok1, false);
    assert.deepEqual(saved, ['initial']);
    assert.equal(ctx.errors.notices, 'daemon busy');

    // Retry success updates value and clears error.
    shouldFail = false;
    const ok2 = await run(new AbortController().signal);
    assert.equal(ok2, true);
    assert.deepEqual(saved, ['fresh']);
    assert.equal('notices' in ctx.errors, false);

    // Signed-out phase skips network fetch cleanly.
    ctx.auth.phase = 'login';
    const before = calls;
    assert.equal(await run(new AbortController().signal), true);
    assert.equal(calls, before);
  });

  test('notifications store handles repeated delivery after read/dismiss/reload while retaining unrelated rows', async () => {
    let failDismiss = false;
    const dismissedPayloads: unknown[] = [];
    const { notifications, buildRows, mergeInFlight } = createNotificationsStore({
      post: async (path, body) => {
        if (path === '/notifications/dismiss') {
          dismissedPayloads.push(body);
          if (failDismiss) throw new Error('dismiss 500');
          return { changed: 2 };
        }
        return { changed: 1 };
      },
    });

    const w1 = makeNotice({ id: 'w1', created_at: '2026-09-24T10:00:00Z', read: false, title: 'Wait 1' });
    const w2 = makeNotice({ id: 'w2', created_at: '2026-09-24T10:05:00Z', read: false, title: 'Wait 2' });
    const kept = makeNotice({
      id: 'sys-kept',
      kind: 'system',
      severity: 'info',
      source_key: null,
      created_at: '2026-09-24T09:00:00Z',
      read: true,
      title: 'Kept notice',
      body: 'Unrelated row',
      action: null,
    });

    notifications.notices = [w2, w1, kept];

    // Grouped session row collapses w1 + w2 into 1 unread row while keeping unrelated notice separate.
    const rows = buildRows(notifications.notices, () => ({ title: 'Deploy fix', provider: 'claude' }));
    assert.equal(rows.length, 2);
    assert.equal(rows[0].key, 'session:s1');
    assert.equal(rows[0].notices.length, 2);
    assert.equal(rows[0].latest.id, 'w2');
    assert.equal(rows[0].unread, true);
    assert.equal(rows[1].key, 'sys-kept');

    // Failed bulk dismiss restores group sorted newest-first without dropping unrelated or live rows.
    failDismiss = true;
    const pendingDismiss = notifications.dismissMany(['w2', 'w1']);
    assert.equal(notifications.notices.map((x: Notice) => x.id).join(','), 'sys-kept');
    const liveArrival = makeNotice({
      id: 'live-1',
      kind: 'system',
      source_key: null,
      created_at: '2026-09-24T10:15:00Z',
      title: 'Live arrival',
      action: null,
    });
    notifications.ingest(liveArrival);
    await pendingDismiss;
    assert.equal(
      notifications.notices.map((x: Notice) => x.id).join(','),
      'live-1,w2,w1,sys-kept',
      'failed dismissMany restores dismissed items in timestamp order while preserving live arrival and unrelated row',
    );

    // Successful bulk dismiss removes only the group and keeps unrelated rows.
    failDismiss = false;
    await notifications.dismissMany(['w2', 'w1']);
    assert.equal(notifications.notices.map((x: Notice) => x.id).join(','), 'live-1,sys-kept');

    // Pin exact buildRows bucket vs group-severity behavior:
    // an older error notice grouped under a newer info :idle notice raises row.severity to 'error',
    // while bucket still checks latest.severity ('info' -> bucket 2 Recent instead of bucket 1 Alerts).
    const groupedSeverity = buildRows(
      [
        makeNotice({ id: 'g-idle', created_at: '2026-09-24T11:00:00Z', severity: 'info', source_key: 'session:s9:idle' }),
        makeNotice({ id: 'g-err', created_at: '2026-09-24T10:00:00Z', severity: 'error', source_key: 'session:s9:exited' }),
      ],
      () => ({ title: 'Worker', provider: 'codex' }),
    );
    assert.equal(groupedSeverity.length, 1);
    assert.equal(groupedSeverity[0].severity, 'error');
    assert.equal(groupedSeverity[0].bucket, 2);

    // An idle notice uses the word its session's row shows.
    const idleText = (status_source?: 'turns' | 'screen') => buildRows(
      [makeNotice({ id: 'g-quiet', created_at: '2026-09-24T11:00:00Z', severity: 'info', source_key: 'session:s9:idle' })],
      () => ({ title: 'Worker', provider: 'agy', status_source }),
    )[0].text;
    assert.match(idleText('screen'), /^Quiet/);
    assert.match(idleText('turns'), /^Idle/);
    assert.match(idleText(), /^Idle/);

    // Re-delivery after dismiss re-enters at the top.
    notifications.ingest(makeNotice({ id: 'w2', created_at: '2026-09-24T10:20:00Z', read: false }));
    assert.equal(notifications.notices[0].id, 'w2');

    // mergeInFlight: keeps newer live revision over stale snapshot, lets server equal-or-newer read copy win.
    const snapOld = [makeNotice({ id: 'm1', created_at: '2026-09-24T10:00:00Z', read: true, body: 'old' }), kept];
    const liveNew = [makeNotice({ id: 'm1', created_at: '2026-09-24T10:05:00Z', read: false, body: 'refreshed' })];
    const mergedNew = mergeInFlight(snapOld, liveNew);
    assert.equal(mergedNew[0].id, 'm1');
    assert.equal(mergedNew[0].read, false);
    assert.equal(mergedNew[0].body, 'refreshed');
    assert.equal(mergedNew[1].id, 'sys-kept');

    const snapNewerRead = [makeNotice({ id: 'm1', created_at: '2026-09-24T10:10:00Z', read: true, body: 'server-read' })];
    const mergedServerTruth = mergeInFlight(snapNewerRead, liveNew);
    assert.equal(mergedServerTruth[0].read, true);
    assert.equal(mergedServerTruth[0].body, 'server-read');

    // Pin exact lexicographic comparison behavior in mergeInFlight:
    // '2026-09-24T10:00:00Z' >= '2026-09-24T10:00:00.500Z' is true in JS string order ('.' < 'Z'),
    // so a 500ms-newer millisecond-precision replay is treated as older when snapshot lacks fractional seconds.
    const snapWholeSec = [makeNotice({ id: 'ms1', created_at: '2026-09-24T10:00:00Z', read: true, body: 'whole-sec' })];
    const liveFracSec = [makeNotice({ id: 'ms1', created_at: '2026-09-24T10:00:00.500Z', read: false, body: 'frac-sec' })];
    assert.equal(mergeInFlight(snapWholeSec, liveFracSec)[0].body, 'whole-sec');
  });

  test('capNotices enforces bounded list dropping oldest read rows before unread rows, and trayStatusWriter caps burst writes', async () => {
    const { capNotices, NOTICE_CAP } = createNotificationsStore();
    assert.equal(NOTICE_CAP, 300);

    const list: Notice[] = [
      makeNotice({ id: 'u-newest', read: false, created_at: '2026-09-24T10:05:00Z' }),
      makeNotice({ id: 'r-new', read: true, created_at: '2026-09-24T10:04:00Z' }),
      makeNotice({ id: 'u-old', read: false, created_at: '2026-09-24T10:03:00Z' }),
      makeNotice({ id: 'r-mid', read: true, created_at: '2026-09-24T10:02:00Z' }),
      makeNotice({ id: 'r-oldest', read: true, created_at: '2026-09-24T10:01:00Z' }),
    ];

    // Cap at 3: drops r-oldest and r-mid first, keeping both unread rows + newest read row.
    assert.deepEqual(
      capNotices(list, 3).map((n: Notice) => n.id),
      ['u-newest', 'r-new', 'u-old'],
    );

    // Cap at 2 when 3 unread exist: drops all read rows first, then trims oldest unread.
    const allUnread = [
      makeNotice({ id: 'u1', read: false }),
      makeNotice({ id: 'u2', read: false }),
      makeNotice({ id: 'u3', read: false }),
      makeNotice({ id: 'r1', read: true }),
    ];
    assert.deepEqual(
      capNotices(allUnread, 2).map((n: Notice) => n.id),
      ['u1', 'u2'],
    );

    // trayStatusWriter collapses repeated bursts, ignores identical pairs, and clamps values.
    const writes: Array<[number, number]> = [];
    const writer = trayStatusWriter((r, n) => void writes.push([r, n]), 15);
    writer.set(-3.4, 2.9);
    writer.set(1.8, 2.1);
    writer.set(1.2, 2.4); // clamps to (1, 2) same as previous pending
    await new Promise((r) => setTimeout(r, 35));
    assert.deepEqual(writes, [[1, 2]]);

    // Duplicate delivery of same counts writes nothing.
    writer.set(1, 2);
    await new Promise((r) => setTimeout(r, 35));
    assert.deepEqual(writes, [[1, 2]]);

    // Immediate teardown flush cancels pending update and writes (0, 0) once.
    writer.set(4, 5);
    writer.flush(0, 0);
    await new Promise((r) => setTimeout(r, 35));
    assert.deepEqual(writes, [[1, 2], [0, 0]]);
  });
});

// ============================================================================
// 3. MISSING-DEVICE CASES
// ============================================================================

describe('3. Missing-device cases', () => {
  test('phoneDevice handles zero device, malformed payload, offline/401 errors, concurrent ensure, and reset', async () => {
    function loadPhoneDevice(meImpl: () => Promise<unknown>) {
      let calls = 0;
      const { phoneDevice } = loadSource(
        new URL('../src/lib/stores/phoneDevice.svelte.ts', import.meta.url),
        { '../api/phone': { phoneApi: { me: () => { calls++; return meImpl(); } } } },
      );
      return { phoneDevice, calls: () => calls };
    }

    // 1. Desktop / zero paired device.
    const zero = loadPhoneDevice(async () => ({ device: null }));
    await zero.phoneDevice.ensure();
    assert.equal(zero.phoneDevice.known, true);
    assert.equal(zero.phoneDevice.device, null);
    assert.equal(zero.phoneDevice.isPairedPhone, false);

    // 2. Malformed payload missing `device` field -> safely treated as null.
    const malformed = loadPhoneDevice(async () => ({}));
    await malformed.phoneDevice.ensure();
    assert.equal(malformed.phoneDevice.known, true);
    assert.equal(malformed.phoneDevice.device, null);
    assert.equal(malformed.phoneDevice.isPairedPhone, false);

    // 3. Offline / revoked 401 failure -> safely degrades to desktop (no throw).
    const revoked = loadPhoneDevice(async () => { throw new FakeApiError(401, 'device revoked'); });
    await revoked.phoneDevice.ensure();
    assert.equal(revoked.phoneDevice.known, true);
    assert.equal(revoked.phoneDevice.device, null);
    assert.equal(revoked.phoneDevice.isPairedPhone, false);

    // 4. Concurrent ensure() deduplicates to 1 call; reset() after settlement re-enables fetching.
    const gate = deferred<{ device: PhoneDevice | null }>();
    let reply: () => Promise<{ device: PhoneDevice | null }> = () => gate.promise;
    const shared = loadPhoneDevice(() => reply());
    const p1 = shared.phoneDevice.ensure();
    const p2 = shared.phoneDevice.ensure();
    assert.equal(shared.calls(), 1);
    gate.resolve({ device: makeDevice({ id: 'dev-me', name: 'My iPhone', current: true }) });
    await Promise.all([p1, p2]);
    assert.equal(shared.phoneDevice.isPairedPhone, true);
    assert.equal(shared.phoneDevice.device?.name, 'My iPhone');

    shared.phoneDevice.reset();
    assert.equal(shared.phoneDevice.known, false);
    assert.equal(shared.phoneDevice.isPairedPhone, false);
    reply = async () => ({ device: null });
    await shared.phoneDevice.ensure();
    assert.equal(shared.calls(), 2);
    assert.equal(shared.phoneDevice.isPairedPhone, false);

    // A rename on the Mac: refresh() reads this phone again and keeps it when the read fails.
    let row: () => Promise<{ device: PhoneDevice | null }> = async () => ({ device: makeDevice({ id: 'dev-me', name: 'Old name' }) });
    const renamed = loadPhoneDevice(() => row());
    await renamed.phoneDevice.ensure();
    row = async () => ({ device: makeDevice({ id: 'dev-me', name: 'New name' }) });
    assert.equal(await renamed.phoneDevice.refresh(), true);
    assert.equal(renamed.phoneDevice.device?.name, 'New name');
    row = async () => { throw new Error('offline'); };
    assert.equal(await renamed.phoneDevice.refresh(), false);
    assert.equal(renamed.phoneDevice.device?.name, 'New name');

    // 5. Pin current source gap: reset() while ensure() is in-flight does not discard stale inflight promise.
    const staleGate = deferred<{ device: PhoneDevice | null }>();
    const race = loadPhoneDevice(() => staleGate.promise);
    const first = race.phoneDevice.ensure();
    race.phoneDevice.reset();
    staleGate.resolve({ device: makeDevice({ id: 'stale-phone', name: 'Revoked Phone' }) });
    await first;
    assert.equal(race.phoneDevice.device?.id, 'stale-phone');
  });

  test('phoneHandoff offers "Continue on phone…" on desktop/zero-device and suppresses it on a paired phone', () => {
    let ensured = 0;
    const mockPhoneDevice = {
      isPairedPhone: false,
      ensure: () => { ensured++; return Promise.resolve(); },
    };
    const { phoneHandoff } = loadSource(
      new URL('../src/lib/stores/phoneHandoff.svelte.ts', import.meta.url),
      { './phoneDevice.svelte': { phoneDevice: mockPhoneDevice } },
    );

    const desktopItems = phoneHandoff.menuItem('threads/t1', 'this thread');
    assert.equal(ensured, 1);
    assert.equal(desktopItems.length, 1);
    assert.equal(desktopItems[0].label, 'Continue on phone…');
    desktopItems[0].action();
    assert.deepEqual(structuredClone(phoneHandoff.request), { route: 'threads/t1', what: 'this thread' });
    phoneHandoff.close();
    assert.equal(phoneHandoff.request, null);

    // Paired phone hides handoff affordance.
    mockPhoneDevice.isPairedPhone = true;
    assert.equal(phoneHandoff.menuItem('threads/t1', 'this thread').length, 0);
  });

  test('PhoneHandoffModal falls back to pairing on zero devices or devices() failure, handles off/409/offline, and never claims paired on failed approve', async () => {
    function modalFixture(phoneApi: Record<string, (...args: any[]) => Promise<unknown>>, over: Record<string, unknown> = {}) {
      const toastsLog: Array<[string, string, string?]> = [];
      let pairedCallbacks = 0;
      const ctx = componentFunctions(
        new URL('../src/lib/components/PhoneHandoffModal.svelte', import.meta.url),
        ['load', 'createCode', 'startPairing', 'decide'],
        {
          next: 'agents/s1',
          status: null,
          loading: true,
          loadError: '',
          deviceCount: 0,
          via: 'tailscale',
          mode: 'pair',
          pairing: null,
          view: null,
          creating: false,
          createError: '',
          deciding: false,
          ApiError: FakeApiError,
          phoneApi,
          loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
          toasts: {
            success: (a: string, b?: string) => void toastsLog.push(['success', a, b]),
            error: (a: string, b?: string) => void toastsLog.push(['error', a, b]),
          },
          onpaired: () => { pairedCallbacks++; },
          ...over,
        },
      );
      return { ctx, toastsLog, pairedCallbacks: () => pairedCallbacks };
    }

    // 1. Zero paired devices -> switches to 'pair' mode and creates pairing code (never shows continue QR).
    let createdCount = 0;
    const zero = modalFixture({
      status: async () => ({ installed: true, logged_in: true, serving: { url: 'https://mac.ts.net', https: true, port: 7700 } }),
      devices: async () => [],
      createPairing: async (next: string | null) => {
        createdCount++;
        return { id: 'p1', code: CODE, url: `https://mac.ts.net/#/pair/${CODE}/${next}`, expires_at: '2026-09-24T12:00:00Z' };
      },
    });
    await zero.ctx.load();
    await new Promise((r) => setImmediate(r));
    assert.equal(zero.ctx.loading, false);
    assert.equal(zero.ctx.deviceCount, 0);
    assert.equal(zero.ctx.mode, 'pair');
    assert.equal(createdCount, 1);
    assert.equal(zero.ctx.pairing?.id, 'p1');

    // 2. Existing paired device -> selects 'continue' deep-link mode without creating a new pairing code.
    let continueCreated = 0;
    const hasDevice = modalFixture({
      status: async () => ({ installed: true, logged_in: true, serving: { url: 'https://mac.ts.net', https: true, port: 7700 } }),
      devices: async () => [makeDevice()],
      createPairing: async () => { continueCreated++; return {}; },
    });
    await hasDevice.ctx.load();
    assert.equal(hasDevice.ctx.mode, 'continue');
    assert.equal(hasDevice.ctx.deviceCount, 1);
    assert.equal(continueCreated, 0);

    // 3. devices() fails (offline/500) -> gracefully degrades to pair mode + createCode without throwing.
    let fallbackCreated = 0;
    const devicesFail = modalFixture({
      status: async () => ({ installed: true, logged_in: true, serving: { url: 'https://mac.ts.net', https: true, port: 7700 } }),
      devices: async () => { throw new Error('devices unreachable'); },
      createPairing: async () => { fallbackCreated++; return { id: 'p2', code: CODE, url: 'https://mac.ts.net/#/pair/' + CODE, expires_at: '2026-09-24T12:00:00Z' }; },
    });
    await devicesFail.ctx.load();
    await new Promise((r) => setImmediate(r));
    assert.equal(devicesFail.ctx.deviceCount, 0);
    assert.equal(devicesFail.ctx.mode, 'pair');
    assert.equal(fallbackCreated, 1);

    // 4. Phone access off (serving: null) -> skips devices() and createPairing().
    let offCalls = 0;
    const off = modalFixture({
      status: async () => ({ installed: false, logged_in: false, serving: null }),
      devices: async () => { offCalls++; return []; },
      createPairing: async () => { offCalls++; return {}; },
    });
    await off.ctx.load();
    assert.equal(offCalls, 0);
    assert.equal(off.ctx.loadError, '');

    // 4b. No Tailscale, but the Cloudflare tunnel is on -> the code opens the tunnel's address.
    const ways: unknown[] = [];
    const tunnel = modalFixture({
      status: async () => ({ installed: false, logged_in: false, serving: null, tunnel_url: 'https://otto.example.com' }),
      devices: async () => [],
      createPairing: async (_next: unknown, via: unknown) => { ways.push(via); return { id: 'p3', code: CODE, url: 'https://otto.example.com/#/pair/' + CODE, expires_at: '' }; },
    });
    await tunnel.ctx.load();
    await new Promise((r) => setImmediate(r));
    assert.deepEqual(ways, ['tunnel']);

    // 5. Status offline/unreachable -> sets loadError, stops loading.
    const offline = modalFixture({
      status: async () => { throw new Error('connection refused'); },
    });
    await offline.ctx.load();
    assert.equal(offline.ctx.loading, false);
    assert.equal(offline.ctx.loadError, 'connection refused');

    // 6. createCode() 409 Conflict -> actionable recovery copy, pairing stays null.
    const conflict = modalFixture({
      createPairing: async () => { throw new FakeApiError(409, 'not serving'); },
    });
    await conflict.ctx.createCode();
    assert.equal(conflict.ctx.pairing, null);
    assert.equal(conflict.ctx.createError, 'Phone access is off — turn it on in Settings → Phone access.');

    // 7. decide(true) fails (expired/revoked) -> error toast only, never claims paired or calls onpaired.
    const badApprove = modalFixture(
      { approve: async () => { throw new FakeApiError(410, 'pairing expired'); } },
      { pairing: { id: 'p-exp', code: CODE, url: '', expires_at: '' } },
    );
    await badApprove.ctx.decide(true);
    assert.equal(badApprove.pairedCallbacks(), 0);
    assert.equal(badApprove.ctx.deciding, false);
    assert.deepEqual(badApprove.toastsLog, [['error', 'Couldn’t approve the phone', 'pairing expired']]);
  });

  test('PhoneAccess handles empty list, missing/404 device revocation, failed revokeAll/unpairSelf, rename bounds, and paired-phone guard', async () => {
    function phoneAccessFixture(phoneApi: Record<string, (...args: any[]) => Promise<unknown>>, over: Record<string, unknown> = {}) {
      const toastsLog: Array<[string, string, string?]> = [];
      let tokenSet: string | null | undefined = undefined;
      let reloads = 0;
      const ctx = componentFunctions(
        new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
        ['load', 'loadDevices', 'mark', 'rename', 'revoke', 'revokeAll', 'unpairSelf'],
        {
          status: null,
          loading: true,
          loadError: '',
          devices: [] as PhoneDevice[],
          devicesError: '',
          devicesLoading: true,
          busy: new Set<string>(),
          phoneDevice: { isPairedPhone: false, ensure: async () => {} },
          phoneApi,
          confirmer: {
            ask: async () => true,
            promptText: async () => null,
          },
          toasts: {
            success: (a: string, b?: string) => void toastsLog.push(['success', a, b]),
            error: (a: string, b?: string) => void toastsLog.push(['error', a, b]),
          },
          loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
          plural: (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`,
          setToken: (t: string | null) => { tokenSet = t; },
          location: { reload: () => { reloads++; } },
          ...over,
        },
      );
      return { ctx, toastsLog, tokenSet: () => tokenSet, reloads: () => reloads };
    }

    // 1. Zero paired phones loads cleanly; partial devices failure still keeps status loaded.
    const partial = phoneAccessFixture({
      status: async () => ({ installed: true, logged_in: true, serving: null, devices: [] }),
      devices: async () => { throw new Error('devices 503'); },
    });
    await partial.ctx.load();
    assert.equal(partial.ctx.loading, false);
    assert.equal(partial.ctx.loadError, '');
    assert.ok(partial.ctx.status);
    assert.equal(partial.ctx.devicesLoading, false);
    assert.equal(partial.ctx.devicesError, 'devices 503');
    assert.deepEqual(partial.ctx.devices, []);

    // 2. Revoking one device drops ONLY it and keeps unrelated paired phone; missing/404 failure never claims revoked.
    const missingDev = makeDevice({ id: 'dev-missing', name: 'Missing phone' });
    const officeDev = makeDevice({ id: 'dev-office', name: 'Office phone' });
    let failRevoke = true;
    const rev = phoneAccessFixture(
      {
        revoke: async () => {
          if (failRevoke) throw new FakeApiError(404, 'device not found');
        },
      },
      { devices: [missingDev, officeDev] },
    );
    await rev.ctx.revoke(missingDev);
    assert.equal(rev.ctx.busy.has('dev-missing'), false, 'busy cleared after error');
    assert.equal(rev.ctx.devices.length, 2, 'failed 404 revoke leaves list unchanged (no false success)');
    assert.deepEqual(rev.toastsLog, [['error', 'Couldn’t revoke the phone', 'device not found']]);

    failRevoke = false;
    await rev.ctx.revoke(missingDev);
    assert.deepEqual(rev.ctx.devices.map((d: PhoneDevice) => d.id), ['dev-office']);
    assert.deepEqual(rev.toastsLog[1], ['success', 'Phone revoked', 'Missing phone']);

    // 3. Failed revokeAll keeps devices and surfaces error (no misleading "Phones revoked").
    const revAll = phoneAccessFixture(
      { revokeAll: async () => { throw new Error('daemon offline'); } },
      { devices: [missingDev, officeDev] },
    );
    await revAll.ctx.revokeAll();
    assert.equal(revAll.ctx.devices.length, 2);
    assert.deepEqual(revAll.toastsLog, [['error', 'Couldn’t revoke the phones', 'daemon offline']]);

    // 4. Failed unpairSelf (already revoked 401 / offline) does not clear token or reload; success does.
    let failUnpair = true;
    const unpair = phoneAccessFixture({
      unpairSelf: async () => { if (failUnpair) throw new FakeApiError(401, 'revoked'); },
    });
    await unpair.ctx.unpairSelf();
    assert.equal(unpair.tokenSet(), undefined);
    assert.equal(unpair.reloads(), 0);
    assert.deepEqual(unpair.toastsLog, [['error', 'Couldn’t unpair this phone', 'revoked']]);

    failUnpair = false;
    await unpair.ctx.unpairSelf();
    assert.equal(unpair.tokenSet(), null);
    assert.equal(unpair.reloads(), 1);

    // 5. Rename ignores blank/unchanged names and trims/clamps to 80 chars.
    let renamedTo: string | null = null;
    const ren = phoneAccessFixture(
      {
        rename: async (id: string, name: string) => {
          renamedTo = name;
          return makeDevice({ id, name });
        },
      },
      {
        devices: [officeDev],
        confirmer: { ask: async () => true, promptText: async () => '   ' },
      },
    );
    await ren.ctx.rename(officeDev);
    assert.equal(renamedTo, null, 'whitespace-only name is ignored');
    ren.ctx.confirmer.promptText = async () => '  ' + 'X'.repeat(120) + '  ';
    await ren.ctx.rename(officeDev);
    assert.equal(renamedTo, 'X'.repeat(80));
    assert.equal(ren.ctx.devices[0].name, 'X'.repeat(80));

    // 6. Paired phone short-circuits owner-only status() and devices() endpoints.
    let ownerCalls = 0;
    const paired = phoneAccessFixture(
      {
        status: async () => { ownerCalls++; return {}; },
        devices: async () => { ownerCalls++; return []; },
      },
      { phoneDevice: { isPairedPhone: true, ensure: async () => {} } },
    );
    await paired.ctx.load();
    assert.equal(ownerCalls, 0);
    assert.equal(paired.ctx.loading, false);
    assert.equal(paired.ctx.devicesLoading, false);
  });

  test('PairPage handles missing/revoked/expired codes, offline errors, off-tailnet 403, 429 throttle, and malformed approved response without token', async () => {
    function pairFixture(phoneApi: Record<string, (...args: any[]) => Promise<unknown>>, over: Record<string, unknown> = {}) {
      const persisted: unknown[] = [];
      let clearedNonce = 0;
      let savedToken: string | null = null;
      let reloads = 0;
      let scheduled = 0;
      const ctx = componentFunctions(
        new URL('../src/modules/phone/PairPage.svelte', import.meta.url),
        ['claim', 'poll'],
        {
          pairState: { code: CODE, next: 'threads/T1' },
          phase: 'claiming',
          errorText: '',
          reconnecting: false,
          stopped: false,
          pollInFlight: false,
          pollAgain: false,
          pollAbort: null,
          deadlinePolled: false,
          pollFailures: 0,
          flowGen: 0,
          pollGen: 0,
          activeCode: CODE,
          claimNonce: '',
          POLL_TIMEOUT_MS: 1000,
          AbortController,
          ApiError: FakeApiError,
          phoneApi,
          validNext,
          claimNonceFor: () => 'nonce-0123456789abcdef',
          clearClaimNonce: () => { clearedNonce++; },
          loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
          setToken: (t: string) => { savedToken = t; },
          history: { replaceState() {} },
          location: { reload: () => { reloads++; } },
          clearPollTimer: () => {},
          schedulePoll: () => { scheduled++; },
          persist: (next: unknown) => { persisted.push(next); ctx.pairState = next; },
          ...over,
        },
      );
      return {
        ctx,
        persisted,
        clearedNonce: () => clearedNonce,
        savedToken: () => savedToken,
        reloads: () => reloads,
        scheduled: () => scheduled,
      };
    }

    // 1. Missing pairState or missing code -> 'invalid' with zero network calls.
    let claimCalls = 0;
    const missing = pairFixture(
      { claim: async () => { claimCalls++; return {}; } },
      { pairState: null },
    );
    await missing.ctx.claim();
    assert.equal(missing.ctx.phase, 'invalid');
    assert.equal(claimCalls, 0);

    // 2. Revoked / expired / already-used code (404 / 409 / 410) -> clears code & nonce, phase 'invalid'.
    for (const status of [404, 409, 410]) {
      const dead = pairFixture({ claim: async () => { throw new FakeApiError(status, 'gone'); } });
      await dead.ctx.claim();
      assert.equal(dead.ctx.phase, 'invalid', `status ${status} -> invalid`);
      assert.equal(dead.ctx.pairState, null);
      assert.equal(dead.clearedNonce(), 1);
    }

    // 3. Transient network error / 403 off-tailnet / 429 throttled preserves one-time code for Try again.
    const offline = pairFixture({ claim: async () => { throw new Error('Mac unreachable'); } });
    await offline.ctx.claim();
    assert.equal(offline.ctx.phase, 'error');
    assert.equal(offline.ctx.errorText, 'Mac unreachable');
    assert.equal(offline.ctx.pairState?.code, CODE, 'code preserved for retry');

    const offTailnet = pairFixture({ claim: async () => { throw new FakeApiError(403, 'not tailnet'); } });
    await offTailnet.ctx.claim();
    assert.equal(offTailnet.ctx.phase, 'not-tailnet');
    assert.equal(offTailnet.ctx.pairState?.code, CODE);

    const throttled = pairFixture({ claim: async () => { throw new FakeApiError(429, 'wait 30 seconds'); } });
    await throttled.ctx.claim();
    assert.equal(throttled.ctx.phase, 'throttled');
    assert.equal(throttled.ctx.errorText, 'wait 30 seconds');
    assert.equal(throttled.ctx.pairState?.code, CODE);

    // 4. poll() receiving 404/410 (missing/gone pairing) or denied/expired clears state and never sets token.
    for (const status of [404, 410]) {
      const gone = pairFixture(
        { poll: async () => { throw new FakeApiError(status, 'not found'); } },
        { phase: 'waiting', pairState: { code: null, next: null, pairingId: 'p1', pollSecret: 'sec' } },
      );
      await gone.ctx.poll({ force: true });
      assert.equal(gone.ctx.phase, 'expired');
      assert.equal(gone.ctx.pairState, null);
      assert.equal(gone.savedToken(), null);
    }

    const denied = pairFixture(
      { poll: async () => ({ status: 'denied' }) },
      { phase: 'waiting', pairState: { code: null, next: null, pairingId: 'p1', pollSecret: 'sec' } },
    );
    await denied.ctx.poll({ force: true });
    assert.equal(denied.ctx.phase, 'denied');
    assert.equal(denied.ctx.pairState, null);
    assert.equal(denied.savedToken(), null);

    // 5. Malformed `approved` reply missing `token` must NOT sign in or claim approved.
    const malformedApproved = pairFixture(
      { poll: async () => ({ status: 'approved' }) },
      { phase: 'waiting', pairState: { code: null, next: 'threads/T1', pairingId: 'p1', pollSecret: 'sec' } },
    );
    await malformedApproved.ctx.poll({ force: true });
    assert.equal(malformedApproved.ctx.phase, 'waiting');
    assert.equal(malformedApproved.savedToken(), null);
    assert.equal(malformedApproved.reloads(), 0);
    assert.equal(malformedApproved.scheduled(), 1);

    // 6. Scanning a fresh replacement QR code aborts any stale in-flight poll and restarts claim().
    const replacementCode = 'b'.repeat(43);
    const oldAbort = new AbortController();
    let replacementClaimed = 0;
    const replaceCtx = componentFunctions(
      new URL('../src/modules/phone/PairPage.svelte', import.meta.url),
      ['checkReplacementCode'],
      {
        flowGen: 1,
        pollGen: 1,
        pollAbort: oldAbort,
        pollInFlight: true,
        pollAgain: true,
        pollFailures: 3,
        deadlinePolled: true,
        reconnecting: true,
        activeCode: CODE,
        claimNonce: 'old-nonce',
        pairState: { code: null, next: null, pairingId: 'old-p', pollSecret: 'old-s' },
        loadPairState: () => ({ code: replacementCode, next: 'agents/s2' }),
        clearPollTimer: () => {},
        claim: () => { replacementClaimed++; },
      },
    );
    replaceCtx.checkReplacementCode();
    assert.equal(oldAbort.signal.aborted, true, 'stale in-flight poll aborted');
    assert.equal(replaceCtx.activeCode, replacementCode);
    assert.equal(replaceCtx.pollInFlight, false);
    assert.equal(replaceCtx.reconnecting, false);
    assert.equal(replaceCtx.pollFailures, 0);
    assert.equal(replacementClaimed, 1);
  });

  test('phonePair and claimNonce sanitize corrupt/malformed metadata and survive blocked Web Storage', () => {
    const st = fakeStorage();
    resetPairMemory();

    // Corrupt JSON and non-object values return null without throwing.
    for (const bad of ['{broken', 'null', '"string"', '123']) {
      st.setItem('otto_pair', bad);
      resetPairMemory();
      assert.equal(loadPairState(st), null, `bad=${bad}`);
    }

    // Wrong-typed fields are sanitized safely.
    st.setItem(
      'otto_pair',
      JSON.stringify({
        code: 12345,
        next: ['settings/users'],
        pairingId: 99,
        pollSecret: null,
        confirmCode: { a: 1 },
        expiresAt: false,
      }),
    );
    resetPairMemory();
    assert.deepEqual(loadPairState(st), {
      code: null,
      next: null,
      pairingId: undefined,
      pollSecret: undefined,
      confirmCode: undefined,
      expiresAt: undefined,
    });

    // Storage throwing SecurityError/QuotaExceededError degrades via memory without throwing.
    const blocked = throwingStorage();
    resetPairMemory();
    savePairState({ code: CODE, next: 'agents/s1' }, blocked);
    assert.equal(loadPairState(blocked)?.code, CODE, 'in-memory copy survives blocked setItem');
    resetPairMemory();
    assert.equal(loadPairState(blocked), null, 'blocked getItem returns null cleanly');

    // claimNonce ignores corrupt JSON and too-short stored nonces, and survives blocked storage.
    st.setItem('otto_pair_nonce', '{corrupt');
    const fresh1 = claimNonceFor(CODE, st, () => 'fresh-nonce-00000001');
    assert.equal(fresh1, 'fresh-nonce-00000001');

    st.setItem('otto_pair_nonce', JSON.stringify({ code: CODE, nonce: 'too-short' }));
    const fresh2 = claimNonceFor(CODE, st, () => 'fresh-nonce-00000002');
    assert.equal(fresh2, 'fresh-nonce-00000002');

    assert.equal(claimNonceFor(CODE, blocked, () => 'fresh-nonce-00000003'), 'fresh-nonce-00000003');
    assert.doesNotThrow(() => clearClaimNonce(blocked));

    // Helper boundary checks: secondsLeft, parsePairRoute, pairUrl, continueUrl.
    assert.equal(secondsLeft(undefined, Date.now()), 0);
    assert.equal(secondsLeft('', Date.now()), 0);
    assert.equal(secondsLeft('invalid-date', Date.now()), 0);
    assert.equal(parsePairRoute(['pair', 'short-code']), null);
    assert.equal(continueUrl('https://mac.ts.net/', 'settings/phone-access'), null);
    assert.equal(pairUrl('https://mac.ts.net///', CODE, 'settings/users'), `https://mac.ts.net/#/pair/${CODE}`);
  });
});
