<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import type { DiffLine } from '../../../lib/api/types';

  let { line, snippetLines, expanded, ontoggle }: {
    line: number | null;
    snippetLines: DiffLine[] | null;
    expanded: boolean;
    ontoggle: () => void;
  } = $props();
</script>

<div class="rp-diff-toggle-row">
  <button
    class="rp-diff-toggle"
    onclick={ontoggle}
    aria-expanded={expanded}
  >
    <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} /> {expanded ? 'Hide diff' : 'Show diff'}
  </button>
</div>
{#if expanded && snippetLines !== null}
  <div class="rp-diff-snippet" dir="ltr">
    {#each snippetLines as dl}
      {@const isTarget = (dl.new_line !== null && dl.new_line === line) || (dl.new_line === null && dl.old_line !== null && dl.old_line === line)}
      <div
        class="rp-diff-line rp-diff-{dl.origin}{isTarget ? ' rp-diff-target' : ''}"
      >
        <span class="rp-diff-gutter">
          {dl.origin === 'add' ? '+' : dl.origin === 'del' ? '-' : ' '}
        </span>
        <span class="rp-diff-linenum">{dl.new_line ?? dl.old_line ?? ''}</span>
        <span class="rp-diff-content">{dl.content}</span>
      </div>
    {/each}
  </div>
{/if}

<style>
  /* Diff snippet */
  .rp-diff-toggle-row {
    margin-top: 6px;
  }
  .rp-diff-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    cursor: pointer;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 0;
    line-height: 1.4;
  }
  .rp-diff-toggle:hover {
    color: var(--text);
  }
  .rp-diff-snippet {
    margin-top: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow-x: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .rp-diff-line {
    display: flex;
    align-items: baseline;
    gap: 0;
    padding: 0 6px;
    white-space: pre;
  }
  .rp-diff-add {
    background: var(--success-soft);
    color: var(--text);
  }
  .rp-diff-del {
    background: var(--danger-soft);
    color: var(--text);
  }
  .rp-diff-context {
    color: var(--text-dim);
  }
  .rp-diff-target {
    outline: 1px solid color-mix(in srgb, var(--accent-text) 50%, transparent);
    outline-offset: -1px;
    font-weight: 600;
  }
  .rp-diff-gutter {
    width: 12px;
    flex-shrink: 0;
    user-select: none;
    opacity: 0.6;
  }
  .rp-diff-linenum {
    width: 32px;
    flex-shrink: 0;
    text-align: end;
    padding-inline-end: 8px;
    opacity: 0.45;
    user-select: none;
  }
  .rp-diff-content {
    flex: 1;
    min-width: 0;
  }

  @media (max-width: 1024px) {
    /* Diff snippet: wrap long code lines instead of an inner side-scroll, so a
       wide finding never overflows the viewport (HARD INVARIANT). */
    .rp-diff-snippet { overflow-x: visible; }
    .rp-diff-line { white-space: normal; }
    .rp-diff-content {
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      word-break: break-word;
    }
  }
  @media (pointer: coarse), (max-width: 1024px) { .rp-diff-toggle { min-block-size: var(--hit-min); } }
</style>
