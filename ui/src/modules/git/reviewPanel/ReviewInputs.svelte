<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  let {
    attachedIssue = $bindable(),
    reviewContext = $bindable(),
    openJiraPicker,
  }: {
    attachedIssue: { account_id: string; key: string; summary: string } | null;
    reviewContext: string;
    openJiraPicker: () => void;
  } = $props();

  let attachStoryBtnEl = $state<HTMLButtonElement | null>(null);

  function removeAttachedIssue(): void {
    attachedIssue = null;
    void tick().then(() => attachStoryBtnEl?.focus());
  }
</script>

<div class="rp-jira-row">
  {#if attachedIssue}
    <span class="chip rp-jira-chip">
      <Icon name="ticket" size={12} />
      <span class="rp-jira-text" title="{attachedIssue.key} — {attachedIssue.summary}">{attachedIssue.key} — {attachedIssue.summary}</span>
      <button class="rp-jira-remove" onclick={removeAttachedIssue} aria-label="Remove story {attachedIssue.key}" title="Remove story"><Icon name="x" size={12} /></button>
    </span>
  {:else}
    <button class="btn small ghost" bind:this={attachStoryBtnEl} onclick={openJiraPicker}><Icon name="ticket" size={12} /> Attach story…</button>
  {/if}
</div>
<div class="rp-context-row">
  <textarea dir="auto" aria-label="Review focus"
    class="rp-context-input"
    rows={2}
    placeholder="What should the reviewers focus on? (optional)"
    bind:value={reviewContext}
  ></textarea>
</div>

<style>
  /* Jira attachment row */
  .rp-jira-row {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    margin-bottom: 4px;
  }
  .rp-jira-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    max-width: 100%;
    min-width: 0;
  }
  .rp-jira-chip > :global(svg) {
    flex-shrink: 0;
  }
  .rp-jira-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rp-jira-remove {
    display: inline-flex;
    flex-shrink: 0;
    background: none;
    border: none;
    cursor: pointer;
    padding: 0 2px;
    color: var(--text-dim);
  }
  .rp-jira-remove:hover {
    color: var(--text);
  }

  /* Free-text reviewer-guidance input */
  .rp-context-row {
    margin-top: 6px;
    margin-bottom: 4px;
  }
  .rp-context-input {
    width: 100%;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    line-height: 1.5;
    padding: 6px 8px;
    box-sizing: border-box;
    resize: vertical;
  }
  .rp-context-input::placeholder {
    color: var(--text-dim);
  }

  @media (max-width: 1024px) {
    /* Tiny ✕ icon buttons (dismiss / remove-Jira / preset add+delete) are ~12px
       on desktop — far below a tappable size; grow them to a real touch target
       without changing their glyph. */
    .rp-jira-remove {
      min-width: var(--hit-min);
      min-height: var(--hit-min);
      display: inline-flex;
      align-items: center;
      justify-content: center;
    }
    /* 16px input text prevents iOS Safari from auto-zooming on focus. */
    .rp-context-input { font-size: 16px; } /* ui-guards: allow — 16px stops iOS zoom-on-focus */
  }
</style>
