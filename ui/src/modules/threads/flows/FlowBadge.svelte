<script lang="ts">
  // One semantic status pill (flowModel.ts tones → tokens.css pairs).
  import type { StatusMeta } from './flowModel';

  interface Props {
    meta: StatusMeta;
    /** Overrides the label (counts, severities). */
    text?: string;
    testid?: string;
  }
  let { meta, text, testid }: Props = $props();
</script>

<span class="fb fb-{meta.tone}" class:fb-pulse={meta.pulse} data-tone={meta.tone} data-testid={testid}>{text ?? meta.label}</span>

<style>
  .fb {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
    block-size: 18px;
    padding-inline: 8px;
    border: 1px solid transparent;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 500;
    line-height: 1;
    white-space: nowrap;
  }
  .fb-neutral {
    background: var(--surface-2);
    color: var(--text-dim);
    border-color: var(--border);
  }
  .fb-muted {
    background: var(--surface-2);
    color: var(--text-dim);
    text-decoration: line-through;
  }
  .fb-info {
    background: var(--info-soft);
    color: var(--info);
  }
  .fb-warning {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .fb-accent {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .fb-danger {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .fb-success {
    background: var(--success-soft);
    color: var(--success);
  }
  .fb-pulse {
    border-color: var(--accent-solid);
    animation: otto-pulse 1.6s ease-in-out infinite alternate;
  }
  .fb-info.fb-pulse {
    border-color: var(--info);
  }
  @media (prefers-reduced-motion: reduce) {
    .fb-pulse {
      animation: none;
    }
  }
</style>
