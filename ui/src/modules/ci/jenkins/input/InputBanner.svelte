<script lang="ts">
  // "Waiting for input" banner for the build page (design ci-redesign §5):
  // what the build asks and where, with one action that opens the approval
  // dialog. Presentational — the host passes the steps it read with
  // `inputApi.pending` (once, when the build shows paused; no polling).
  import Icon from '../../../../lib/components/Icon.svelte';
  import type { JenkinsInputStep } from '../../../../lib/api/types';

  interface Props {
    /** The waiting steps (GitHub Actions: the environments waiting for a review). */
    inputs: Pick<JenkinsInputStep, 'id' | 'message' | 'stage' | 'production'>[];
    title?: string;
    /** Retain the inline action when the same review is primary in the toolbar. */
    primary?: boolean;
    onreview: (inputId: string) => void;
  }
  let { inputs, title = 'Waiting for input', primary = true, onreview }: Props = $props();
  const first = $derived(inputs[0]);
</script>

{#if first}
  <div class="banner" class:prod={first.production} data-testid="jk-input-banner">
    <Icon name="hand" size={14} />
    <span class="text">
      <strong>{title}</strong>
      <span class="msg">{first.message || first.id}{first.stage ? ` · ${first.stage}` : ''}{inputs.length > 1 ? ` · +${inputs.length - 1} more` : ''}</span>
    </span>
    <button type="button" class="btn" class:primary onclick={() => onreview(first.id)}>{first.production ? 'Review approval…' : 'Answer…'}</button>
  </div>
{/if}

<style>
  .banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .banner.prod {
    background: var(--danger-soft);
  }
  .text {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    gap: 6px;
    align-items: baseline;
  }
  .msg {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
  }
  @media (max-width: 640px), (pointer: coarse) {
    .banner :global(.btn) {
      min-block-size: 44px;
    }
    .text {
      flex-direction: column;
      gap: 0;
    }
  }
</style>
