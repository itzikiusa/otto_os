<script lang="ts">
  // The recording state, on every page while a recording is on (mounted on
  // document.body by recorder.svelte.ts, gone the moment it ends). Red dot
  // and words, never colour alone; Pause/Resume, Stop and Discard are always
  // one click away. Announces state changes politely.
  import Icon from '../../../lib/components/Icon.svelte';
  import { describeAction } from './recordingModel';
  import type { recorder as Recorder } from './recorder.svelte';

  let { recorder }: { recorder: typeof Recorder } = $props();
  const count = $derived(recorder.actions.length);
  const last = $derived(recorder.actions.at(-1));
  const label = $derived(recorder.state === 'paused' ? 'Recording paused' : 'Recording');
</script>

<div class="rec-bar" class:paused={recorder.state === 'paused'} data-state={recorder.state} role="region" aria-label="Workflow recording" data-testid="wf-rec-bar">
  <span class="rec-dot" aria-hidden="true"></span>
  <span class="rec-text" role="status" aria-live="polite">
    <strong>{label}</strong>
    <span class="rec-count" data-testid="wf-rec-count">{count} {count === 1 ? 'action' : 'actions'}</span>
    {#if recorder.note}<span class="rec-note">{recorder.note}</span>
    {:else if last}<span class="rec-last" title={describeAction(last)}>· {describeAction(last)}</span>{/if}
  </span>
  {#if recorder.state === 'paused'}
    <button type="button" class="btn small" onclick={() => recorder.resume()}><Icon name="play" size={12} /> Resume</button>
  {:else}
    <button type="button" class="btn small" onclick={() => recorder.pause()}><Icon name="pause" size={12} /> Pause</button>
  {/if}
  <button type="button" class="btn small primary" onclick={() => void recorder.stop()}><Icon name="stop" size={12} /> Stop</button>
  <button type="button" class="btn small ghost" onclick={() => void recorder.discard()}><Icon name="trash" size={12} /> Discard</button>
</div>

<style>
  .rec-bar {
    position: fixed;
    inset-block-end: calc(var(--chrome-row-h) + var(--safe-bottom) + var(--sp-2));
    inset-inline-start: 50%;
    transform: translateX(-50%);
    z-index: calc(var(--z-floating-bar) + 1);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: center;
    gap: var(--sp-3);
    inline-size: max-content;
    max-inline-size: calc(100vw - 2 * var(--sp-4));
    max-block-size: calc(100dvh - var(--mobile-bottomnav-h) - var(--safe-bottom) - var(--safe-top) - var(--sp-5));
    overflow-y: auto;
    padding: var(--sp-2) var(--sp-4);
    border: 2px solid var(--danger);
    border-radius: var(--radius-l);
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--glass-shadow);
    font-size: var(--fs-s);
  }
  :global([dir='rtl']) .rec-bar {
    transform: translateX(50%);
  }
  .rec-bar.paused {
    border-color: var(--warning);
  }
  .rec-dot {
    flex: none;
    inline-size: 10px;
    block-size: 10px;
    border-radius: 50%;
    background: var(--danger);
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  .paused .rec-dot {
    background: var(--warning);
    animation: none;
  }
  @media (prefers-reduced-motion: reduce) {
    .rec-dot {
      animation: none;
    }
  }
  .rec-text {
    display: flex;
    align-items: baseline;
    gap: var(--sp-2);
    min-inline-size: 0;
    max-inline-size: 360px;
  }
  .rec-count {
    color: var(--text-dim);
    white-space: nowrap;
  }
  .rec-last,
  .rec-note {
    overflow: hidden;
    color: var(--text-dim);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rec-note {
    color: var(--warning);
    white-space: normal;
  }
  @media (max-width: 640px) {
    .rec-bar {
      inset-block-end: calc(var(--mobile-bottomnav-h) + var(--safe-bottom) + var(--sp-2));
      inline-size: calc(100vw - var(--sp-4) * 2);
      gap: var(--sp-2);
      padding: var(--sp-2);
    }
    .rec-text {
      flex: 1 1 calc(100% - 24px);
      flex-wrap: wrap;
      max-inline-size: none;
      row-gap: var(--sp-1);
    }
    .rec-last, .rec-note { flex-basis: 100%; }
    .rec-bar button { min-block-size: var(--hit-min); }
  }
</style>
