<script lang="ts">
  // The log's input block (design ci-redesign §5 / jlogui): the line where the
  // build paused, as a small card with one action that opens the approval
  // dialog. `answered` shows a settled step (no action).
  import Icon from '../../../../lib/components/Icon.svelte';

  interface Props {
    message: string;
    /** Still waiting: the card offers the dialog. */
    waiting?: boolean;
    production?: boolean;
    /** e.g. "Approved by …" / "Aborted by …", from the log line. */
    answered?: string;
    onreview?: () => void;
  }
  let { message, waiting = false, production = false, answered, onreview }: Props = $props();
</script>

<div class="jk-icard" class:waiting class:prod={waiting && production} data-testid="jk-input-card">
  <Icon name={waiting ? 'hand' : 'check'} size={14} />
  <span class="text">
    <span class="kind">Input</span>
    <span class="msg">{message}</span>
    {#if answered}<span class="dim">{answered}</span>{/if}
  </span>
  {#if waiting && onreview}
    <button type="button" class="btn" onclick={onreview}>{production ? 'Review approval…' : 'Answer…'}</button>
  {/if}
</div>

<style>
  .jk-icard {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-block: 4px;
    padding: 6px 10px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
  }
  .jk-icard.waiting {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .jk-icard.prod {
    border-color: var(--danger);
    background: var(--danger-soft);
  }
  .text {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: baseline;
  }
  .kind {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .msg {
    overflow-wrap: anywhere;
  }
  .dim {
    color: var(--text-dim);
  }
  @media (max-width: 640px), (pointer: coarse) {
    .jk-icard :global(.btn) {
      min-block-size: 44px;
    }
  }
</style>
