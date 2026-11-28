<script lang="ts" module>
  export type GlyphStatus = 'success' | 'failed' | 'needs' | 'question' | 'approval' | 'running' | 'queued' | 'idle';
</script>

<script lang="ts">
  // A row's leading state (sidebars redesign "Status glyphs"): a 16 px filled
  // circle in the tone with a --knock mark (success ✓, failed ✕, needs !,
  // question ?, approval shield), a spinning ring for running (static under
  // reduced motion), a clock for queued and a dashed ring for idle / disabled.
  // A glyph never stands alone — the row's meta line or trailing word says the
  // same — so it is hidden from assistive tech.
  let { status, size = 16 }: { status: GlyphStatus; size?: number } = $props();
</script>

{#if status === 'running'}
  <!-- The global .spinner (static under reduced motion), in the running tones. -->
  <span class="spinner sg-running" style:--spinner-size="{size - 2}px" aria-hidden="true"></span>
{:else}
<svg class="status-glyph sg-{status}" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
  {#if status === 'queued'}
    <circle class="sg-line" cx="8" cy="8" r="6.25" />
    <path class="sg-line" d="M8 4.75V8l2.25 1.5" />
  {:else if status === 'idle'}
    <circle class="sg-line sg-dash" cx="8" cy="8" r="6.25" />
  {:else}
    <circle class="sg-disc" cx="8" cy="8" r="7" />
    {#if status === 'success'}
      <path class="sg-knock" d="M5 8.3l2 2 4-4.3" />
    {:else if status === 'failed'}
      <path class="sg-knock" d="M5.7 5.7l4.6 4.6M10.3 5.7l-4.6 4.6" />
    {:else if status === 'needs'}
      <path class="sg-knock" d="M8 4.6v4" /><circle class="sg-dot" cx="8" cy="11.2" r="0.95" />
    {:else if status === 'question'}
      <path class="sg-knock" d="M6.3 6.3a1.75 1.75 0 1 1 2.5 1.6c-.5.25-.8.6-.8 1.15v.2" /><circle class="sg-dot" cx="8" cy="11.4" r="0.9" />
    {:else}
      <path class="sg-dot" d="M8 4.2l3 1.1v2.3c0 1.9-1.3 3.4-3 4.1-1.7-.7-3-2.2-3-4.1V5.3z" />
    {/if}
  {/if}
</svg>
{/if}

<style>
  .status-glyph {
    flex: none;
    display: block;
  }
  .sg-disc {
    fill: var(--text-dim);
  }
  .sg-success .sg-disc {
    fill: var(--success);
  }
  .sg-failed .sg-disc {
    fill: var(--danger);
  }
  :is(.sg-needs, .sg-question, .sg-approval) .sg-disc {
    fill: var(--warning);
  }
  .sg-knock {
    fill: none;
    stroke: var(--knock);
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .sg-dot {
    fill: var(--knock);
  }
  .sg-line {
    fill: none;
    stroke: var(--text-dim);
    stroke-width: 1.3;
    stroke-linecap: round;
  }
  .sg-dash {
    stroke-dasharray: 2.2 2;
  }
  .sg-running {
    margin: 1px;
    border-color: var(--run-track);
    border-block-start-color: var(--status-working);
  }
</style>
