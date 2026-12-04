<script lang="ts">
  // The phone side of pairing (`#/pair/<code>[/<next>]`, pre-auth). The router
  // captured the one-time code and stripped it from the URL. Claim it → show
  // the 6-digit comparison code the Mac also shows → wait for the person on
  // the Mac to approve → store the device token like a normal login token and
  // land on the requested route (a session or thread), signed in.
  import { onMount, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { phoneApi } from '../../lib/api/phone';
  import { ApiError, setToken } from '../../lib/api/client';
  import { claimNonceFor, clearClaimNonce } from './claimNonce';
  import { loadPairState, savePairState, secondsLeft, validNext, type PairState } from '../../lib/phonePair';
  import { loadErrorText } from '../../lib/loadError';
  import { now } from '../../lib/stores/now.svelte';

  type Phase = 'claiming' | 'waiting' | 'approved' | 'denied' | 'expired' | 'not-tailnet' | 'invalid' | 'throttled' | 'error';

  const POLL_TIMEOUT_MS = 10_000;

  let pairState = $state<PairState | null>(loadPairState());
  let phase = $state<Phase>('claiming');
  let errorText = $state('');
  let reconnecting = $state(false);
  let stopped = false;
  let pollInFlight = false;
  let pollAgain = false;
  let pollAbort: AbortController | null = null;
  let deadlinePolled = false;
  let pollFailures = 0;
  let flowGen = 0;
  let pollGen = 0;
  let activeCode: string | null = untrack(() => pairState?.code ?? null);
  let claimNonce = '';
  let timer: ReturnType<typeof setTimeout> | null = null;

  const left = $derived(secondsLeft(pairState?.expiresAt, now()));

  function persist(next: PairState | null): void {
    pairState = next;
    savePairState(next);
  }

  function clearPollTimer(): void {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function schedulePoll(): void {
    clearPollTimer();
    if (stopped || phase !== 'waiting') return;
    if (typeof document !== 'undefined' && document.hidden) return;
    const delay = pollFailures > 0 ? Math.min(10_000, 1500 * 2 ** Math.min(pollFailures, 3)) : 1500;
    timer = setTimeout(() => void poll(), delay);
  }

  async function claim(): Promise<void> {
    const myFlow = flowGen;
    const s = pairState;
    if (s?.pairingId && s.pollSecret) {
      phase = 'waiting';
      void poll({ force: true });
      return;
    }
    if (!s?.code) {
      phase = 'invalid';
      return;
    }
    // Persisted per code: a reload / lost response retries the same idempotent claim.
    activeCode = s.code;
    claimNonce = claimNonceFor(s.code);
    const nonce = claimNonce;
    phase = 'claiming';
    errorText = '';
    try {
      const r = await phoneApi.claim(s.code, nonce);
      if (stopped || myFlow !== flowGen) return;
      // The code is spent: keep only the poll handle.
      persist({
        code: null,
        next: s.next,
        pairingId: r.pairing_id,
        pollSecret: r.poll_secret,
        confirmCode: r.confirm_code,
        expiresAt: r.expires_at,
      });
      claimNonce = '';
      clearClaimNonce();
      pollFailures = 0;
      deadlinePolled = false;
      reconnecting = false;
      phase = 'waiting';
      void poll({ force: true });
    } catch (e) {
      if (stopped || myFlow !== flowGen) return;
      // Codex UX #129: only clear the one-time code on permanent rejection
      // (invalid / already used / expired). Preserve it on transient errors,
      // 429 throttle, or not-tailnet so Try again can re-claim without a new QR scan.
      if (e instanceof ApiError && (e.status === 404 || e.status === 410 || e.status === 409)) {
        persist(null);
        claimNonce = '';
        clearClaimNonce();
        phase = 'invalid';
      } else if (e instanceof ApiError && e.status === 403) {
        phase = 'not-tailnet';
      } else if (e instanceof ApiError && e.status === 429) {
        errorText = e.message;
        phase = 'throttled';
      } else {
        phase = 'error';
        errorText = loadErrorText(e);
      }
    }
  }

  async function poll(opts: { force?: boolean } = {}): Promise<void> {
    if (stopped) return;
    // One poll at a time: a second poll racing the first would invalidate it and
    // drop its (possibly approved, single-use) result. A forced request made
    // while one is in flight is re-run right after it settles instead.
    if (pollInFlight) {
      if (opts.force) pollAgain = true;
      return;
    }
    if (typeof document !== 'undefined' && document.hidden && !opts.force) return;
    const s = pairState;
    if (!s?.pairingId || !s.pollSecret) return;
    const myFlow = typeof flowGen === 'number' ? flowGen : 0;
    const myPoll = typeof pollGen === 'number' ? ++pollGen : 0;
    const timeoutMs = typeof POLL_TIMEOUT_MS === 'number' ? POLL_TIMEOUT_MS : 10_000;
    pollInFlight = true;
    pollAgain = false;
    // The timeout aborts the request itself (not just the wait), so a hung poll
    // can't linger and consume an approval whose token nobody will receive.
    const ctl = new AbortController();
    pollAbort = ctl;
    const pollTimer = setTimeout(() => ctl.abort(new Error('Poll timed out')), timeoutMs);
    let rerun = false;
    try {
      const r = await phoneApi.poll(s.pairingId, s.pollSecret, ctl.signal);
      if (stopped) return;
      if (typeof flowGen === 'number' && myFlow !== flowGen) return;
      if (typeof pollGen === 'number' && myPoll !== pollGen) return;
      pollFailures = 0;
      reconnecting = false;
      if (r.status === 'approved' && r.token) {
        clearPollTimer();
        phase = 'approved';
        const dest = validNext(r.next ?? s.next) ?? '';
        persist(null);
        setToken(r.token);
        history.replaceState(null, '', `#/${dest}`);
        location.reload();
        return;
      }
      if (r.status === 'denied' || r.status === 'expired') {
        clearPollTimer();
        persist(null);
        phase = r.status;
        return;
      }
    } catch (e) {
      if (stopped) return;
      if (typeof flowGen === 'number' && myFlow !== flowGen) return;
      if (typeof pollGen === 'number' && myPoll !== pollGen) return;
      // Clear pollSecret ONLY on an authoritative missing/gone response.
      // Transient network errors (even past the original displayed deadline,
      // when Mac approval may have extended the server's collection window)
      // and temporary non-tailnet switches keep pollSecret intact so retrying
      // or reconnecting can still collect the approved device token.
      if (e instanceof ApiError && (e.status === 404 || e.status === 410)) {
        clearPollTimer();
        persist(null);
        reconnecting = false;
        phase = 'expired';
        return;
      }
      if (e instanceof ApiError && e.status === 403) {
        clearPollTimer();
        reconnecting = false;
        phase = 'not-tailnet';
        return;
      }
      if (e instanceof ApiError && e.status === 429) {
        clearPollTimer();
        reconnecting = false;
        if (typeof errorText === 'string') errorText = e.message;
        phase = 'throttled';
        return;
      }
      // Transient network blip: back off and surface reconnect status.
      pollFailures++;
      reconnecting = true;
    } finally {
      clearTimeout(pollTimer);
      if (pollAbort === ctl) pollAbort = null;
      if (typeof pollGen !== 'number' || myPoll === pollGen) {
        pollInFlight = false;
        rerun = pollAgain;
        pollAgain = false;
      }
    }
    if (rerun && !stopped) {
      void poll({ force: true });
      return;
    }
    schedulePoll();
  }

  // When the displayed countdown reaches 0, ask the server immediately rather
  // than expiring locally — Mac approval just before the deadline extends the
  // server's collection window, so only an authoritative server reply expires it.
  $effect(() => {
    if (phase === 'waiting' && pairState?.expiresAt && left <= 0 && !deadlinePolled) {
      deadlinePolled = true;
      clearPollTimer();
      void poll({ force: true });
    }
  });

  // One announcement per phase edge (the page's lines are inserted text).
  const SPOKEN: Record<Phase, string> = {
    claiming: 'Connecting to your Mac.',
    waiting: 'Approve this phone on your Mac.',
    approved: 'Approved. Signing you in.',
    denied: 'The pairing was denied on the Mac.',
    expired: 'This pairing expired.',
    'not-tailnet': 'This phone isn’t on your tailnet.',
    throttled: 'Too many attempts.',
    invalid: 'This pairing code is invalid or was already used.',
    error: 'Couldn’t reach your Mac.',
  };
  $effect(() => announce(SPOKEN[phase], { assertive: phase !== 'claiming' && phase !== 'waiting' && phase !== 'approved' }));
  $effect(() => {
    if (phase === 'waiting' && reconnecting) {
      announce('Connection interrupted. Reconnecting to your Mac…');
    }
  });

  function checkReplacementCode(): void {
    const latest = loadPairState();
    if (!latest?.code || latest.code === activeCode) return;
    flowGen++;
    pollGen++;
    clearPollTimer();
    pollAbort?.abort();
    pollAbort = null;
    pollInFlight = false;
    pollAgain = false;
    pollFailures = 0;
    deadlinePolled = false;
    reconnecting = false;
    activeCode = latest.code;
    claimNonce = '';
    pairState = latest;
    void claim();
  }

  onMount(() => {
    const onHash = (): void => {
      // Router captures `#/pair/<code>` into pairState on hashchange; inspect on next microtask.
      queueMicrotask(checkReplacementCode);
    };
    const onVis = (): void => {
      checkReplacementCode();
      if (stopped || phase !== 'waiting') return;
      if (document.hidden) {
        clearPollTimer();
      } else {
        void poll();
      }
    };
    window.addEventListener('hashchange', onHash);
    window.addEventListener('focus', checkReplacementCode);
    document.addEventListener('visibilitychange', onVis);
    void claim();
    return () => {
      stopped = true;
      flowGen++;
      pollGen++;
      pollAbort?.abort();
      window.removeEventListener('hashchange', onHash);
      window.removeEventListener('focus', checkReplacementCode);
      document.removeEventListener('visibilitychange', onVis);
      clearPollTimer();
    };
  });
</script>

<main class="pair">
  <div class="pair-card">
    <div class="pair-mark"><Icon name="phone" size={24} /></div>
    <h1 class="pair-title">Pair with Otto</h1>

    {#if phase === 'claiming'}
      <p class="pair-dim">Connecting to your Mac…</p>
    {:else if phase === 'waiting'}
      <p class="pair-dim">Approve this phone on your Mac. Check both screens show the same code:</p>
      <div class="pair-code" aria-label="Confirmation code {pairState?.confirmCode ?? ''}">{pairState?.confirmCode ?? '——'}</div>
      <p class="pair-dim">
        <span class="spinner" aria-hidden="true"></span>
        {#if reconnecting}
          Reconnecting to your Mac…{left > 0 ? ` · ${left}s left` : ''}
        {:else}
          Waiting for approval{left > 0 ? ` · ${left}s` : ''}
        {/if}
      </p>
      {#if reconnecting}
        <button class="btn small" onclick={() => { clearPollTimer(); void poll({ force: true }); }}>Reconnect now</button>
      {/if}
      <p class="pair-hint">Didn’t start this? Don’t approve it on the Mac — the code expires on its own.</p>
    {:else if phase === 'approved'}
      <p class="pair-dim">Approved — signing you in…</p>
    {:else if phase === 'denied'}
      <p class="pair-err">The pairing was denied on the Mac.</p>
      <p class="pair-dim">Ask for a new code on the Mac (Settings → Phone access → Pair phone) and scan it again.</p>
    {:else if phase === 'expired'}
      <p class="pair-err">This pairing expired.</p>
      <p class="pair-dim">Codes last two minutes. Create a new one on the Mac and scan it again.</p>
    {:else if phase === 'not-tailnet'}
      <EmptyState
        tone="error"
        icon="warning"
        title="This phone isn’t on your tailnet"
        body="Open the Tailscale app, sign in to the same tailnet as your Mac, connect, then try again or scan a fresh code."
        actionLabel={pairState?.code || pairState?.pollSecret ? 'Try again' : undefined}
        onaction={pairState?.code || pairState?.pollSecret ? () => void claim() : undefined}
      />
    {:else if phase === 'throttled'}
      <EmptyState
        tone="error"
        icon="warning"
        title="Too many attempts"
        body={errorText ? `${errorText}. Try again after the wait or scan a fresh code from the Mac.` : 'Wait up to 10 minutes, then try again or scan a fresh code from the Mac.'}
        actionLabel={pairState?.code || pairState?.pollSecret ? 'Try again' : undefined}
        onaction={pairState?.code || pairState?.pollSecret ? () => void claim() : undefined}
      />
    {:else if phase === 'invalid'}
      <p class="pair-err">This pairing code is invalid or was already used.</p>
      <p class="pair-dim">Each code works once. Create a new one on the Mac and scan it again.</p>
    {:else}
      <EmptyState tone="error" icon="warning" title="Couldn’t reach your Mac" body={errorText} actionLabel="Try again" onaction={() => void claim()} />
    {/if}
  </div>
</main>

<style>
  .pair {
    min-height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px 16px;
    background: var(--bg);
    box-sizing: border-box;
  }
  .pair-card {
    width: 100%;
    max-width: 380px;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    text-align: center;
  }
  .pair-mark {
    color: var(--accent-text);
  }
  .pair-title {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
    color: var(--text);
  }
  .pair-dim {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    display: inline-flex;
    align-items: center;
    gap: 8px;
    justify-content: center;
    flex-wrap: wrap;
  }
  .pair-hint {
    margin: 8px 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pair-err {
    margin: 0;
    font-size: var(--fs-l);
    color: var(--danger);
  }
  .pair-code {
    font-family: var(--font-mono);
    font-size: var(--fs-hero);
    color: var(--text);
    padding-block: 8px;
  }
</style>
