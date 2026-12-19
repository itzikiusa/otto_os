<script lang="ts">
  // The composer line of a thread whose last turn hit its provider's usage
  // limit (usageLimit.ts): when it resets, "Resume at reset" (the daemon
  // sends a short continue at that time, once — kept on the thread, so a
  // restart or another device keeps it; Cancel clears it) and "Continue with
  // <other provider>" (arms the switch, providerSwitch.ts). With no known
  // reset time it says so and offers only the switch.
  import { untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { MessageAttachment, ResumeAtReq, RuntimeSession } from '../../../lib/api/types';
  import type { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { restoreFailedTurnToDraft } from './runtimeRetryRestore';
  import { agentProviders, harnessLabel, isRuntimeProvider, orderThreadHarnesses, providerReadiness } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { limits } from '../../../lib/stores/usageLimits.svelte';
  import { toastError } from '../../../lib/toastError';
  import { armSwitch, switchTargets } from './providerSwitch';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { resetClock, resetFromLimits, resetFromText } from './usageLimit';

  interface Props {
    sessionId: string;
    /** The thread's runtime provider (`claude`, `codex`, `gemini`, …). */
    provider: string;
    /** The provider's own words (they may say when it resets). */
    detail: string;
    completedAt?: string | null;
    draft: ReturnType<typeof runtimeDrafts.for>;
    onfocus: () => void;
    /** The prompt the limited turn carried: "Continue with" brings it back. */
    retryText?: string;
    retryPlan?: boolean;
    retryAttachments?: readonly MessageAttachment[];
  }
  let { sessionId, provider, detail, completedAt, draft, onfocus, retryText = '', retryPlan, retryAttachments }: Props = $props();

  // A relative wait belongs to the failed turn, even after a restart.
  const fromText = $derived(resetFromText(detail, Date.now(), completedAt));
  // Only when the error does not say: the shared usage-meter poller (visible-only).
  $effect(() => (fromText === null ? untrack(() => limits.mount()) : undefined));
  const session = $derived(runtimeThreads.get(sessionId));
  const accountId = $derived(typeof session?.meta?.account_id === 'string' ? session.meta.account_id : null);
  const deadline = $derived(fromText ?? (session ? resetFromLimits(limits.data?.accounts, provider, limits.now, accountId) : null));
  let now = $state(Date.now());
  $effect(() => {
    if (deadline === null) return;
    const wait = deadline - Date.now();
    if (wait <= 0) { now = Date.now(); return; }
    const timer = setTimeout(() => { now = Date.now(); }, Math.min(wait, 2_147_483_647));
    return () => clearTimeout(timer);
  });
  const reset = $derived(deadline !== null && deadline > now ? deadline : null);
  const armedRaw = $derived(session?.meta?.resume_at);
  const armed = $derived(typeof armedRaw === 'string' && Date.parse(armedRaw) > 0 ? Date.parse(armedRaw) : null);
  const other = $derived(
    switchTargets(provider, orderThreadHarnesses(agentProviders()), (p) => isRuntimeProvider(p, auth.meta) && providerReadiness(p).available)[1] ?? null, // [0] is its own
  );
  const name = $derived(harnessLabel(provider));
  const line = $derived(
    armed ? `${name} limit reached · resumes at ${resetClock(armed, Date.now())}` : `${name} limit reached · ${reset ? `resets ${resetClock(reset, Date.now())}` : 'reset time unknown'}`,
  );
  let busy = $state(false);

  /** Arm the switch and bring the limited turn's prompt back into an empty
   *  composer, so the person only presses Send (nothing is retyped). */
  async function continueElsewhere(to: string): Promise<void> {
    if (busy || draft.sending || draft.reopening || draft.restoringTurn || draft.recovered === false) return;
    armSwitch(draft, provider, to);
    const empty = () => !draft.pendingAttachments && !draft.text.trim() && !draft.images.length && !draft.context.length;
    if (!empty() || !(retryText || retryAttachments?.length)) return onfocus();
    busy = true;
    try {
      await restoreFailedTurnToDraft({
        sessionId, draft, text: retryText, plan: retryPlan, attachments: retryAttachments, focusComposer: onfocus,
        canRestore: () => empty() && !draft.sending && draft.provider === to,
      });
    } finally {
      busy = false;
    }
  }

  async function setResume(at: number | null): Promise<void> {
    if (busy) return;
    const dt = at != null ? new Date(at) : null;
    if (at != null && (!dt || Number.isNaN(dt.getTime()))) {
      toastError('Couldn’t schedule the resume', new Error('Invalid reset timestamp'));
      return;
    }
    const targetSession = sessionId;
    busy = true;
    try {
      const s = await api.post<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(targetSession)}/resume-at`, { at: dt ? dt.toISOString() : null } satisfies ResumeAtReq);
      runtimeThreads.patchMeta(targetSession, s.meta ?? null);
    } catch (e) {
      toastError(at ? 'Couldn’t schedule the resume' : 'Couldn’t cancel the resume', e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="ul" data-testid="runtime-usage-limit" data-armed={armed ? 'true' : undefined} role="status">
  <span class="ul-line" dir="auto">{line}</span>
  {#if armed}
    <button type="button" class="btn small ghost" disabled={busy} onclick={() => void setResume(null)}>Cancel</button>
  {:else}
    {#if reset}
      <button type="button" class="btn small" disabled={busy} data-testid="runtime-resume-at-reset" onclick={() => void setResume(reset)}>Resume at reset</button>
    {/if}
    {#if other}
      <button type="button" class="btn small ghost" disabled={busy || draft.sending || draft.reopening || draft.restoringTurn || !draft.recovered} data-testid="runtime-limit-switch" onclick={() => void continueElsewhere(other)}>Continue with {harnessLabel(other)}</button>
    {/if}
  {/if}
</div>

<style>
  .ul {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .ul-line {
    flex: 1 1 auto;
    min-inline-size: 0;
    color: var(--warning);
  }
  @media (pointer: coarse) {
    .ul :global(.btn) {
      min-block-size: 44px;
    }
  }
</style>
