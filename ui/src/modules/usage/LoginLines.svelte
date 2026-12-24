<script lang="ts">
  // One provider login in "What’s left": a line per plan window, the tightest
  // first. Numbers come from the CLIs themselves; a login Otto has nothing for
  // says so, with why, and so does a stale one. A percent is never shown
  // without its age (whatsLeft.ts keeps that rule).
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import type { AccountLimits } from '../../lib/api/types/usage-limits';
  import ClaudeCheckControls from './ClaudeCheckControls.svelte';
  import LeftRow from './LeftRow.svelte';
  import { barTone, creditsLine, limitSummary, meterLabel, usingCredits } from './limitsText';
  import { loginName, loginPlan, readNote, windowLeft, windowMain, windowNote, windowsWorstFirst } from './whatsLeft';

  let { login: a, stale, now }: { login: AccountLimits; stale: boolean; now: number } = $props();

  const known = $derived(a.status !== 'unknown');
  const windows = $derived(known ? windowsWorstFirst(a, now) : []);
  const summary = $derived(limitSummary(a, stale, now));
  const credits = $derived(creditsLine(a, stale, now));
  const onCredits = $derived(!stale && usingCredits(a, now));
  const plan = $derived(loginPlan(a));
  /** A failed check already says why in its own line. */
  const reason = $derived(a.check?.enabled && a.check.error ? '' : (a.reason ?? 'Otto has no reading for this login.'));
  let whyOpen = $state(false);
</script>

{#snippet name()}
  {#if hasProviderIcon(a.provider)}<ProviderIcon provider={a.provider} size={14} />{/if}
  <span class="login"><bdi class="acct-name">{loginName(a)}</bdi>{#if plan}{' '}<span class="plan">{plan}</span>{/if}</span>
{/snippet}
{#snippet check()}
  {#if a.provider === 'claude' && a.check}
    <ClaudeCheckControls row={a} check={a.check} {now} lastReadAt={limits.lastReadAt} onresp={(r) => limits.set(r)} />
  {/if}
{/snippet}

{#each windows as w, i (w.id)}
  {@const left = windowLeft(w, now)}
  {@const read = readNote(w.observed_at ?? a.taken_at, now)}
  {@const main = windowMain(w, now)}
  {@const when = windowNote(w, now)}
  <LeftRow name={i === 0 ? name : undefined} period={w.name} {main} testid="limits-window-{w.id}"
    meter={left === null ? undefined : { value: left, tone: barTone(left), faded: stale || w.active === false,
      label: meterLabel(a, w, main), text: [main, when, read].filter(Boolean).join('. ') }}
    noMeter={left === null ? meterLabel(a, w, main) : undefined} action={i === 0 ? check : undefined}>
    {#snippet note()}
      {when}{when && read ? '. ' : ''}{#if read}<span class:old={stale} data-testid={stale && i === 0 ? 'limits-stale' : undefined}
        title={stale ? 'This is a saved reading. Usage since then may have changed.' : undefined}>{read}</span>{/if}
    {/snippet}
  </LeftRow>
{:else}
  <LeftRow {name} period="" main={known ? 'No plan windows' : 'No reading yet'} action={check}>
    {#snippet note()}
      {#if reason}
        <button class="why" class:open={whyOpen} aria-expanded={whyOpen} title={reason} onclick={() => (whyOpen = !whyOpen)} data-testid="limits-unknown">{reason}</button>
      {/if}
    {/snippet}
  </LeftRow>
{/each}

{#if known}
  {#if stale && a.reason}<p class="line" data-testid="limits-stale-reason">{a.reason}</p>{/if}
  {#if onCredits}
    <!-- Used up, but turns go on and draw on credits: a warning, not "wait for the reset". -->
    <p class="line reached partial" data-testid="limits-credits" data-kind="credits"><Icon name="warning" size={12} /> {credits}</p>
  {:else if summary.kind !== 'none'}
    <!-- Partial: some model groups wait while others still run (warning, not danger). -->
    <p class="line reached" class:partial={summary.kind === 'partial'} data-testid="limits-reached" data-kind={summary.kind}><Icon name="warning" size={12} /> {summary.text}</p>
  {/if}
  {#if credits && !onCredits}<p class="line" data-testid="limits-credits">{credits}</p>{/if}
{/if}

<style>
  .login { min-inline-size: 0; overflow-wrap: anywhere; }
  .acct-name { font-weight: 600; }
  .plan { font-size: var(--fs-s); color: var(--text-dim); }
  .old { color: var(--warning); }
  .line {
    grid-column: 1 / -1;
    margin: 0;
    padding-block-end: var(--sp-3);
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .reached { display: flex; align-items: flex-start; gap: var(--sp-3); color: var(--danger); }
  .reached :global(svg) { flex-shrink: 0; margin-block-start: 2px; }
  .reached.partial { color: var(--warning); }
  .why {
    display: block;
    max-inline-size: 100%;
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .why.open { white-space: normal; }
  .why:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse) {
    .why { min-block-size: 44px; }
  }
  /* Nothing to hover on a phone: the reason is there in full. */
  @media (max-width: 640px) {
    .why { white-space: normal; }
  }
</style>
