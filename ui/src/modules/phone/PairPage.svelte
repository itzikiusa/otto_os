<script lang="ts">
  import { trackLocalEdits } from '../../lib/pwaEdits';
  // The phone side of pairing (`#/pair/<code>[/<next>]`, pre-auth). The router
  // captured the one-time code and stripped it from the URL. Claim it → show
  // the 6-digit comparison code the Mac also shows → wait for the person on
  // the Mac to approve → store the device token like a normal login token and
  // land on the requested route (a session or thread), signed in.
  import type { PhonePairReachabilityReq, PhonePairReachabilityResp } from '../../lib/api/types';
  import { onMount, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import PairFailureDiagnosis from './PairFailureDiagnosis.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { phoneApi } from '../../lib/api/phone';
  import { ApiError, api, getToken, setToken } from '../../lib/api/client';
  import { claimNonceFor, clearClaimNonce } from './claimNonce';
  import {
    forecastInvitationExpiry,
    formatHandoffDestination,
    loadLowPowerAutoPref,
    loadPairState,
    observePowerSignals,
    resolvePowerAwareProfile,
    savePairState,
    secondsLeft,
    validNext,
    type PairState,
    type PowerSignalsSnapshot,
  } from '../../lib/phonePair';
  import {
    classifyMacReachability,
    createRotationReadingPreserver,
    diagnoseQrPairingFailure,
    type QrPairingStageId,
  } from '../../lib/phone/mobileUx';
  import { explainMissingLightDestination } from '../../lib/phone/lightModeFlow';
  import { loadErrorText } from '../../lib/loadError';
  import { now } from '../../lib/stores/now.svelte';

  type Phase = 'claiming' | 'waiting' | 'approved' | 'denied' | 'expired' | 'not-tailnet' | 'invalid' | 'throttled' | 'error';

  const POLL_TIMEOUT_MS = 10_000;

  let pairState = $state<PairState | null>(loadPairState());
  let phase = $state<Phase>('claiming');
  let errorText = $state('');
  let lastHttpStatus = $state<number | null>(null);
  let failedStage = $state<QrPairingStageId | null>(null);
  let hadPollSecretAtFailure = $state(false);
  let reconnecting = $state(false);
  let mainEl = $state<HTMLElement | null>(null);
  let powerSignals = $state<PowerSignalsSnapshot>({
    batteryLevel: null,
    charging: null,
    reducedMotion: false,
    saveData: false,
  });
  let verifiedPeer = $state<{
    tailscaleLoggedIn: boolean;
    peerOnline: boolean;
    inNetworkMap: boolean;
    lastSeenAt?: string | null;
    offlineForSecs?: number | null;
  } | null>(null);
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
  const readingPreserver = createRotationReadingPreserver();
  $effect(() => trackLocalEdits('Phone pairing', () => ({ pending: phase === 'claiming' || phase === 'waiting' })));

  const left = $derived(secondsLeft(pairState?.expiresAt, now()));
  const powerProfile = $derived(
    loadLowPowerAutoPref()
      ? resolvePowerAwareProfile({
          batteryLevel: powerSignals.batteryLevel,
          charging: powerSignals.charging,
          reducedMotion: powerSignals.reducedMotion,
          saveData: powerSignals.saveData,
        })
      : resolvePowerAwareProfile({}),
  );
  const targetMachineName = $derived.by(() => {
    if (pairState?.handoff?.machineId) return pairState.handoff.machineId;
    if (typeof location !== 'undefined' && location.hostname && location.hostname !== '127.0.0.1' && location.hostname !== 'localhost') {
      return location.hostname.split('.')[0] || location.hostname;
    }
    return 'Paired Mac';
  });
  const destinationInfo = $derived.by(() => {
    const dest = pairState?.next ?? (pairState?.handoff ? `${pairState.handoff.entityKind === 'session' ? 'agents' : 'threads'}/${pairState.handoff.entityId}` : null);
    if (!dest) return null;
    const origin = typeof location !== 'undefined' ? location.origin : null;
    return explainMissingLightDestination(dest, pairState?.handoff?.workspaceId ?? null, origin);
  });
  const expiryForecast = $derived(
    (phase === 'claiming' || phase === 'waiting') && pairState?.expiresAt
      ? forecastInvitationExpiry(pairState.expiresAt, now(), 90, { authoritativeExpired: false })
      : null,
  );
  const failureDiagnosis = $derived(
    phase === 'not-tailnet' || phase === 'invalid' || phase === 'denied' || phase === 'expired' || phase === 'error' || phase === 'throttled'
      ? diagnoseQrPairingFailure({
          phase,
          httpStatus: lastHttpStatus,
          hasCode: Boolean(pairState?.code),
          hasPollSecret: Boolean(pairState?.pollSecret),
          failedStage,
          hadPollSecret: hadPollSecretAtFailure,
          reconnecting,
          detail: errorText,
        })
      : null,
  );
  // OT-36.05: use verified peer observations when available; otherwise report
  // uncertain reachability and retry guidance rather than guessing sleep from pollFailures.
  const reachabilityHint = $derived(
    reconnecting || phase === 'error'
      ? classifyMacReachability(
          verifiedPeer
            ? {
                tailscaleLoggedIn: verifiedPeer.tailscaleLoggedIn,
                hasVerifiedPeerFacts: true,
                peerOnline: verifiedPeer.peerOnline,
                inNetworkMap: verifiedPeer.inNetworkMap,
                machineName: targetMachineName,
                lastSeenAt: verifiedPeer.lastSeenAt ?? null,
                offlineForSecs: verifiedPeer.offlineForSecs ?? null,
                networkError: errorText || null,
              }
            : {
                hasVerifiedPeerFacts: false,
                machineName: targetMachineName,
                networkError: errorText || null,
              },
        )
      : null,
  );

  let reachabilityFetching = false;
  async function refreshVerifiedPeer(): Promise<void> {
    if (stopped || reachabilityFetching) return;
    const s = pairState;
    const peerName = targetMachineName;
    reachabilityFetching = true;
    try {
      if (s?.pairingId && s.pollSecret && typeof fetch === 'function') {
        const resp = await fetch('/api/v1/phone/pair/reachability', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            pairing_id: s.pairingId,
            poll_secret: s.pollSecret,
            peer: peerName,
            error: errorText || undefined,
          } satisfies PhonePairReachabilityReq),
        });
        if (resp.ok) {
          const data = await resp.json() as PhonePairReachabilityResp;
          if (!stopped && typeof data.tailscale_logged_in === 'boolean') {
            verifiedPeer = {
              tailscaleLoggedIn: data.tailscale_logged_in,
              peerOnline: Boolean(data.peer_online),
              inNetworkMap: Boolean(data.in_network_map),
              lastSeenAt: data.last_seen_at ?? null,
              offlineForSecs: data.offline_for_secs ?? null,
            };
            return;
          }
        }
      } else if (typeof getToken === 'function' && getToken() && typeof api !== 'undefined' && typeof api.bg?.get === 'function') {
        const res = await api.bg.get<{
          kind?: string;
          last_seen_at?: string | null;
          offline_for_secs?: number | null;
        }>(`/phone/reachability?peer=${encodeURIComponent(peerName)}`);
        if (!stopped && res && res.kind && res.kind !== 'unknown') {
          verifiedPeer = {
            tailscaleLoggedIn: res.kind !== 'tailscale_offline',
            peerOnline: res.kind === 'reachable',
            inNetworkMap: res.kind !== 'unreachable' && res.kind !== 'tailscale_offline',
            lastSeenAt: res.last_seen_at ?? null,
            offlineForSecs: res.offline_for_secs ?? null,
          };
          return;
        }
      }
      if (!stopped) verifiedPeer = null;
    } catch {
      // Keep unknown fallback when daemon/peer observations are unreachable (OT-36.05).
      if (!stopped) verifiedPeer = null;
    } finally {
      reachabilityFetching = false;
    }
  }

  $effect(() => {
    if (reconnecting || phase === 'error') {
      void refreshVerifiedPeer();
    } else if (phase === 'waiting' && !reconnecting) {
      verifiedPeer = null;
    }
  });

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
    const baseMs = powerProfile.pairPollMs;
    const delay = pollFailures > 0 ? Math.min(12_000, baseMs * 2 ** Math.min(pollFailures, 3)) : baseMs;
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
      // The code is spent: keep only the poll handle and any bound task handoff.
      persist({
        code: null,
        next: s.next,
        pairingId: r.pairing_id,
        pollSecret: r.poll_secret,
        confirmCode: r.confirm_code,
        expiresAt: r.expires_at,
        ...(s.handoff ? { handoff: s.handoff } : {}),
      });
      claimNonce = '';
      clearClaimNonce();
      pollFailures = 0;
      deadlinePolled = false;
      reconnecting = false;
      failedStage = null;
      hadPollSecretAtFailure = false;
      phase = 'waiting';
      void poll({ force: true });
    } catch (e) {
      if (stopped || myFlow !== flowGen) return;
      if (typeof lastHttpStatus !== 'undefined') lastHttpStatus = e instanceof ApiError ? e.status : null;
      // Codex UX #129: only clear the one-time code on permanent rejection
      // (invalid / already used / expired). Preserve it on transient errors,
      // 429 throttle, or not-tailnet so Try again can re-claim without a new QR scan.
      if (e instanceof ApiError && (e.status === 404 || e.status === 410 || e.status === 409)) {
        failedStage = 'claim';
        hadPollSecretAtFailure = false;
        persist(null);
        claimNonce = '';
        clearClaimNonce();
        phase = 'invalid';
      } else if (e instanceof ApiError && e.status === 403) {
        failedStage = 'tailnet';
        hadPollSecretAtFailure = false;
        phase = 'not-tailnet';
      } else if (e instanceof ApiError && e.status === 429) {
        failedStage = 'claim';
        hadPollSecretAtFailure = false;
        errorText = e.message;
        phase = 'throttled';
      } else {
        failedStage = 'claim';
        hadPollSecretAtFailure = false;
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
        const baseDest = validNext(r.next ?? s.next) ?? '';
        const dest = s.handoff && typeof formatHandoffDestination === 'function'
          ? formatHandoffDestination(baseDest, s.handoff)
          : baseDest;
        persist(null);
        setToken(r.token);
        history.replaceState(null, '', `#/${dest}`);
        location.reload();
        return;
      }
      if (r.status === 'denied' || r.status === 'expired') {
        clearPollTimer();
        // OT-36.23: record the failing stage BEFORE discarding credentials so
        // approval-stage expiry never falls back to a claim-stage diagnosis.
        if (typeof failedStage !== 'undefined') failedStage = 'approval';
        if (typeof hadPollSecretAtFailure !== 'undefined') hadPollSecretAtFailure = true;
        if (typeof lastHttpStatus !== 'undefined') lastHttpStatus = null;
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
        if (typeof failedStage !== 'undefined') failedStage = 'approval';
        if (typeof hadPollSecretAtFailure !== 'undefined') hadPollSecretAtFailure = true;
        if (typeof lastHttpStatus !== 'undefined') lastHttpStatus = e.status;
        persist(null);
        reconnecting = false;
        phase = 'expired';
        return;
      }
      if (e instanceof ApiError && e.status === 403) {
        clearPollTimer();
        if (typeof failedStage !== 'undefined') failedStage = 'tailnet';
        if (typeof hadPollSecretAtFailure !== 'undefined') hadPollSecretAtFailure = true;
        if (typeof lastHttpStatus !== 'undefined') lastHttpStatus = 403;
        reconnecting = false;
        phase = 'not-tailnet';
        return;
      }
      if (e instanceof ApiError && e.status === 429) {
        clearPollTimer();
        if (typeof failedStage !== 'undefined') failedStage = 'collect';
        if (typeof hadPollSecretAtFailure !== 'undefined') hadPollSecretAtFailure = true;
        if (typeof lastHttpStatus !== 'undefined') lastHttpStatus = 429;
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

  // OT-36.20: dynamically reschedule the live poll timer whenever battery,
  // Data Saver, or reduced-motion state enters/exits low-power mode mid-pairing.
  let appliedPollMs = 0;
  $effect(() => {
    const nextMs = powerProfile.pairPollMs;
    if (phase === 'waiting' && appliedPollMs !== 0 && nextMs !== appliedPollMs && timer !== null) {
      schedulePoll();
    }
    appliedPollMs = nextMs;
  });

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
    const stopPower = observePowerSignals((snap) => {
      powerSignals = snap;
    });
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
    const onBeforeRotate = (): void => {
      if (!mainEl) return;
      readingPreserver.capture({
        scrollTop: mainEl.scrollTop,
        scrollHeight: mainEl.scrollHeight,
        clientHeight: mainEl.clientHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      });
    };
    const onAfterRotate = (): void => {
      if (!mainEl || !readingPreserver.snapshot) return;
      const host = {
        get scrollTop() { return mainEl?.scrollTop ?? 0; },
        set scrollTop(v: number) { if (mainEl) mainEl.scrollTop = v; },
        scrollHeight: mainEl.scrollHeight,
        clientHeight: mainEl.clientHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      };
      // OT-36.11: restore consumes the snapshot once after reflow so later
      // keyboard or browser resizes preserve the user's new reading location.
      readingPreserver.restore(host);
    };
    window.addEventListener('orientationchange', onBeforeRotate);
    window.addEventListener('resize', onAfterRotate);
    window.addEventListener('hashchange', onHash);
    window.addEventListener('focus', checkReplacementCode);
    document.addEventListener('visibilitychange', onVis);
    void claim();
    return () => {
      stopped = true;
      flowGen++;
      pollGen++;
      pollAbort?.abort();
      stopPower();
      readingPreserver.clear();
      window.removeEventListener('orientationchange', onBeforeRotate);
      window.removeEventListener('resize', onAfterRotate);
      window.removeEventListener('hashchange', onHash);
      window.removeEventListener('focus', checkReplacementCode);
      document.removeEventListener('visibilitychange', onVis);
      clearPollTimer();
    };
  });
</script>

<main class="pair" bind:this={mainEl}>
  <div class="pair-card">
    <div class="pair-mark"><Icon name="phone" size={24} /></div>
    <h1 class="pair-title">Pair with Otto</h1>
    <div class="pair-badges">
      <Badge tone="info" label={targetMachineName} />
      {#if powerProfile.lowPower}
        <Badge tone="warn" label="Low-power polling" />
      {/if}
    </div>

    {#if pairState?.handoff}
      <p class="pair-handoff">
        Resuming <span class="mono" dir="ltr">{pairState.handoff.entityKind}/{pairState.handoff.entityId}</span>
        · workspace <span class="mono" dir="ltr">{pairState.handoff.workspaceId}</span>
        · rev <span class="mono" dir="ltr">{pairState.handoff.revision}</span>
      </p>
    {/if}

    {#if destinationInfo?.missing}
      <p class="pair-hint">
        Opens <span class="mono" dir="ltr">{destinationInfo.moduleTitle}</span> in a temporary full-mode visit after sign-in.
      </p>
    {/if}

    {#if expiryForecast?.atRisk && expiryForecast.warning}
      <p class="pair-warn">
        <Icon name="clock" size={13} />
        <span>{expiryForecast.warning}</span>
      </p>
    {/if}

    {#if phase === 'claiming'}
      <p class="pair-dim">Connecting to {targetMachineName}…</p>
    {:else if phase === 'waiting'}
      <p class="pair-dim">Approve this phone on {targetMachineName}. Check both screens show the same code:</p>
      <div class="pair-code" aria-label="Confirmation code {pairState?.confirmCode ?? ''}">{pairState?.confirmCode ?? '——'}</div>
      <p class="pair-dim">
        {#if powerProfile.animationsEnabled}
          <span class="spinner" aria-hidden="true"></span>
        {/if}
        {#if reconnecting}
          Reconnecting to {targetMachineName}…{left > 0 ? ` · ${left}s left` : ''}
        {:else}
          Waiting for approval{left > 0 ? ` · ${left}s` : ''}
        {/if}
      </p>
      {#if reconnecting && reachabilityHint}
        <div class="pair-reach">
          <strong>{reachabilityHint.title}</strong>
          <p class="pair-dim">{reachabilityHint.explanation}</p>
          <p class="pair-hint">{reachabilityHint.remediation}</p>
        </div>
        <button class="btn small pair-touch" onclick={() => { clearPollTimer(); void poll({ force: true }); }}>Reconnect now</button>
      {/if}
      <p class="pair-hint">Didn’t start this? Don’t approve it on the Mac — the code expires on its own.</p>
    {:else if phase === 'approved'}
      <p class="pair-dim">Approved on {targetMachineName} — signing you in…</p>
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

    {#if failureDiagnosis}
      <PairFailureDiagnosis diagnosis={failureDiagnosis} />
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
  .pair-handoff {
    margin: 0;
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    border: 1px solid var(--separator);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .pair-badges {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .pair-warn {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
    text-align: start;
    line-height: 1.4;
  }
  .pair-warn :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .pair-reach {
    inline-size: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-4);
    border-radius: var(--radius-m);
    border: 1px solid var(--separator);
    background: var(--surface-2);
    text-align: start;
    box-sizing: border-box;
  }
  .pair-reach strong {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .pair-touch {
    min-block-size: var(--hit-min);
  }
</style>
