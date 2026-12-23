<script module lang="ts">
  import type { IconName } from '../../lib/components/Icon.svelte';

  export interface MoreRow {
    id: string;
    label: string;
    icon: IconName;
    /** The single key that opens it while the list has focus. */
    key?: string;
    count?: number;
    /** Why it can't open now; null or missing when it can. */
    disabled?: string | null;
    title?: string;
    testid?: string;
    prefetch?: () => void;
    /** Opens somewhere else; without it the row is a view of this panel. */
    open?: () => void;
  }
</script>

<script lang="ts">
  // The right panel's More tab: one row per view a thread needs now and then
  // (ThreadInspector decides which). A row that can't open says why.
  import Icon from '../../lib/components/Icon.svelte';

  let { rows, onpick }: { rows: readonly MoreRow[]; onpick: (row: MoreRow) => void } = $props();
</script>

<ul class="tm-list" data-testid="threads-surface-launcher">
  {#each rows as r (r.id)}
    <li>
      <button
        type="button"
        class="tm-row"
        disabled={!!r.disabled}
        title={r.disabled ?? r.title ?? (r.key ? `Open ${r.label} (${r.key})` : undefined)}
        aria-keyshortcuts={r.key}
        data-testid={r.testid ?? `threads-surface-${r.id}`}
        onpointerenter={() => r.prefetch?.()}
        onclick={() => onpick(r)}
      >
        <Icon name={r.icon} size={14} />
        <span class="tm-label ellipsis">{r.label}</span>
        {#if r.count}<span class="tm-count">{r.count}</span>{/if}
        {#if r.key}<kbd class="tm-key">{r.key}</kbd>{/if}
      </button>
    </li>
  {/each}
</ul>

<style>
  .tm-list {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    list-style: none;
    margin: 0;
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tm-row {
    inline-size: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    block-size: 36px;
    padding-inline: 10px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .tm-row :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .tm-row:hover:not(:disabled) {
    background: var(--hover);
  }
  .tm-row:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .tm-label {
    flex: 1;
    min-inline-size: 0;
  }
  .tm-count {
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .tm-key {
    min-inline-size: 20px;
    padding-inline: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: center;
  }
  /* Touch: no keyboard to press the key with. */
  @media (hover: none) {
    .tm-row { block-size: 44px; }
    .tm-key { display: none; }
  }
</style>
