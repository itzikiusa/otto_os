<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { ViewMode } from '../../lib/stores/database.svelte';
  let { mode, modeReason, showAutoChip, autoTitle, pickView }: {
    mode: ViewMode;
    modeReason?: string;
    showAutoChip: boolean;
    autoTitle: string;
    pickView: (mode: ViewMode | null) => void;
  } = $props();
  const VIEW_LABEL: Record<ViewMode, string> = { grid: 'Grid', vertical: 'Vertical', json: 'JSON' };
  function phoneViews(e: MouseEvent): void {
    ctxMenu.show(e, [
      ...(['grid', 'vertical', 'json'] as const).map(m => ({
        label: m === 'vertical' ? 'Vertical · one record at a time' : VIEW_LABEL[m],
        checked: mode === m,
        action: () => pickView(m),
      })),
      ...(showAutoChip ? [{ label: 'Auto', title: autoTitle, action: () => pickView(null) }] : []),
    ], { wide: true });
  }
</script>

{#if viewport.isPhone}
  <button class="btn small phone-views" aria-label="Result view: {VIEW_LABEL[mode]}" aria-haspopup="menu" onclick={phoneViews}>
    {VIEW_LABEL[mode]} <Icon name="chevronDown" size={12} />
  </button>
{:else}
<div class="view-seg" title={modeReason}>
  <div class="view-tabs" role="group" aria-label="Result view">
    <button class="vs" class:on={mode === 'grid'} aria-pressed={mode === 'grid'} onclick={() => pickView('grid')} title="Columnar grid">Grid</button>
    <button class="vs" class:on={mode === 'vertical'} aria-pressed={mode === 'vertical'} onclick={() => pickView('vertical')} title="One record per block (field: value)">Vertical</button>
    <button class="vs" class:on={mode === 'json'} aria-pressed={mode === 'json'} onclick={() => pickView('json')} title="One JSON object per row">JSON</button>
  </div>
  {#if showAutoChip}
    <!-- Not a fourth tab: clears THIS tab's pick only (the connection memory stays). -->
    <button class="vs auto" onclick={() => pickView(null)} title={autoTitle}>Auto</button>
  {/if}
</div>
{/if}

<style>
  .phone-views { min-height: 44px; min-width: 44px; }
  /* Segmented control: selection is a surface lift, never accent/green. */
  .view-seg {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    height: 26px;
    box-sizing: border-box;
    padding: 2px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    flex-shrink: 0;
  }
  /* The tablist wraps only the three real views (a11y: the Auto chip is a
     button, not a tab); `contents` keeps the chips in one flex row. */
  .view-tabs {
    display: contents;
  }
  .vs {
    height: 22px;
    padding: 0 8px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  .vs:hover {
    color: var(--text);
  }
  .vs.on {
    background: var(--surface);
    color: var(--text);
    font-weight: 500;
    box-shadow: var(--shadow-xs);
  }
  /* "Auto" is an escape hatch, not a fourth view — dimmed and italic so it
     reads as "clear my pick" next to the three real modes. */
  .vs.auto {
    font-style: italic;
    opacity: 0.7;
  }
  .vs.auto:hover {
    opacity: 1;
    color: var(--accent-text);
  }
</style>
