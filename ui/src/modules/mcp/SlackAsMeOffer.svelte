<script lang="ts">
  // On a waiting Slack request that acts as the person: the broad choice of
  // the tool's Details, one click away. It changes future calls only; this
  // request still needs its own decision.
  import { tick } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { allowAsMe, confirmAsMe, isReaction, slackAccounts } from './slackAsMe';

  let { tool, team }: { tool: string; team: string } = $props();
  let busy = $state(false);
  let saved = $state(false);
  let outcome = $state<HTMLElement>();
  const name = $derived(`otto.${tool.replace(/^otto\./, '')}`);
  const verb = $derived(isReaction(tool) ? 'react' : 'send');

  async function allow(): Promise<void> {
    const me = auth.me?.id;
    if (busy || !me) return;
    busy = true;
    try {
      const account = (await slackAccounts()).find((a) => a.team_id === team);
      if (!account) {
        toasts.error('Connect your Slack account first', 'Open Settings → Channels → Act as me in Slack.');
        return;
      }
      if (!(await confirmAsMe(name, account))) return;
      await allowAsMe(name, account, me);
      saved = true;
      // The button is gone: keep the keyboard on what replaced it.
      await tick();
      outcome?.focus();
    } catch (e) {
      toastError('Couldn’t save the permission', e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="offer" data-testid="slack-as-me-offer">
  {#if !saved}
    <button type="button" class="btn small" disabled={busy} onclick={() => void allow()}>Always {verb} as you without asking…</button>
    <span>Every channel and direct message, from now on. A personal agent’s own rules still apply.</span>
  {/if}
  <span role="status" tabindex="-1" bind:this={outcome}>{saved ? `Agents now ${verb} as you without asking. This request still needs your decision.` : ''}</span>
</div>

<style>
  .offer { margin-block-start: var(--sp-4); display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3) var(--sp-4); color: var(--text-dim); font-size: var(--fs-s); }
  @media (pointer: coarse) { button { min-block-size: 44px; } }
</style>
