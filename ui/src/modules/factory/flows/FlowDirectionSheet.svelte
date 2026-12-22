<script lang="ts">
  import type { ThreadFlowRun } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { run, onclose }: { run: ThreadFlowRun; onclose: () => void } = $props();
  let message = $state('');
  let rethink = $state(false);
  let busy = $state(false);
  let error = $state('');
  const bytes = $derived(new TextEncoder().encode(message.trim()).length);
  const limit = $derived((run.directions?.length ?? 0) >= 12);
  const example = $derived(run.config.capture_before_after
    ? 'Prioritize cold startup. Keep the same inputs and report warm startup separately.'
    : 'Prioritize the smallest end-to-end example. Show the input, observed output and any failing checks.');
  async function apply(): Promise<void> {
    if (busy || !bytes || bytes > 2000 || limit) return;
    busy = true;
    error = '';
    try {
      await threadFlows.direct(run.id, message.trim(), rethink);
      toasts.info(rethink ? 'Paused. Resume to rethink remaining work.' : 'Direction saved for future turns.');
      onclose();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Redirect this run" width={520} {onclose} dismissable={!busy} dirty={!!message.trim()}>
  <div class="direction" data-testid="flow-direction">
    <strong dir="auto">{run.title}</strong>
    <label>What should change?
      <textarea class="input" rows="4" dir="auto" placeholder={example} bind:value={message} disabled={busy} data-testid="flow-direction-text"></textarea>
    </label>
    <div class="count-row">
      <button class="btn small ghost" type="button" disabled={busy || !!message} onclick={() => message = example}>Use example</button>
      <span class:excess={bytes > 2000}>{bytes} / 2,000 bytes</span>
    </div>
    <label class="choice">
      <input type="checkbox" bind:checked={rethink} disabled={busy} data-testid="flow-rethink" />
      Pause and rethink the approach
    </label>
    <p>{rethink
      ? 'Interrupt current turns. On resume the planner revises the approach before work continues. Completed tasks and file boundaries stay in place.'
      : 'New agent turns will receive this direction. Turns already running will finish with their current instructions.'}</p>
    {#if error || limit}
      {@const detail = limit ? 'This run has reached its limit of 12 directions.' : error}
      <p class="excess" use:announceShown={detail}>{detail}</p>
    {/if}
  </div>
  {#snippet footer()}
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={busy || !bytes || bytes > 2000 || limit} onclick={apply} data-testid="flow-direct-submit">
      {busy ? 'Saving…' : rethink ? 'Pause & rethink' : 'Guide next turns'}
    </button>
  {/snippet}
</Modal>

<style>
  .direction { display: grid; gap: 12px; overflow-wrap: anywhere; }
  .count-row, .choice { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .count-row { justify-content: space-between; font-size: var(--fs-xs); color: var(--text-dim); }
  textarea { display: block; inline-size: 100%; margin-block-start: 6px; resize: vertical; }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .excess { color: var(--danger); }
</style>
