<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { failureView } from './turnFailure';

  let { message, agent, onrecover, onretry }: {
    message: string;
    agent: string;
    onrecover?: () => void;
    onretry?: () => void;
  } = $props();
  const failure = $derived(failureView({ class: '', message }, agent));
  const canRecover = $derived(failure.cause === 'resume' || failure.cause === 'context_full');
</script>

<div class="rt-banner" use:announceShown={{ text: message, assertive: true }}>
  <Icon name="warning" size={13} />
  <span class="rt-banner-text" dir="auto">{message}</span>
  {#if canRecover && onrecover}
    <button type="button" class="btn small" onclick={onrecover}>Start fresh…</button>
  {/if}
  {#if onretry}
    <button type="button" class="btn small ghost" onclick={onretry}>Resend</button>
  {/if}
</div>

<style>
  .rt-banner { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin: 0; padding: 6px 10px; border-radius: var(--radius-m); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .rt-banner-text { flex: 1 1 12em; min-inline-size: 0; max-block-size: min(20dvh, 140px); overflow-y: auto; }
</style>
