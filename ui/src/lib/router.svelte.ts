import { beginNavigation, finishNavigationPaint } from './telemetry';
import { safeJsonParse } from './safeJson';
// Tiny hash router. Routes look like "#/agents", "#/git/<repoId>/pr/42",
// "#/settings/appearance". No SvelteKit — App.svelte switches on `router.module`.
//
// Keeps a browser-style navigation stack so back/forward (buttons + ⌘⇧←/→)
// can return to previously-viewed pages.

import { SvelteMap } from 'svelte/reactivity';
import { dropShareToken, storeShareToken, storedShareToken } from './shareTokenStore';
import { winKey } from './win';
import { lsGet, lsSet } from './storage';
import { isEmbedded, isNativePane, nativePaneContext, paneModule } from './desktop';
import { captureRoomInvite } from './rooms/invites';
import { parsePairRoute, savePairState } from './phonePair';
import { activeNavId, moduleHome } from './sidebar';
import { ephemeralHash as ephemeralRoute, knownHash, knownRoute, parseResumePoints, renamedRoute } from './routeKeys';

/** Static allowlist of non-ID subtabs per module for sanitized `otto.route` telemetry. */
const KNOWN_SUBTABS: Readonly<Record<string, ReadonlySet<string>>> = {
  settings: new Set([
    'appearance', 'session-names', 'notifications', 'snipping', 'clipboard', 'keep-awake',
    'threads', 'browser', 'tokens', 'git-accounts', 'jira', 'channels', 'mcp-servers',
    'language-servers', 'phone-access', 'sharing', 'providers', 'context-soul',
    'self-improvement', 'insights', 'skills', 'skill-eval', 'context-library', 'daemon',
    'updates', 'plugins', 'trust-safety', 'logs', 'backup', 'users', 'access-groups', 'sessions',
  ]),
  usage: new Set(['overview', 'report', 'otto']),
  insights: new Set(['reports', 'health']),
  mcp: new Set(['otto', 'profiles', 'servers', 'activity']),
  'skills-eval': new Set(['skills', 'review', 'evaluator', 'bundled']),
  'scheduled-tasks': new Set(['agents', 'rooms']),
  'personal-agents': new Set(['rooms']),
  product: new Set(['design']),
  design: new Set(['create', 'brand']),
  rooms: new Set(['recaps']),
};

/** Static sanitized route template (`/${module}` or `/${module}/${knownSubtab}`); never dynamic IDs. */
function telemetryRoute(parts: readonly string[]): string {
  const rawMod = (parts[0] ?? 'agents').split('?')[0] || 'agents';
  const mod = knownRoute(rawMod) && /^[a-z][a-z0-9_-]{0,23}$/.test(rawMod) ? rawMod : 'other';
  const rawSub = parts[1]?.split('?')[0];
  if (rawSub && KNOWN_SUBTABS[mod]?.has(rawSub)) return `/${mod}/${rawSub}`;
  return `/${mod}`;
}

// ---------------------------------------------------------------------------
// Share-token in-memory store (Task 3.1)
// ---------------------------------------------------------------------------
// When a visitor arrives at `#/s/<sessionId>/<token>` the raw token is
// captured here (keyed by sessionId), then IMMEDIATELY stripped from the
// visible URL + history via `history.replaceState`. This ensures the token
// never persists in browser history, logs, or the address bar.
// The token is intentionally NOT stored in localStorage (would clobber a real
// owner login under the 'otto_token' key and survive the session).
// Replacing a token for the same session must refresh the guest's role too.
// It IS mirrored into tab-scoped sessionStorage (shareTokenStore.ts) so a
// reload of the guest page keeps access.
const _shareTokens = new SvelteMap<string, string>();

// Per-window last-route persistence (multi-window restore). Desktop-app only:
// a fresh Tauri window loads with an empty hash, so restoring the saved route
// reopens the exact view the window showed before relaunch. Plain-browser
// behavior is untouched (deep links / reloads already carry a hash; a fresh
// web load should keep landing on the default view).
const LS_LAST_ROUTE = 'otto_last_route';
// The side-by-side pane (an iframe of the main window) never reads or writes
// the window's last route: its own route lives in the host's side-pane state.
const IS_TAURI = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window && !isEmbedded;

/** Returns the hash restored from the saved last route, or null. */
function restoreLastRoute(): string | null {
  if (!IS_TAURI) return null;
  // A freshly-minted window may carry an injected initial route (e.g. the snip
  // editor window: windows.rs adds `window.__OTTO_ROUTE__='snip/<id>'` to the
  // init script). Consume-once — delete before applying — so a later hard
  // reload of the window falls back to the normal per-window restore below.
  const injected = (window as { __OTTO_ROUTE__?: unknown }).__OTTO_ROUTE__;
  delete (window as { __OTTO_ROUTE__?: unknown }).__OTTO_ROUTE__;
  if (typeof injected === 'string' && /^[A-Za-z0-9/_-]+$/.test(injected)) {
    history.replaceState(null, '', '#/' + injected);
    return null;
  }
  const h = window.location.hash;
  if (h !== '' && h !== '#/' && h !== '#') return null; // explicit route wins
  const saved = lsGet(winKey(LS_LAST_ROUTE));
  // Never restore into a share route (`#/s/…` is one-time-view by design).
  if (saved && saved.startsWith('#/') && !ephemeralRoute(saved) && knownHash(saved)) {
    history.replaceState(null, '', saved);
    return saved;
  }
  return null;
}

function persistLastRoute(hash: string): void {
  if (!IS_TAURI) return;
  // Ephemeral room/share views are never sticky, nor is a route no page answers.
  if (ephemeralRoute(hash) || !knownHash(hash)) return;
  lsSet(winKey(LS_LAST_ROUTE), hash);
}

// Per-window "resume module" memory: the last route seen under each sidebar
// module (keyed by its nav id, so database/brokers land under connections), so
// clicking a module in the sidebar / bottom nav / ⌘K returns to where the
// person left it instead of the module's bare root. localStorage per window
// (winKey) like the last route, so it survives a relaunch — and per WORKSPACE
// (`setResumeScope`), so a module never resumes onto another workspace's
// repo, story or session. The embedded side pane keeps it in memory.
const LS_LAST_BY_MODULE = 'otto_last_by_module';
const MAX_STACK = 200;

/** The sidebar nav id a hash belongs to (see `activeNavId`). */
export function navIdForHash(hash: string): string {
  const raw = hash.replace(/^#\/?/, '');
  return activeNavId(raw === '' ? [] : raw.split('/').map(safeDecode));
}

function loadLastByModule(scope: string): Map<string, string> {
  if (typeof window === 'undefined' || isEmbedded || paneModule) return new Map();
  return parseResumePoints(lsGet(winKey(LS_LAST_BY_MODULE)), scope);
}

/** Retrieve the in-memory share token captured for a given session.
 *  Returns null if the URL didn't carry one or the token has been consumed. */
export function getShareToken(sessionId: string): string | null {
  const t = _shareTokens.get(sessionId);
  if (t) return t;
  // A reload: the URL no longer carries the token, but this tab kept it.
  return storedShareToken(sessionId);
}

/** The link is dead (revoked / expired): forget the tab's stored copy so a
 *  reload doesn't keep presenting it. The in-memory token stays for this view. */
export function forgetStoredShareToken(sessionId: string): void {
  dropShareToken(sessionId);
}

/** decodeURIComponent that never throws: a malformed `%` escape in a pasted
 *  or restored hash (`#/vault/100%`) threw from the Router constructor and
 *  blanked the app at boot. Undecodable segments are kept verbatim. */
function safeDecode(seg: string): string {
  try {
    return decodeURIComponent(seg);
  } catch {
    return seg;
  }
}

/**
 * A split-view partner that owns some routes: the side-by-side pane (see
 * stores/sidePane.svelte.ts) owns its module in the main window, and the main
 * pane owns its module inside the side pane. A navigation to a route the
 * delegate `claims` is handed to it (`deliver`) instead of replacing this
 * pane's page, so one module is never open in both panes. Routes are passed
 * without the leading `#/`.
 */
export interface RouteDelegate {
  claims(route: string): boolean;
  deliver(route: string): void;
}

/**
 * A leave-guard (see {@link Router.guard}): asked before this pane navigates
 * away. `to` is the target route without the leading `#/`. Return false (or
 * resolve false) to keep the current route — e.g. after the person declines a
 * "Discard unsaved changes?" confirm.
 */
export type LeaveGuard = (to: string) => boolean | Promise<boolean>;

/**
 * The shell's "is this route's page ready?" hook (see {@link Router.setPrepare}):
 * null when the route can render now, else a promise (never rejecting) the
 * router waits on before `parts` moves to it.
 */
export type RoutePrepare = (parts: readonly string[]) => Promise<void> | null;

class Router {
  /** path segments after '#/', e.g. ['git', '01H...', 'pr', '7'] */
  parts: string[] = $state([]);
  /** The route the router is holding for while its page chunk loads (see
   *  {@link setPrepare}), else null. The sidebar shows it as pending after a
   *  short delay (perf F7) — on a slow link a tap otherwise did nothing
   *  visible until the chunk arrived. */
  pendingTarget: string[] | null = $state.raw(null);

  /** navigation history of hashes; `index` points at the current entry. */
  private stack: string[] = $state([]);
  private index = $state(-1);
  /** set while doing an internal back/forward so onHashChange doesn't push. */
  private navigating = false;
  private backAfterPush: string | null = null;
  /** True while physical browser history entries match `this.stack` 1:1.
   *  Cleared when a declined/diverted direct hash push leaves an extra physical
   *  entry so `back()`/`forward()` fall back to `replaceState` instead of
   *  traversing across duplicate hashes. */
  private aligned = true;
  private delegate: RouteDelegate | null = null;
  /** Registered leave-guards ({@link guard}). Plain field — not reactive. */
  private guards = new Set<LeaveGuard>();
  /** A hash whose guards already passed, so the hashchange it fires must not
   *  ask again. */
  private approved: string | null = null;
  /** Bumped per guarded navigation: an older one resolving late is dropped. */
  private guardSeq = 0;
  /** See {@link setPrepare}. Plain fields — not reactive. */
  private prepare: RoutePrepare | null = null;
  /** Bumped per route commit: a slower page load finishing after a newer
   *  navigation must not switch back to its (stale) route. */
  private commitSeq = 0;
  /** Last route per sidebar module — see {@link openModule}. Plain fields. */
  private resumeScope = '';
  /** False until the first {@link setResumeScope}: nothing is persisted
   *  before the window knows which workspace its points belong to. */
  private resumeScoped = false;
  private lastByModule = loadLastByModule('');
  /** In-memory cache of the persisted `otto_last_by_module` map (avoids sync
   *  JSON.parse + JSON.stringify on every navigation). */
  private lastByModuleCache: Record<string, unknown> | null = null;
  private lastByModuleFlushPending = false;
  /** The hash on screen when it came from memory (see {@link remembered}). */
  private resumed: string | null = null;

  canBack = $derived(this.index > 0);
  canForward = $derived(this.index < this.stack.length - 1);

  constructor() {
    if (typeof window !== 'undefined') {
      this.resumed = restoreLastRoute();
      this.parse();
      this.stack = [this.currentHash()];
      this.index = 0;
      this.stamp();
      persistLastRoute(this.currentHash());
      this.rememberModule();
      window.addEventListener('hashchange', () => this.onHashChange());
      (window as Window & { __ottoCanLeave?: (to?: string | null) => boolean | Promise<boolean> }).__ottoCanLeave = (
        to = null,
      ) => this.canLeave(to);
      if (isNativePane && nativePaneContext) {
        const { host } = nativePaneContext;
        void Promise.all([
          import('@tauri-apps/api/webview'),
          import('@tauri-apps/api/event'),
        ]).then(async ([{ getCurrentWebview }, { emitTo }]) => {
          const view = getCurrentWebview();
          const child = view.label;
          await view.listen<{ id?: string; to?: string | null }>('otto://pane-can-leave-req', async (e) => {
            const req = e.payload;
            if (!req || typeof req.id !== 'string') return;
            try {
              await emitTo({ kind: 'Webview', label: host }, 'otto://pane-can-leave-ack', {
                id: req.id,
                child,
              });
            } catch {
              /* host gone */
            }
            const to = typeof req.to === 'string' ? req.to : null;
            let allowed = false;
            try {
              allowed = Boolean(await this.canLeave(to));
            } catch {
              allowed = false;
            }
            try {
              await emitTo({ kind: 'Webview', label: host }, 'otto://pane-can-leave-res', {
                id: req.id,
                child,
                allowed,
              });
            } catch {
              /* host gone */
            }
          });
        }).catch(() => {});
      }
    }
  }

  /**
   * Install (or clear) the shell's page-readiness hook. Each page is its own
   * chunk (shell/pages.svelte.ts); while the next page's chunk loads, `parts` — and so
   * every reader: the shell's page switch, the tab bar, the old page's own
   * effects — stays on the CURRENT route, so the current page keeps painting
   * (no blank frame, no spinner) and never sees a route that isn't its own.
   * The hash, the history stack and the persisted last route move at once.
   */
  setPrepare(fn: RoutePrepare | null): void {
    this.prepare = fn;
  }

  /** Read the hash and make it the current route (once its page is ready). */
  private parse(): void {
    if (this.resumed !== this.currentHash()) this.resumed = null;
    const next = this.read();
    const seq = ++this.commitSeq;
    const mod = (next[0] ?? 'agents').split('?')[0] || 'agents';
    const route = telemetryRoute(next);
    const finish = beginNavigation(mod, route);
    const painted = (): void => finishNavigationPaint(mod, finish, route);
    const wait = this.prepare?.(next) ?? null;
    if (!wait) {
      this.parts = next;
      if (this.pendingTarget) this.pendingTarget = null;
      painted();
      return;
    }
    this.pendingTarget = next;
    void wait.then(() => {
      if (seq !== this.commitSeq) { finish('canceled'); return; }
      this.parts = next;
      this.pendingTarget = null;
      painted();
    }, () => finish('error'));
  }

  /** The hash as route segments (and the share/room-invite token capture). */
  private read(): string[] {
    let raw = window.location.hash.replace(/^#\/?/, '');
    // Pin the initial URL too, before handling special invitation routes.
    if (paneModule && raw.split('/')[0] !== paneModule) {
      raw = paneModule;
      history.replaceState(null, '', '#/' + raw);
    }
    // A renamed module's old route (`#/jenkins` → `#/ci`) lands on its page.
    const renamed = renamedRoute(raw);
    if (renamed !== null) {
      raw = renamed;
      history.replaceState(null, '', '#/' + raw);
    }
    let parts = raw === '' ? [] : raw.split('/').map(safeDecode);

    // `#/room/<id>/<invite>[/<sha256>]` — the optional pinned-certificate
    // segment is for the joining Otto APP; a browser validates TLS itself.
    if (parts[0] === 'room' && (parts.length === 3 || (parts.length === 4 && /^[0-9a-fA-F]{64}$/.test(parts[3])))) {
      const [, roomId, invite] = parts;
      if (/^[A-Za-z0-9_-]+$/.test(roomId) && /^[A-Za-z0-9_-]+$/.test(invite)) {
        captureRoomInvite(roomId, invite);
        history.replaceState(null, '', `#/room/${encodeURIComponent(roomId)}`);
        parts = ['room', roomId];
      }
    }

    // Phone pairing `#/pair/<code>[/<next…>]`: keep the one-time code (and
    // the validated landing route) tab-scoped, then strip both from the URL
    // and history like a share token. A malformed code leaves `#/pair`, whose
    // page explains that the QR must be scanned again.
    if (parts[0] === 'pair' && parts.length >= 2) {
      const pair = parsePairRoute(parts);
      if (pair) savePairState({ code: pair.code, next: pair.next });
      history.replaceState(null, '', '#/pair');
      parts = ['pair'];
    }

    // Task 3.1: share route `#/s/<sessionId>/<token>` — capture the token
    // into _shareTokens then strip it from the visible URL + history so it
    // never lingers in the address bar, referrer headers, or browser history.
    if (parts[0] === 's' && parts.length >= 3) {
      const sessionId = parts[1];
      const token = parts[2];
      if (sessionId && token) {
        _shareTokens.set(sessionId, token);
        storeShareToken(sessionId, token);
        // Remove the token segment from the URL immediately (replaceState so
        // it doesn't create a new history entry — the token is one-time-view).
        const cleanHash = `#/s/${encodeURIComponent(sessionId)}`;
        history.replaceState(null, '', cleanHash);
        // Re-parse the now-clean URL so parts reflects the stripped form.
        const cleanRaw = cleanHash.replace(/^#\/?/, '');
        parts = cleanRaw.split('/').map(safeDecode);
      }
    }
    return parts;
  }

  private currentHash(): string {
    return window.location.hash || '#/';
  }

  /** Install (or clear) the split-view partner — see {@link RouteDelegate}. */
  setDelegate(d: RouteDelegate | null): void {
    this.delegate = d;
  }

  private claimed(hash: string): boolean {
    return !!this.delegate && this.delegate.claims(hash.replace(/^#\/?/, ''));
  }

  /** Hand `hash` to the delegate when it claims it; true = handled there. */
  private divert(hash: string): boolean {
    // This also covers direct links, browser history and paste into the hash.
    if (paneModule && hash.replace(/^#\/?/, '').split('/')[0] !== paneModule) return true;
    if (!this.claimed(hash)) return false;
    this.delegate!.deliver(hash.replace(/^#\/?/, ''));
    return true;
  }

  /**
   * Register a leave-guard; returns its unregister function (hand it straight
   * back as an `$effect` cleanup). `go()`, `back()`/`forward()`, links and
   * sidebar navigation all await every guard first; one false keeps the route
   * (a link/hash change is reverted to the previous hash). `replace()` — a
   * programmatic canonicalisation, not a person leaving — is never guarded.
   * For the usual unsaved-editor case use `guardUnsaved` (lib/leaveGuard.ts).
   */
  guard(fn: LeaveGuard): () => void {
    this.guards.add(fn);
    return () => {
      this.guards.delete(fn);
    };
  }

  /** Workspace identity changes unmount editors without changing the hash.
   * Ask the same guards with no route destination, so allowlists for routes
   * within an editor cannot bypass this context change. The existing guard
   * generation also fences a competing route or workspace decision.
   * Without guards return synchronously, preserving startup selection timing. */
  mayChangeWorkspace(): boolean | Promise<boolean> {
    if (this.guards.size === 0) { ++this.guardSeq; return true; }
    return this.mayLeave('');
  }

  /** Ask registered leave-guards whether the current page allows leaving for `path`.
   *  Pass `null` / `''` when the document is being disposed (no route destination)
   *  so same-module allowlists never approve disposal. */
  canLeave(path: string | null = null): boolean | Promise<boolean> {
    if (this.guards.size === 0) return true;
    return this.mayLeave(path ? this.toHash(path) : '');
  }

  /** Navigate after the caller has already run {@link canLeave} (avoids double prompts). */
  goApproved(path: string): void {
    const hash = this.toHash(path);
    if (hash === this.currentHash()) return;
    if (this.divert(hash)) return;
    this.setHash(hash);
  }

  /** Whether any leave-guard is currently registered. */
  get hasGuards(): boolean {
    return this.guards.size > 0;
  }

  /** Ask every guard about leaving for `hash`; true = go ahead. A newer guarded
   *  navigation started meanwhile makes this one resolve false. */
  private async mayLeave(hash: string): Promise<boolean> {
    const seq = ++this.guardSeq;
    const to = hash.replace(/^#\/?/, '');
    for (const g of [...this.guards]) {
      let ok = false;
      try {
        ok = await g(to);
      } catch {
        ok = false;
      }
      if (!ok || seq !== this.guardSeq) return false;
    }
    return seq === this.guardSeq;
  }

  /** Set the hash after its guards passed (so onHashChange doesn't re-ask). */
  private setHash(hash: string): void {
    this.approved = hash;
    window.location.hash = hash;
  }

  /** Set while our own `history.go()` undoes a refused native traversal, so
   *  the hashchange it fires is ignored. */
  private undoing: { hash: string; done: () => void } | null = null;

  /** The stack index distinguishes a native traversal from a push on hashchange
   *  so Back and Forward keep the same history as the browser (S13-09). */
  private stamp(): void {
    if (!window.location.hash) return;
    try {
      const prev = (history.state as Record<string, unknown> | null) ?? {};
      history.replaceState({ ...prev, ottoIdx: this.index }, '', window.location.hash);
    } catch {
      /* history unavailable / sandboxed — plain push semantics */
    }
  }

  /** The stack index of the entry a native traversal landed on, or null for
   *  a new navigation (unstamped entry, or one from a previous page life). */
  private traversalIndex(h: string): number | null {
    let i: unknown;
    try {
      i = (history.state as { ottoIdx?: unknown } | null)?.ottoIdx;
    } catch {
      return null;
    }
    return typeof i === 'number' && i !== this.index && this.stack[i] === h ? i : null;
  }

  /** Undo a native traversal the router refused (diverted / a
   *  leave-guard): step the browser back the other way instead of
   *  `replaceState(prev)`, which overwrote the back-target entry and
   *  corrupted browser history. */
  private undoTraversal(target: number): Promise<void> {
    const undone = new Promise<void>(done => { this.undoing = { hash: this.stack[this.index], done }; });
    history.go(this.index - target);
    return undone;
  }

  private onHashChange(): void {
    const back = this.backAfterPush;
    this.backAfterPush = null;
    if (this.undoing) {
      const pending = this.undoing;
      this.undoing = null;
      pending.done();
      if (this.currentHash() === pending.hash) return;
    }
    // A link (`<a href="#/…">`) or a direct hash write bypasses go(): divert a
    // claimed route after the fact and put this pane's hash back, leaving the
    // page, the stack and the persisted route untouched.
    if (!this.navigating) {
      const prev = this.stack[this.index];
      const h = this.currentHash();
      const traversal = prev !== undefined && h !== prev ? this.traversalIndex(h) : null;
      if (prev !== undefined && h !== prev && this.divert(h)) {
        if (traversal !== null) {
          void this.undoTraversal(traversal);
        } else {
          // A direct hash push created an extra physical entry; leave it
          // unstamped and mark history unaligned so Otto Back never traverses
          // onto a duplicate hash with the same stamp.
          this.aligned = false;
          history.replaceState(null, '', prev);
        }
        return;
      }
      // Unapproved navigation (a link, a direct hash write, a native back)
      // while a guard is registered: put the old hash back at once so the
      // page doesn't change, then re-issue the navigation only if every
      // guard agrees.
      if (prev !== undefined && h !== prev && this.guards.size > 0 && this.approved !== h) {
        if (traversal !== null) {
          // history.go is asynchronous. A clean editor's guard may resolve
          // before the undo lands. Replaying then can cancel the undo and
          // leave the browser stuck on the PR instead of the prior story.
          const from = this.index;
          const undone = this.undoTraversal(traversal);
          const allowed = this.mayLeave(h);
          const seq = this.guardSeq;
          void Promise.all([undone, allowed]).then(([, ok]) => {
            if (!ok || this.guardSeq !== seq || this.index !== from || this.currentHash() !== prev) return;
            this.approved = h;
            history.go(traversal - from);
          });
        } else {
          const wasAligned = this.aligned;
          this.aligned = false;
          history.replaceState(null, '', prev);
          void this.mayLeave(h).then((ok) => {
            if (!ok) return;
            if (this.stack[this.index] === prev && this.currentHash() === prev) {
              // Reuse the physical entry pushed by the direct hash write so an
              // approved navigation leaves no duplicate entry behind.
              this.aligned = wasAligned;
              history.replaceState(null, '', h);
              this.approved = null;
              this.parse();
              persistLastRoute(this.currentHash());
              this.rememberModule();
              const nextStack = [...this.stack.slice(0, this.index + 1), this.currentHash()];
              if (nextStack.length > MAX_STACK) nextStack.splice(0, nextStack.length - MAX_STACK);
              this.stack = nextStack;
              this.index = this.stack.length - 1;
              if (this.aligned) this.stamp();
            } else {
              this.setHash(h);
            }
          });
        }
        return;
      }
    }
    this.approved = null;
    this.parse();
    persistLastRoute(this.currentHash());
    this.rememberModule();
    if (this.navigating) {
      this.navigating = false;
      this.stamp();
      return;
    }
    const h = this.currentHash();
    if (this.stack[this.index] === h) return;
    // A native back/forward onto an entry we know: move the pointer, keep
    // the forward history (what the browser itself does).
    const traversal = this.traversalIndex(h);
    if (traversal !== null) {
      this.index = traversal;
      return;
    }
    // A normal navigation: truncate any forward history, push, and bound depth.
    const nextStack = [...this.stack.slice(0, this.index + 1), h];
    if (nextStack.length > MAX_STACK) nextStack.splice(0, nextStack.length - MAX_STACK);
    this.stack = nextStack;
    this.index = this.stack.length - 1;
    this.stamp();
    if (h === back) this.back();
  }

  /** first segment, '' when none */
  get module(): string {
    return this.parts[0] ?? '';
  }

  private toHash(path: string): string {
    return path.startsWith('#') ? path : `#/${path.replace(/^\//, '')}`;
  }

  go(path: string): void {
    void this.goChecked(path);
  }

  /** Await the leave decision before moving focus to a destination tab. */
  async goChecked(path: string): Promise<boolean> {
    const hash = this.toHash(path);
    if (hash === this.currentHash()) return true;
    if (this.divert(hash)) return false;
    if (this.guards.size === 0) {
      window.location.hash = hash;
      return true;
    }
    const ok = await this.mayLeave(hash);
    if (ok) this.setHash(hash);
    return ok;
  }

  replace(path: string): void {
    const hash = this.toHash(path);
    if (hash !== this.currentHash() && this.divert(hash)) return;
    // Stamp in the same write. WebKit limits history updates, and rapid
    // thread switching used to spend two writes per replacement.
    history.replaceState(this.aligned ? { ottoIdx: this.index } : null, '', hash);
    this.parse();
    persistLastRoute(this.currentHash());
    this.rememberModule();
    if (this.index >= 0) this.stack[this.index] = this.currentHash();
    // Parsing an alias or an invitation can rewrite the URL and its state.
    if (this.aligned && this.currentHash() !== hash) this.stamp();
  }

  /** Record the current hash as its module's resume point (never a route no
   *  page answers: an unknown module must not become anyone's resume point). */
  private rememberModule(): void {
    const h = this.currentHash();
    if (ephemeralRoute(h) || !knownHash(h)) return;
    const id = navIdForHash(h);
    if (this.lastByModule.get(id) === h) return;
    this.lastByModule.set(id, h);
    if (isEmbedded || paneModule || !this.resumeScoped) return;
    if (!this.lastByModuleCache) {
      const parsed = safeJsonParse<Record<string, unknown> | null>(lsGet(winKey(LS_LAST_BY_MODULE)), null);
      this.lastByModuleCache = parsed && typeof parsed === 'object' ? parsed : {};
    }
    this.lastByModuleCache[this.resumeScope] = Object.fromEntries(this.lastByModule);
    if (!this.lastByModuleFlushPending) {
      this.lastByModuleFlushPending = true;
      queueMicrotask(() => {
        this.lastByModuleFlushPending = false;
        if (this.lastByModuleCache) {
          lsSet(winKey(LS_LAST_BY_MODULE), JSON.stringify(this.lastByModuleCache));
        }
      });
    }
  }

  /** The workspace the resume points belong to changed (installShell): use
   *  that workspace's own points — another workspace's entity routes never
   *  carry over. At boot the route on screen (restored with the workspace)
   *  is recorded for it; on a switch it is not (it shows the old workspace). */
  setResumeScope(workspaceId: string | null): void {
    const next = workspaceId ?? '';
    if (this.resumeScoped && next === this.resumeScope) return;
    const booting = !this.resumeScoped;
    this.resumeScoped = true;
    this.resumeScope = next;
    this.lastByModule = this.lastByModuleCache
      ? parseResumePoints(JSON.stringify(this.lastByModuleCache), next)
      : loadLastByModule(next);
    if (booting) this.rememberModule();
  }

  /** Sidebar, bottom nav and ⌘K resume the last route of a different module.
   *  Choosing the active module again opens its main page. */
  openModule(id: string): void {
    if (activeNavId(this.parts) === id) {
      this.go(moduleHome(id));
      return;
    }
    const resume = this.lastByModule.get(id);
    this.resumed = resume ?? null;
    // A leave-guard that keeps the page drops the mark: a link followed to that route later is no memory.
    void this.goChecked(resume ?? moduleHome(id)).then((ok) => { if (!ok) this.resumed = null; });
  }

  /** The route on screen came from memory — a module's resume point, the
   *  window's last route at launch — not from a link someone followed. A
   *  page drops such a route quietly when what it names is gone. */
  get remembered(): boolean {
    return this.resumed !== null && this.resumed === this.currentHash();
  }

  /** Whether {@link back} has an entry to step to. `history.length` is not a
   *  substitute: a relaunched window restores its last route with an empty
   *  stack while the webview's own history can already be > 1. */
  get canGoBack(): boolean {
    for (let i = this.index - 1; i >= 0; i -= 1) if (!this.claimed(this.stack[i])) return true;
    return false;
  }

  /** Back/forward step over entries the split-view partner now owns (a
   *  module that moved into the other pane) rather than opening it twice. */
  back(): void {
    // A hash push is synchronous, but its stack entry arrives on hashchange.
    // Back in between would skip the page the user just left.
    if (!this.navigating && this.currentHash() !== this.stack[this.index]) {
      this.backAfterPush = this.currentHash();
      return;
    }
    let i = this.index - 1;
    while (i >= 0 && this.claimed(this.stack[i])) i -= 1;
    if (i < 0) return;
    this.step(i);
  }

  /** Back to `path` without adding an entry (a pushed view's ‹, e.g. a phone
   *  session → its list): step back when `path` is the entry before, else
   *  replace this one — so the system Back never walks into the view again. */
  backTo(path: string): void {
    // The browser's own Back (the router's back() pushes a new entry); this
    // entry's stamp says the one before it is ours.
    const here = this.aligned && (history.state as { ottoIdx?: unknown } | null)?.ottoIdx === this.index;
    if (here && this.index > 0 && this.stack[this.index - 1] === this.toHash(path)) history.back();
    else this.replace(path);
  }

  forward(): void {
    let i = this.index + 1;
    while (i < this.stack.length && this.claimed(this.stack[i])) i += 1;
    if (i >= this.stack.length) return;
    this.step(i);
  }

  /** Move the stack pointer to `i` once the leave-guards agree. */
  private step(i: number): void {
    const target = this.stack[i];
    if (this.guards.size === 0 || target === this.currentHash()) {
      const from = this.index;
      this.index = i;
      this.moveTo(target, i - from, from);
      return;
    }
    const from = this.index;
    void this.mayLeave(target).then((ok) => {
      // The stack moved while the guard was asking (another navigation won).
      if (!ok || this.index !== from || this.stack[i] !== target) return;
      this.index = i;
      this.moveTo(target, i - from, from);
    });
  }

  /** Internal back/forward: traverse the browser's own history when aligned so
   *  Otto Back never pushes a duplicate forward entry (making browser Back jump
   *  forward). Falls back to replaceState when history is unaligned/sandboxed. */
  private moveTo(hash: string, delta: number, from: number): void {
    if (hash === this.currentHash()) return;
    let stamped: unknown = null;
    try {
      stamped = (history.state as { ottoIdx?: unknown } | null)?.ottoIdx;
    } catch {
      stamped = null;
    }
    if (this.aligned && delta !== 0 && stamped === from && typeof history.go === 'function') {
      this.navigating = true;
      history.go(delta);
      return;
    }
    if (typeof history.replaceState === 'function') {
      this.aligned = false;
      history.replaceState(null, '', hash);
      this.parse();
      persistLastRoute(this.currentHash());
      this.rememberModule();
      return;
    }
    this.navigating = true;
    window.location.hash = hash;
  }
}

export const router = new Router();
