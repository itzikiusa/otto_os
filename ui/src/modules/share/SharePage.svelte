<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Full-screen guest view for a scoped share link (#/s/<sessionId>).
  // No rail, no navigator, no right panel — just the session header + terminal.
  //
  // The share token was captured from the URL fragment by the router (Task 3.1)
  // and stored in-memory (mirrored into this tab's sessionStorage so a reload
  // keeps access); we read it here via getShareToken(sessionId).
  // All API calls use the scoped token directly (not the owner login token).
  //
  // Task 7.5: Email-OTP gate. When the session load returns a 403 with the
  // "email-OTP verification" signal, we show an OTP entry screen before attaching.
  // After verification, `getSharedSession` is retried. An "Extend" control allows
  // re-sending a fresh OTP to the locked original recipient.
  import { onDestroy, tick } from 'svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { pollWhileVisible } from '../../lib/poll';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { PRIMARY_SCROLLBACK } from '../../lib/components/termFlow';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { getSharedSession, getShareWhoami, verifyShareOtp, extendShare } from '../../lib/api/share';
  import { forgetStoredShareToken, getShareToken } from '../../lib/router.svelte';
  import type { Session, SessionStatus } from '../../lib/api/types';
  import { idleWord } from '../../lib/status';
  import { ApiError } from '../../lib/api/client';
  import { ui } from '../../lib/stores/ui.svelte';

  const TerminalLazy = lazyComponent(() => import('../../lib/components/Terminal.svelte'));

  interface Props {
    sessionId: string;
  }
  let { sessionId }: Props = $props();

  // The share token captured by the router from the URL fragment.
  // If it's missing the link is invalid / already stripped without a prior capture.
  const token = $derived(getShareToken(sessionId));

  // ── view states ────────────────────────────────────────────────────────────
  // 'loading'  — initial REST call in-flight
  // 'otp'      — OTP required (403 otp_pending); show the code entry form
  // 'ok'       — session loaded; show the terminal
  // 'error'    — irrecoverable error
  // 'extend'   — terminal ended, show "Extend" prompt to re-send OTP
  type ViewState = 'loading' | 'otp' | 'ok' | 'error' | 'extend';
  let viewState = $state<ViewState>('loading');

  let session = $state<Session | null>(null);
  let loadError = $state<string | null>(null);
  /** Human cause for the error card (content.md §4) — the raw text is only the
   *  dim detail line under it. */
  let loadCause = $state('');
  let liveStatus = $state<SessionStatus | null>(null);

  // ── OTP form state ─────────────────────────────────────────────────────────
  let otpInput = $state('');
  let otpInputEl = $state<HTMLInputElement | null>(null);
  let otpError = $state<string | null>(null);
  let otpBusy = $state(false);
  let extendBusy = $state(false);
  let extendSent = $state(false);

  /** Why the OTP card shows: the first visit, or a lapsed access window. */
  let otpReason = $state<'first' | 'lapsed'>('first');

  // Requests belong to one link/load. A delayed reply from a prior link or
  // access window must never change the currently attached session or role.
  let generation = 0;
  onDestroy(() => { generation++; });
  function isCurrent(seq: number, id: string, bearer: string): boolean {
    return seq === generation && id === sessionId && bearer === token;
  }

  // Role verification state (Codex UX #131): transient whoami failures stay
  // visible in the header with Retry instead of silently locking an editor out.
  let roleState = $state<'ok' | 'verifying' | 'error'>('ok');

  function isOlderDaemonWhoamiError(e: unknown): boolean {
    return e instanceof ApiError && (e.status === 404 || e.status === 405 || e.status === 501);
  }

  const WHOAMI_TIMEOUT_MS = 8_000;
  const RECHECK_TIMEOUT_MS = 15_000;

  function withDeadline<T>(promise: Promise<T>, ms: number, signal?: AbortSignal): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      if (signal?.aborted) {
        reject(new DOMException('Aborted', 'AbortError'));
        return;
      }
      const onAbort = () => {
        clearTimeout(timer);
        reject(new DOMException('Aborted', 'AbortError'));
      };
      const timer = setTimeout(() => {
        signal?.removeEventListener('abort', onAbort);
        reject(new Error('Request timed out'));
      }, ms);
      signal?.addEventListener('abort', onAbort, { once: true });
      promise.then(
        (v) => {
          clearTimeout(timer);
          signal?.removeEventListener('abort', onAbort);
          resolve(v);
        },
        (err) => {
          clearTimeout(timer);
          signal?.removeEventListener('abort', onAbort);
          reject(err);
        },
      );
    });
  }

  async function verifyRole(): Promise<void> {
    const t = token;
    if (!t || roleState === 'verifying') return;
    const id = sessionId;
    const seq = generation;
    roleState = 'verifying';
    try {
      const who = await withDeadline(getShareWhoami(t), WHOAMI_TIMEOUT_MS);
      if (!isCurrent(seq, id, t)) return;
      isViewer = who.role !== 'editor';
      roleState = 'ok';
    } catch (e: unknown) {
      if (!isCurrent(seq, id, t)) return;
      isViewer = true;
      roleState = isOlderDaemonWhoamiError(e) ? 'ok' : 'error';
    }
  }

  // ── load session (or detect OTP gate) ────────────────────────────────────
  async function loadSession(): Promise<void> {
    const t = token;
    if (!t) return;
    const id = sessionId;
    const seq = ++generation;
    viewState = 'loading';
    isViewer = true;
    roleState = 'verifying';
    otpBusy = false;
    extendBusy = false;
    loadError = null;
    session = null;
    liveStatus = null;

    // Start role lookup concurrently without blocking session / OTP rendering.
    const whoamiPromise = withDeadline(getShareWhoami(t), WHOAMI_TIMEOUT_MS).then(
      (who) => {
        if (!isCurrent(seq, id, t)) return;
        isViewer = who.role !== 'editor';
        roleState = 'ok';
      },
      (e: unknown) => {
        if (!isCurrent(seq, id, t)) return;
        isViewer = true;
        roleState = isOlderDaemonWhoamiError(e) ? 'ok' : 'error';
      },
    );

    try {
      const loaded = await withDeadline(getSharedSession(id, t), RECHECK_TIMEOUT_MS);
      if (!isCurrent(seq, id, t)) return;
      session = loaded;
      viewState = 'ok';
      void whoamiPromise;
    } catch (e: unknown) {
      if (!isCurrent(seq, id, t)) return;
      roleState = 'ok';
      if (e instanceof ApiError && e.status === 403 && isOtpPending(e)) {
        // The share requires email-OTP verification before attaching.
        viewState = 'otp';
      } else {
        loadError = loadErrorText(e);
        loadCause = shareErrorCause(e);
        linkDead = isDeadLink(e);
        if (linkDead) forgetStoredShareToken(id);
        viewState = 'error';
      }
    }
  }

  /** A revoked / expired / unknown link: retrying can never succeed, so the
   *  error card drops its Retry (it only invited a pointless loop). */
  let linkDead = $state(false);
  function isDeadLink(e: unknown): boolean {
    return e instanceof ApiError && [401, 403, 404, 410].includes(e.status);
  }

  /** What a guest can act on: a dead link vs. a host that's unreachable/busy. */
  function shareErrorCause(e: unknown): string {
    if (e instanceof ApiError) {
      if (isDeadLink(e)) {
        return 'This share link was revoked or has expired. Ask the person who shared it for a new link.';
      }
      return 'The host had a problem opening this session. Try again in a moment.';
    }
    if (e instanceof TypeError) return 'Can’t reach the host. Check your connection, then try again.';
    return 'Something went wrong opening this session. Try again in a moment.';
  }

  /** Recognise the OTP-pending 403 from the daemon's feature guard. */
  function isOtpPending(e: ApiError): boolean {
    // The daemon renders: {"code":"forbidden","message":"share requires email-OTP verification"}
    return e.message.includes('email-OTP') || e.message.includes('otp');
  }

  $effect(() => {
    const t = token;
    // Reset link-local form state even when navigating to an invalid link.
    generation++;
    otpInput = '';
    otpError = null;
    otpBusy = false;
    extendBusy = false;
    extendSent = false;
    otpReason = 'first';
    if (!t) return;
    void loadSession();
  });

  $effect(() => {
    if (viewState === 'otp') {
      void tick().then(() => otpInputEl?.focus({ preventScroll: true }));
    }
  });

  // While attached, re-check access quietly (every 15 s, and when the tab
  // comes back into focus): an OTP window that lapsed needs a fresh code, and
  // a revoked/expired link must say so — not leave a terminal that silently
  // stopped updating. The answer is the session, so a new title comes with it
  // (a guest has no event socket to hear of one).
  let termView = $state<{ reconnect: () => void } | null>(null);
  async function recheckAccess(signal?: AbortSignal): Promise<boolean> {
    const t = token;
    if (!t || viewState !== 'ok' || signal?.aborted) return true;
    const id = sessionId;
    const seq = generation;
    try {
      // The link answers again: a terminal whose reconnects gave up during
      // a long daemon restart picks back up on its own (S14-303).
      const now = await withDeadline(getSharedSession(id, t), RECHECK_TIMEOUT_MS, signal);
      if (signal?.aborted || !isCurrent(seq, id, t) || viewState !== 'ok') return true;
      termView?.reconnect();
      session = now;
      return true;
    } catch (e: unknown) {
      if (signal?.aborted || !isCurrent(seq, id, t) || viewState !== 'ok') return true;
      if (e instanceof ApiError && e.status === 403 && isOtpPending(e)) {
        otpReason = 'lapsed';
        extendSent = false;
        otpInput = '';
        otpError = null;
        viewState = 'otp';
      } else if (isDeadLink(e)) {
        loadError = null;
        loadCause = shareErrorCause(e);
        // Revoked mid-view: no Retry (it can never succeed), and a reload
        // must not resurrect the stored token.
        linkDead = true;
        forgetStoredShareToken(id);
        viewState = 'error';
      }
      return false; // a network blip keeps the terminal (it reconnects on its own)
    }
  }
  $effect(() => {
    if (viewState !== 'ok') return;
    // Pause background rechecks while the tab is hidden; run one catch-up check on return.
    const poller = pollWhileVisible(
      (signal) => recheckAccess(signal),
      { ms: 15_000, immediate: false, maxBackoff: 4 },
    );
    const onFocus = (): void => poller.now({ background: true });
    window.addEventListener('focus', onFocus);
    return () => {
      poller.stop();
      window.removeEventListener('focus', onFocus);
    };
  });

  // ── OTP verification ───────────────────────────────────────────────────────
  async function submitOtp(): Promise<void> {
    const t = token;
    if (!t || otpBusy || extendBusy) return;
    const id = sessionId;
    const seq = generation;
    const code = otpInput.trim();
    if (code.length !== 6 || !/^\d{6}$/.test(code)) {
      otpError = 'Enter the 6-digit code from your email.';
      return;
    }
    otpBusy = true;
    otpError = null;
    try {
      const resp = await withDeadline(verifyShareOtp(t, code), RECHECK_TIMEOUT_MS);
      if (!isCurrent(seq, id, t)) return;
      if (resp.verified) {
        // OTP accepted — reload the session (now unblocked).
        otpInput = '';
        otpReason = 'first';
        await loadSession();
      } else {
        otpError = 'That code didn’t match. Check the latest email and try again.';
      }
    } catch (e: unknown) {
      if (!isCurrent(seq, id, t)) return;
      if (e instanceof ApiError && e.status === 429) {
        otpError = e.message ? `${e.message}.` : 'Too many attempts. Wait a few minutes, then try again.';
      } else if (e instanceof ApiError && e.status === 401) {
        otpError = 'That code is wrong or has expired. Check the latest email, or re-send a code.';
      } else if (e instanceof TypeError) {
        otpError = 'Can’t reach the host. Check your connection, then try again.';
      } else {
        otpError = 'Couldn’t verify the code. Try again in a moment.';
      }
    } finally {
      if (isCurrent(seq, id, t)) otpBusy = false;
    }
  }

  // ── Extend (re-send OTP to locked recipient) ──────────────────────────────
  async function requestExtend(): Promise<void> {
    const t = token;
    if (!t || extendBusy || otpBusy) return;
    const id = sessionId;
    const seq = generation;
    extendBusy = true;
    extendSent = false;
    otpError = null;
    try {
      await withDeadline(extendShare(t), RECHECK_TIMEOUT_MS);
      if (!isCurrent(seq, id, t)) return;
      extendSent = true;
      announce('A fresh access code has been sent to your email.');
      // After extend, show the OTP prompt again for the fresh code.
      otpInput = '';
      viewState = 'otp';
    } catch (e: unknown) {
      if (!isCurrent(seq, id, t)) return;
      if (e instanceof ApiError && e.status === 429) {
        otpError = e.message ? `${e.message}.` : 'Too many requests. Wait a few minutes, then re-send the code.';
      } else if (e instanceof ApiError && e.status === 400) {
        otpError = 'A new code can’t be sent for this link. Ask the person who shared it for a new link.';
      } else {
        otpError = 'Couldn’t send a new code. Try again in a moment.';
      }
    } finally {
      if (isCurrent(seq, id, t)) extendBusy = false;
    }
  }

  // Called by Terminal when the WS status indicates the session ended or
  // the share OTP gate is re-engaged (the terminal can no longer attach).
  function onTermStatus(s: SessionStatus): void {
    liveStatus = s;
  }

  // The shared PROCESS stopped (not the access window — that is caught by
  // recheckAccess and routed to the OTP card). A new code can't bring an ended
  // session back, so the overlay only says what happened and offers Reconnect.
  const termEnded = $derived(liveStatus === 'exited');

  // Effective status for the header badge.
  const status = $derived<SessionStatus>(liveStatus ?? session?.status ?? 'idle');

  // Is this a viewer share (read-only)? Safe default: yes until `/share/whoami`
  // says Editor (enforcement is in the daemon either way).
  let isViewer = $state(true);

  const statusLabel: Record<SessionStatus, string> = $derived({
    running: 'Running',
    working: 'Working',
    idle: idleWord(session?.status_source),
    exited: 'Ended',
    reconnectable: 'Disconnected',
  });

  // Allow submitting OTP form via Enter key.
  function onOtpKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e)) void submitOtp();
  }
</script>

<!-- ── No token ─────────────────────────────────────────────────────── -->
{#if !token}
  <div class="share-error" style={`zoom:${ui.zoom}`}>
    <div class="error-card" use:announceShown={{ text: 'This link is invalid or has expired.', assertive: true }}>
      <div class="error-icon"><Icon name="warning" size={26} /></div>
      <h2>This link is invalid or has expired</h2>
      <p>
        This page has no access token. Open the original link again (from
        your message or email) — or, if it has expired, ask the owner for a new one.
      </p>
    </div>
  </div>

<!-- ── Loading ──────────────────────────────────────────────────────── -->
{:else if viewState === 'loading'}
  <div class="share-error" style={`zoom:${ui.zoom}`}>
    <!-- Inserted with its text, so no role: the line is spoken by the action. -->
    <div class="error-card">
      <div class="spinner" style:--spinner-size="28px" aria-hidden="true"></div>
      <p class="dim" use:announceShown={'Connecting to the shared session…'}>Connecting to the shared session…</p>
    </div>
  </div>

<!-- ── OTP entry screen ──────────────────────────────────────────────── -->
{:else if viewState === 'otp'}
  <div class="share-error" style={`zoom:${ui.zoom}`}>
    <div class="error-card otp-card">
      <div class="otp-icon"><Icon name="mail" size={26} /></div>
      <h2>{otpReason === 'lapsed' ? 'Your access window ended' : 'Enter your access code'}</h2>
      <p>
        {#if otpReason === 'lapsed'}
          Re-send a code to the email this link was shared with, then enter it here to keep watching.
        {:else}
          A 6-digit code was emailed to you. Enter it below to open the shared session.
        {/if}
        {#if extendSent}
          <br /><strong>A fresh code has been sent.</strong>
        {/if}
      </p>
      <div class="otp-input-row">
        <input dir="ltr"
          class="otp-input"
          type="text"
          inputmode="numeric"
          pattern="[0-9]*"
          maxlength="6"
          placeholder="000000"
          autocomplete="one-time-code"
          bind:this={otpInputEl}
          bind:value={otpInput}
          onkeydown={onOtpKeydown}
          aria-label="One-time access code"
        />
        <button class="btn primary" disabled={otpBusy || extendBusy} onclick={submitOtp}>
          {otpBusy ? 'Verifying…' : 'Verify'}
        </button>
      </div>
      {#if otpError}
        <p class="otp-error" use:announceShown={{ text: otpError, assertive: true }}>{otpError}</p>
      {/if}
      <div class="otp-extend-row">
        <span class="dim">Code expired or not received?</span>
        <button class="otp-link" disabled={extendBusy || otpBusy} onclick={requestExtend}>
          {extendBusy ? 'Sending…' : 'Re-send code'}
        </button>
      </div>
    </div>
  </div>

<!-- ── Error (irrecoverable) ─────────────────────────────────────────── -->
{:else if viewState === 'error'}
  <div class="share-error" style={`zoom:${ui.zoom}`}>
    <div class="error-card">
      <LoadState
        what="this session"
        errorTitle="Couldn’t open this session"
        error={loadError ? `${loadCause} ${loadError}` : loadCause}
        empty
        variant="panel"
        onretry={linkDead ? undefined : () => void loadSession()}
      />
    </div>
  </div>

<!-- ── Main guest view: header + terminal (+ optional Extend overlay) ── -->
{:else}
  <div class="share-root" style={`zoom:${ui.zoom}`}>
    <header class="share-header">
      <span class="session-title" title={session?.title ?? ''}>{session?.title ?? 'Loading session…'}</span>
      <span class="header-spacer"></span>
      {#if session}
        <span class="status-badge status-{status}" title="Session status">
          <span class="status-dot" aria-hidden="true"></span>{statusLabel[status] ?? status}
        </span>
      {/if}
      <!-- Read-only is shown once, by the Terminal's own chip (it sits on the
           surface it applies to). An Editor link says the opposite, up here:
           what they type runs on the host. -->
      {#if session && roleState === 'verifying'}
        <span class="role-status">Verifying access…</span>
      {:else if session && roleState === 'error'}
        <span class="role-status warn" use:announceShown={'Couldn’t verify edit access. Viewing read-only.'}>
          Verifying access failed
          <button class="role-retry" type="button" onclick={() => void verifyRole()}>Check access</button>
        </span>
      {:else if session && !isViewer}
        <span class="role-chip" title="This link lets you type into the shared terminal. What you type runs on the host.">
          <Icon name="edit" size={12} /> You can type
        </span>
      {/if}
      {#if termEnded}
        <button class="btn small primary" onclick={() => void loadSession()}>
          <Icon name="refresh" size={12} /> Reconnect
        </button>
      {/if}
    </header>

    <!-- Codex UX #132: ended-session notice lives in a non-blocking header strip
         so the final terminal scrollback remains readable and selectable. -->
    {#if termEnded}
      <div class="ended-strip" use:announceShown={{ text: 'This session has ended. Reconnect to pick it up again if the host restarts it.', assertive: true }}>
        <Icon name="clock" size={14} />
        <span class="ended-text">This session has ended. Final output stays readable below — reconnect if the host restarts it.</span>
      </div>
    {/if}

    <div class="terminal-fill">
      {#if session}
        {#if TerminalLazy.component}
          {@const T = TerminalLazy.component}
          <!-- Pass shareToken so Terminal opens the WS with the otto-bearer
               subprotocol (Task 3.2). readOnly mirrors the viewer badge. -->
          <T
            bind:this={termView}
            {sessionId}
            readOnly={isViewer}
            forceDark
            preferDom
            shareToken={token}
            onstatus={onTermStatus}
            scrollback={PRIMARY_SCROLLBACK}
          />
        {:else}
          <LoadState
            what="the terminal"
            variant="panel"
            empty
            loading={!TerminalLazy.error}
            error={TerminalLazy.error}
            onretry={() => TerminalLazy.retry()}
          />
        {/if}
      {:else}
        <div class="connecting-overlay">
          <span>Connecting…</span>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  /* ---- error / OTP state ---- */
  .share-error {
    min-height: 100%;
    height: 100%;
    overflow-y: auto;
    display: flex;
    padding: 16px;
    box-sizing: border-box;
    background: var(--bg);
  }
  .error-card {
    margin: auto;
    max-width: 380px;
    width: 92vw;
    padding: 32px 28px;
    border-radius: var(--radius-l);
    background: var(--surface);
    border: 1px solid var(--border);
    text-align: center;
    display: flex;
    flex-direction: column;
    gap: 12px;
    align-items: center;
  }
  @media (max-height: 500px) {
    .error-card {
      padding: 16px 20px;
      gap: 8px;
    }
    .otp-input {
      padding: 6px 10px;
    }
  }
  .otp-card {
    max-width: 400px;
  }
  .error-icon {
    display: flex;
    justify-content: center;
    color: var(--danger);
  }
  .otp-icon {
    display: flex;
    justify-content: center;
    color: var(--accent-text);
  }
  .error-card h2 {
    font-size: var(--fs-l);
    font-weight: 600;
    margin: 0;
    color: var(--text);
  }
  .error-card p {
    font-size: var(--fs-m);
    color: var(--text-dim);
    margin: 0;
    line-height: 1.5;
  }
  .dim {
    color: var(--text-dim);
  }

  /* ── OTP input ── */
  .otp-input-row {
    display: flex;
    gap: 8px;
    width: 100%;
    justify-content: center;
  }
  .otp-input {
    width: 140px;
    text-align: center;
    font-size: var(--fs-2xl);
    font-family: var(--font-mono);
    letter-spacing: 0.18em; /* ui-guards: allow — one-time-code digits spaced for reading back */
    padding: 10px 12px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    transition: border-color var(--dur-fast);
  }
  .otp-input:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .otp-error {
    font-size: var(--fs-s);
    color: var(--danger);
    margin: 0;
  }
  .otp-extend-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    flex-wrap: wrap;
    justify-content: center;
  }
  .otp-link {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    cursor: pointer;
    padding: 2px 4px;
    text-decoration: underline;
  }
  .otp-link:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }


  /* ---- main guest shell ---- */
  .share-root {
    height: 100%;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }

  /* Slim header — intentionally minimal for mobile. */
  .share-header {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    min-height: 36px;
  }
  .session-title {
    min-width: 0;
    font-size: var(--fs-m);
    font-weight: 500;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .header-spacer {
    flex: 1;
  }
  .role-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
    font-size: var(--fs-s);
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .role-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .role-status.warn {
    border-color: color-mix(in srgb, var(--warning) 35%, transparent);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .role-retry {
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    font-weight: 600;
    padding: 0;
    cursor: pointer;
    text-decoration: underline;
  }
  .ended-strip {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .ended-strip > :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .ended-text {
    min-width: 0;
    line-height: 1.4;
  }

  /* Status pill — mirrors the palette chip colours. */
  /* Status: a small dot (the status colour) + a sentence-case label — the
     same dot-and-text pattern the session rows use. */
  .status-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .status-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--status-idle);
  }
  .status-badge.status-running .status-dot,
  .status-badge.status-working .status-dot { background: var(--status-working); }
  .status-badge.status-exited .status-dot { background: var(--status-exited); }
  .status-badge.status-reconnectable .status-dot { background: var(--status-warn); }

  /* Terminal fills the remaining space. */
  .terminal-fill {
    flex: 1;
    min-height: 0;
    position: relative;
  }

  /* Skeleton while waiting for the session REST call. */
  .connecting-overlay {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-dim);
    font-size: var(--fs-m);
    background: var(--bg);
  }
</style>
