// Auth / boot state: GET /meta → onboarding | login | ready.

import {
  api,
  setToken,
  getToken,
  getImpersonationToken,
  setImpersonationToken,
  ApiError,
  UNAUTHORIZED_EVENT,
  setAltLoopbackBase,
} from '../api/client';
import { lsRemove, ssGet, ssSet, ssRemove } from '../storage';
import { registerMetaSource } from '../freshRestart';
import { pollWhileVisible, type Poller } from '../poll';
import type { CapabilitiesResp, LoginResp, MeResp, MetaResp, User } from '../api/types';
import type { Capability, Feature } from '../api/types';

export type BootPhase = 'loading' | 'onboarding' | 'login' | 'ready' | 'offline';

/** Older builds kept the admin's own bearer here (sessionStorage, and before
 *  that localStorage) while impersonating, and swapped the impersonation
 *  token into the SHARED `otto_token` (S13-303). The impersonation bearer now
 *  lives per tab (`setImpersonationToken`) and the admin token never leaves
 *  `otto_token`, so there is nothing to save — purge any leftover copy. */
const ADMIN_TOKEN_KEY = 'otto_admin_token';
lsRemove(ADMIN_TOKEN_KEY);
ssRemove(ADMIN_TOKEN_KEY);

/** When this tab's impersonation began (ms), beside the impersonation token in
 *  THIS tab's sessionStorage (S13-07). It used to live in shared localStorage,
 *  where a second, non-impersonating admin tab cleared it and the banner
 *  froze at "30:00" while the real 30-minute server TTL ran out. */
const IMP_START_KEY = 'otto_imp_start_ms';
lsRemove(IMP_START_KEY); // older builds' shared copy

function beginImpersonation(impToken: string): void {
  setImpersonationToken(impToken);
  ssSet(IMP_START_KEY, String(Date.now()));
}

/** End THIS tab's impersonation (if any): the tab falls back to the shared
 *  sign-in token. Returns whether one was active. */
function endImpersonation(): boolean {
  const active = getImpersonationToken() !== null;
  if (active) setImpersonationToken(null);
  ssRemove(IMP_START_KEY);
  return active;
}

const IDE_AUTH_CLEAR_EXACT_KEYS = [
  'otto.ide.undoJournal.v1',
  'otto.ide.undoDraftIndex.v1',
  'otto.ide.clipboardHistory.v1',
  'otto.ide.projects.v1',
  'otto.ide.namedProjects.v1',
  'otto.ide.lastRoot',
  'otto.ide.lastSshTarget',
  'otto.ide.activeProjectId.v1',
  'otto.ide.openThreadHandoff',
  'otto.ide.cursorPos.v1',
];

const IDE_AUTH_CLEAR_PREFIXES = [
  'otto.ide.undoDraft:',
  'otto.ide.roots:',
  'otto.ide.bps:',
  'otto.ide.projectTabs:',
  'otto.ide.openTabs.v1:',
  'otto.ide.buildToolPrefs:',
];

/** Purge IDE and Skills Lab drafts, undo journals, clipboard ring, project lists,
 *  and cursor caches on sign-out, 401 expiry, sign-in, and impersonation switches,
 *  even when `#/ide` has not been mounted in the current session. */
export function clearIdeAuthStorage(): void {
  for (let i = 0; i < IDE_AUTH_CLEAR_EXACT_KEYS.length; i++) {
    lsRemove(IDE_AUTH_CLEAR_EXACT_KEYS[i]);
  }
  ssRemove('otto.ide.cursorPos.v1');
  ssRemove('otto.skillTabDrafts.v1');
  try {
    if (typeof localStorage !== 'undefined' && typeof localStorage.length === 'number') {
      const toRemove: string[] = [];
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (!k) continue;
        for (let j = 0; j < IDE_AUTH_CLEAR_PREFIXES.length; j++) {
          if (k.startsWith(IDE_AUTH_CLEAR_PREFIXES[j])) {
            toRemove.push(k);
            break;
          }
        }
      }
      for (let i = 0; i < toRemove.length; i++) {
        lsRemove(toRemove[i]);
      }
    }
  } catch {
    /* Web Storage may be unavailable in restricted or headless contexts */
  }
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new Event('otto:ide-storage-cleared'));
  }
}

/** Start of this tab's impersonation (ms since epoch), or null if unknown. */
export function impersonationStartedMs(): number | null {
  const v = parseInt(ssGet(IMP_START_KEY) ?? '', 10);
  return Number.isFinite(v) && v > 0 ? v : null;
}

// Capability ladder: index = strength (higher = more permissive).
const CAP_ORDER: Capability[] = ['none', 'view', 'edit', 'admin'];

function capIndex(c: string): number {
  const i = CAP_ORDER.indexOf(c as Capability);
  return i < 0 ? 0 : i;
}


/** Boot's `/meta` deadline (S13-05). A daemon that accepts the connection but
 *  stalls used to hold boot on "Connecting to the Otto daemon…" forever: the
 *  2 s offline retry only runs in 'offline', and `booting` blocked re-entry.
 *  Past this, boot goes 'offline' and the retry loop takes over. */
export const META_BOOT_TIMEOUT_MS = 5_000;
/** The same deadline for an in-place re-boot of a RUNNING app (S13-304):
 *  `/meta`'s cold tool probe alone can take ~4 s, and a miss here no longer
 *  costs a spinner — the shell stays up — so give it more room. */
export const META_REBOOT_TIMEOUT_MS = 10_000;

/** Backoff after a failed `/auth/capabilities` read (ms); the last repeats.
 *  A failure used to leave the map empty — a silent all-deny shell for a
 *  non-root user — until a manual reload (error-handling-1-05). */
export const CAPABILITIES_RETRY_MS = [2_000, 5_000, 15_000, 30_000, 60_000];

/** Tab-scoped (sessionStorage) wizard step, saved once the root account
 *  exists: a reload mid-setup then RESUMES the wizard instead of landing in
 *  the app with the workspace / usage / tool steps silently skipped (S20-11).
 *  Cleared by Finish. */
export const ONBOARDING_RESUME_KEY = 'otto_onboarding_step';

class AuthStore {
  phase: BootPhase = $state('loading');
  /** Set when a reload resumed the first-run wizard past root creation. */
  onboardingResumeStep: number | null = $state(null);
  meta: MetaResp | null = $state(null);
  /** Effective (acted-as) user — the identity the UI renders as. */
  me: User | null = $state(null);
  /** Real token owner. Equals `me` for a normal session. */
  realUser: User | null = $state(null);
  /** Keep both grant sets on the same revision across sign-in, identity
   *  changes and retries. Older daemons only sent the flat map. */
  private grants: CapabilitiesResp = $state.raw({ capabilities: {} });
  get capabilities(): Record<string, string> { return this.grants.capabilities; }
  get pluginCapabilities(): Record<string, string> | undefined { return this.grants.plugin_capabilities; }
  /** The last `/auth/capabilities` read FAILED: the empty map above is not
   *  the user's real access. The shell shows "Couldn’t load your permissions
   *  — Retry" while it is set; retries run with backoff and on reconnect. */
  capabilitiesError = $state(false);
  /** The person dismissed the "Couldn’t load your permissions" strip. It holds
   *  until the NEXT failed read (the backoff retry, a reconnect, Retry), so a
   *  daemon that keeps failing re-raises it instead of hiding it for good. */
  capabilitiesNoticeDismissed = $state(false);

  /** Hide the permissions-failure strip until the next failed read. */
  dismissCapabilitiesNotice(): void {
    this.capabilitiesNoticeDismissed = true;
  }
  private capsRetryTimer: ReturnType<typeof setTimeout> | null = null;
  private capsAttempt = 0;
  private provisionalMetaPoll?: Poller;

  private clearProvisionalMetaRefresh(): void {
    this.provisionalMetaPoll?.stop();
    this.provisionalMetaPoll = undefined;
  }

  /** Re-read `/meta` after boot while the cold response arrived before
   *  background shell-alias tool probes or model catalogs settled — the
   *  daemon says so with `provider_models_provisional` (a slow CLI such as
   *  `muse serve` answers after the first read). At most 10 visible re-reads,
   *  starting at 3.5 s and doubling to a base interval of 30 s. A hidden
   *  window keeps its deadline without a timer and catches up once on return. */
  private scheduleProvisionalMetaRefresh(): void {
    this.clearProvisionalMetaRefresh();
    // The tray never presents a model picker. Its hidden webview should
    // not keep waking to warm a provider catalog for another window.
    if (typeof location !== 'undefined' && location.hash === '#/tray') return;
    const m = this.meta;
    if (!m || !Array.isArray(m.providers) || m.providers.length === 0) return;
    const toolNames = new Set((m.tools ?? []).map((t) => t.name));
    const missingTool = m.providers.some((p) => p !== 'shell' && !toolNames.has(p));
    const emptyModels = m.provider_models != null && Object.keys(m.provider_models).length === 0;
    if (!missingTool && !emptyModels && !m.provider_models_provisional) return;
    // Missing tools / an empty catalog get one re-read. A provisional tool
    // probe or model catalog keeps polling even if the other already settled.
    let reads = 0;
    const token = getToken();
    this.provisionalMetaPoll = pollWhileVisible(async signal => {
      const ok = this.phase === 'ready' && token === getToken() && await this.readMeta(signal);
      if (signal.aborted) return;
      if (!ok || !this.meta?.provider_models_provisional || !this.meta.providers?.length || ++reads >= 10) {
        this.clearProvisionalMetaRefresh();
      }
    }, { immediate: false, jitter: 0, get ms() { return Math.min(30_000, 3_500 * 2 ** reads); } });
  }

  /** True when the active bearer is an impersonation token. */
  get isImpersonating(): boolean {
    return !!(this.realUser && this.me && this.realUser.id !== this.me.id);
  }

  get isRoot(): boolean {
    return this.me?.is_root ?? false;
  }

  /**
   * Returns true when the current user has at least `required` on `feature`.
   * Root always returns true. Non-authenticated users always return false.
   */
  can(feature: Feature, required: Capability): boolean {
    if (!this.me) return false;
    if (this.me.is_root) return true;
    const granted = this.capabilities[feature] ?? 'none';
    return capIndex(granted) >= capIndex(required);
  }

  /**
   * Custom-plugin variant of {@link can}: returns true when the current user has
   * at least `required` on the plugin `key` (the plugin slug). Root always passes.
   * Prefer the whole plugin map whenever present. A missing slug in it
   * must never pick up a same-named built-in grant.
   */
  canPlugin(key: string, required: Capability): boolean {
    if (!this.me) return false;
    if (this.me.is_root) return true;
    const granted = (this.pluginCapabilities ?? this.capabilities)[key] ?? 'none';
    return capIndex(granted) >= capIndex(required);
  }

  /** Re-fetch /meta without touching the boot phase (e.g. after provider changes). */
  refreshMeta(): Promise<boolean> {
    this.clearProvisionalMetaRefresh();
    return this.readMeta();
  }

  /** Settings changed elsewhere: {@link refreshMeta} in the background, and an
   *  answer that is still provisional goes on settling by itself. */
  async followMeta(): Promise<boolean> {
    const ok = await this.refreshMeta();
    if (this.meta?.provider_models_provisional) this.scheduleProvisionalMetaRefresh();
    return ok;
  }

  private async readMeta(signal?: AbortSignal): Promise<boolean> {
    try {
      const meta = await api.get<MetaResp>('/meta', signal);
      if (signal?.aborted) return false;
      this.meta = meta;
      setAltLoopbackBase(meta.alt_loopback_base);
      return true;
    } catch {
      // non-fatal: keep the stale meta
      return false;
    }
  }

  /** Forget any capabilities failure + pending retry (identity change, sign-out). */
  private resetCapabilitiesRetry(): void {
    this.clearProvisionalMetaRefresh();
    if (this.capsRetryTimer) clearTimeout(this.capsRetryTimer);
    this.capsRetryTimer = null;
    this.capsAttempt = 0;
    this.capabilitiesError = false;
    this.capabilitiesNoticeDismissed = false;
  }

  private capabilitiesLoaded(grants: CapabilitiesResp): void {
    this.resetCapabilitiesRetry();
    this.grants = grants;
  }

  /** A read for `token` failed: flag it (never a silent all-deny) and retry
   *  with backoff — unless the bearer changed meanwhile. */
  private capabilitiesFailed(token: string | null): void {
    if (token !== getToken()) return;
    this.capabilitiesError = true;
    this.capabilitiesNoticeDismissed = false;
    if (this.capsRetryTimer) clearTimeout(this.capsRetryTimer);
    const delay = CAPABILITIES_RETRY_MS[Math.min(this.capsAttempt, CAPABILITIES_RETRY_MS.length - 1)];
    this.capsAttempt += 1;
    this.capsRetryTimer = setTimeout(() => {
      this.capsRetryTimer = null;
      void this.retryCapabilities();
    }, delay);
    // A background retry never keeps a Node test process alive.
    (this.capsRetryTimer as { unref?: () => void } | null)?.unref?.();
  }

  /** Re-read `/auth/capabilities` for the signed-in user (the banner's Retry,
   *  the backoff timer, a reconnect). True when the map is now loaded. */
  async retryCapabilities(): Promise<boolean> {
    if (this.capsRetryTimer) clearTimeout(this.capsRetryTimer);
    this.capsRetryTimer = null;
    const token = getToken();
    if (!token || !this.me) return false;
    try {
      const resp = await api.get<CapabilitiesResp>('/auth/capabilities');
      if (token !== getToken()) return false;
      this.capabilitiesLoaded(resp);
      if (this.meta?.provider_models_provisional) this.scheduleProvisionalMetaRefresh();
      return true;
    } catch {
      this.capabilitiesFailed(token);
      return false;
    }
  }

  /** The events socket (re)connected — the daemon answers again, possibly a
   *  restarted one: retry at once when the last capabilities read failed. */
  noteConnected(): void {
    if (this.capabilitiesError) void this.retryCapabilities();
  }

  /** Fetch the caller's effective capabilities from /auth/capabilities. */
  private async loadCapabilities(): Promise<void> {
    // Never show the previous identity's grants while refreshing or on failure.
    const token = getToken();
    this.resetCapabilitiesRetry();
    this.grants = { capabilities: {} };
    try {
      const resp = await api.get<CapabilitiesResp>('/auth/capabilities');
      if (token === getToken()) this.capabilitiesLoaded(resp);
    } catch {
      // Non-fatal for boot, but flagged and retried (capabilitiesError).
      this.capabilitiesFailed(token);
    }
  }

  /** Load identity + capabilities from /auth/me. */
  private async loadMe(): Promise<void> {
    const token = getToken();
    const response = await api.get<MeResp>('/auth/me');
    if (token !== getToken()) throw new Error('Identity changed while refreshing');
    this.applyMe(response);
  }

  /** A changed bearer cannot keep the previous identity's actionable shell.
   * On failure the existing offline retry verifies the current token again. */
  private async refreshChangedIdentity(): Promise<void> {
    const token = getToken();
    this.me = null;
    this.realUser = null;
    this.grants = { capabilities: {} };
    this.resetCapabilitiesRetry();
    this.phase = 'loading';
    try {
      await this.loadMe();
      await this.loadCapabilities();
      if (token === getToken()) this.phase = 'ready';
    } catch (error) {
      if (token === getToken()) this.phase = 'offline';
      throw error;
    }
  }

  private applyMe(resp: MeResp): void {
    this.me = resp.user;
    this.realUser = resp.real_user;
    // Restore the isImpersonating state persisted in sessionStorage on reload
    // (the admin token survives because we persisted it before swapping).
  }

  private booting = false;
  private activeBootCtl: AbortController | null = null;
  private rerunBootAfterAbort = false;

  /** The supervisor discovered a swap while a cold fallback was probing.
   *  Ignore every old response, even a 401 or a success. */
  pauseColdBoot(): void {
    if (this.phase === 'loading' || this.phase === 'offline') this.activeBootCtl?.abort();
  }

  /** Run the boot sequence. When `force` is true (e.g. desktop supervisor just
   *  reported the restarted daemon healthy), abort any stalled in-flight cold
   *  boot probe so startup attaches immediately instead of waiting out the
   *  5 s `META_BOOT_TIMEOUT_MS` deadline. */
  async boot(retry = false, force = false): Promise<void> {
    if (this.booting) {
      if (force && this.phase !== 'ready' && this.activeBootCtl) {
        this.rerunBootAfterAbort = true;
        this.activeBootCtl.abort();
      }
      return;
    }
    this.booting = true;
    try {
      await this.performBoot(retry);
    } finally {
      this.booting = false;
      if (this.rerunBootAfterAbort && this.phase !== 'ready') {
        this.rerunBootAfterAbort = false;
        await this.boot(true);
      } else {
        this.rerunBootAfterAbort = false;
      }
    }
  }

  private async performBoot(retry: boolean): Promise<void> {
    // Quiet retries keep the offline explanation and focused Retry available,
    // and a re-boot of an already-running app refreshes in place: dropping
    // back to 'loading' unmounts the whole shell (a visible full reload).
    if (!retry && this.phase !== 'ready') this.phase = 'loading';
    const bootCtl = new AbortController();
    this.activeBootCtl = bootCtl;
    // One deadline for the whole parallel probe, including /auth/me and
    // permissions. A hung sibling must not hold the boot lock for 20 s.
    const running = this.phase === 'ready';
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      bootCtl.abort();
    }, running ? META_REBOOT_TIMEOUT_MS : META_BOOT_TIMEOUT_MS);
    const expired = new Promise<never>((_, reject) => {
      bootCtl.signal.addEventListener('abort', () => reject(new Error('Boot interrupted')), { once: true });
    });
    const read = <T>(path: string) => Promise.race([api.get<T>(path, bootCtl.signal), expired]);
    try {
      // With a token, identity + grants go out WITH /meta instead of after it
      // (perf F3: three serial round-trips → one; it matters on a remote
      // daemon). Onboarding / login / offline below just drop the results.
      const token = getToken();
      const early = token
        ? {
            me: read<MeResp>('/auth/me'),
            caps: read<CapabilitiesResp>('/auth/capabilities'),
          }
        : null;
      // Observed now, so a branch that never awaits them can't leave an
      // unhandled rejection behind.
      early?.me.catch(() => {});
      early?.caps.catch(() => {});
      try {
        const meta = await read<MetaResp>('/meta');
        if (bootCtl.signal.aborted) throw new Error('Boot interrupted');
        this.meta = meta;
        // Background/slow calls move to the daemon's second loopback host
        // (a separate socket pool) when it advertises one.
        setAltLoopbackBase(this.meta.alt_loopback_base);
      } catch {
        // Like the /auth/me catch below: an in-place re-boot of a running app
        // keeps the shell (editors, drafts, terminals) up — only a cold boot
        // falls to the offline screen and its retry loop (S13-304).
        if (this.phase !== 'ready') this.phase = 'offline';
        return;
      }
      if (this.meta.needs_onboarding) {
        this.phase = 'onboarding';
        return;
      }
      if (!getToken()) {
        this.phase = 'login';
        return;
      }
      try {
        if (early && token === getToken()) {
          const identity = await early.me;
          if (bootCtl.signal.aborted || token !== getToken()) throw new Error('Boot interrupted');
          // Keep a supervisor interruption distinct from a slow permissions
          // endpoint. Only the latter should open with a retriable warning.
          const grants = await early.caps.catch(() => null);
          if ((bootCtl.signal.aborted && !timedOut) || token !== getToken()) throw new Error('Boot interrupted');
          this.applyMe(identity);
          this.resetCapabilitiesRetry();
          this.grants = { capabilities: {} };
          if (grants) this.capabilitiesLoaded(grants);
          else this.capabilitiesFailed(token);
        } else {
          await this.loadMe();
          // Errors are non-fatal.
          await this.loadCapabilities();
        }
        const resume = Number(ssGet(ONBOARDING_RESUME_KEY) ?? '');
        if (Number.isInteger(resume) && resume >= 2 && resume <= 4) {
          this.onboardingResumeStep = resume;
          this.phase = 'onboarding';
          return;
        }
        this.phase = 'ready';
        this.scheduleProvisionalMetaRefresh();
      } catch (e) {
        // Only a rejected token means "sign in again". A timeout / 5xx / dropped
        // connection on /auth/me (daemon restarting, sleep/wake) used to land on
        // the login screen with a perfectly valid token: stay offline instead —
        // App polls boot(true) every 2 s — or, for an in-place re-boot of a
        // running app, keep the shell up.
        if (!bootCtl.signal.aborted && token === getToken() && e instanceof ApiError && e.status === 401) {
          // An expired impersonation token (S13-302: the 4401 re-boot, a reload
          // past the 30-minute TTL) falls back to the admin's own session in
          // this tab instead of signing them out of it.
          if (token !== null && token === getImpersonationToken()) {
            endImpersonation();
            clearIdeAuthStorage();
            if (getToken()) return this.performBoot(true);
          }
          setToken(null);
          clearIdeAuthStorage();
          this.phase = 'login';
        } else if (this.phase !== 'ready') {
          this.phase = 'offline';
        }
      }
    } finally {
      clearTimeout(timer);
      bootCtl.abort();
      if (this.activeBootCtl === bootCtl) this.activeBootCtl = null;
    }
  }

  async login(username: string, password: string): Promise<void> {
    const resp = await api.post<LoginResp>('/auth/login', { username, password });
    endImpersonation();
    clearIdeAuthStorage();
    setToken(resp.token);
    this.me = resp.user;
    this.realUser = resp.user;
    // `/meta` was fetched signed-out (tools/providers withheld from
    // anonymous callers); reload it with the new bearer.
    await Promise.all([this.loadCapabilities(), this.refreshMeta()]);
    this.phase = 'ready';
    if (this.meta?.provider_models_provisional) this.scheduleProvisionalMetaRefresh();
  }

  /** Used by onboarding which returns a LoginResp directly. */
  async acceptLogin(resp: LoginResp): Promise<void> {
    endImpersonation();
    clearIdeAuthStorage();
    setToken(resp.token);
    this.me = resp.user;
    this.realUser = resp.user;
    // `/meta` was fetched signed-out (tools/providers withheld from
    // anonymous callers); reload it with the new bearer.
    await Promise.all([this.loadCapabilities(), this.refreshMeta()]);
    this.phase = 'ready';
    if (this.meta?.provider_models_provisional) this.scheduleProvisionalMetaRefresh();
  }

  /**
   * Begin impersonating `userId`.
   *
   * The short-lived impersonation token becomes THIS tab's bearer
   * (sessionStorage, S13-303) — the admin's own token stays untouched in the
   * shared `otto_token`, so other windows keep acting as the admin and Exit /
   * expiry simply drop the overlay. Then identity + capabilities reload as
   * the target user.
   */
  async impersonate(userId: string): Promise<void> {
    if (!getToken()) throw new Error('not authenticated');

    const { token: impToken } = await api.post<{ token: string }>(
      `/admin/impersonate/${userId}`,
      {},
    );

    beginImpersonation(impToken);
    clearIdeAuthStorage();

    // Re-load identity + capabilities as the impersonated user.
    await this.refreshChangedIdentity();
  }

  /**
   * End the active impersonation session.
   *
   * Calls `/admin/impersonate/stop` (with the impersonation bearer) to revoke
   * it on the server, drops this tab's overlay, then reloads as the admin
   * from the shared sign-in token.
   */
  async stopImpersonating(): Promise<void> {
    try {
      await api.post('/admin/impersonate/stop', {});
    } catch {
      // Revoke is best-effort; proceed regardless (token may already be expired).
    }

    endImpersonation();
    clearIdeAuthStorage();

    if (!getToken()) {
      // The admin signed out elsewhere meanwhile — go to login.
      this.me = null;
      this.realUser = null;
      this.grants = { capabilities: {} };
      this.resetCapabilitiesRetry();
      this.phase = 'login';
      return;
    }

    // Re-load as the real (admin) user.
    await this.refreshChangedIdentity();
  }

  private verifying401 = false;

  /**
   * Global 401 handler (see `UNAUTHORIZED_EVENT`). A route may use 401 for a
   * request-specific reason (a wrong current password), so the session is
   * only dropped when /auth/me ALSO answers 401 for the same token. An
   * expired impersonation token falls back to the saved admin token.
   */
  async handleUnauthorized(token: string): Promise<void> {
    if (this.phase !== 'ready' || this.verifying401 || token !== getToken()) return;
    this.verifying401 = true;
    try {
      await api.get<MeResp>('/auth/me');
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 401) || token !== getToken()) return;
      // An expired impersonation token falls back to this tab's admin session.
      if (token === getImpersonationToken() && endImpersonation() && getToken()) {
        clearIdeAuthStorage();
        try {
          await this.loadMe();
          await this.loadCapabilities();
          return;
        } catch {
          /* the admin token is gone too — fall through to login */
        }
      }
      setToken(null);
      clearIdeAuthStorage();
      this.me = null;
      this.realUser = null;
      this.grants = { capabilities: {} };
      this.resetCapabilitiesRetry();
      this.phase = 'login';
    } finally {
      this.verifying401 = false;
    }
  }

  async logout(): Promise<void> {
    // Signing out while impersonating: revoke the overlay first, then sign
    // the ADMIN's own session out (the request below must carry that token).
    if (getImpersonationToken()) {
      try {
        await api.post('/admin/impersonate/stop', {});
      } catch {
        /* already expired / revoked */
      }
      endImpersonation();
    }
    try {
      await api.post('/auth/logout');
    } catch {
      /* token may already be invalid */
    }
    setToken(null);
    clearIdeAuthStorage();
    this.me = null;
    this.realUser = null;
    this.grants = { capabilities: {} };
    this.resetCapabilitiesRetry();
    this.phase = 'login';
  }
}

export const auth = new AuthStore();
// The restart guard reads `/meta.provider_resumable` without importing this store.
registerMetaSource(() => auth.meta);

if (typeof window !== 'undefined') {
  window.addEventListener(UNAUTHORIZED_EVENT, (e) => {
    const token = (e as CustomEvent<{ token: string }>).detail?.token;
    if (token) void auth.handleUnauthorized(token);
  });
}
