<script lang="ts" module>
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // Keep the pane's shortcut and geometry available before loading the field renderer.
  const Fields = lazyComponent(() => import('./RowDetailFields.svelte'));
  export const prefetchRowDetail = Fields.prefetch;
</script>

<script lang="ts">
  import { formatNumber } from '../../lib/intlCache';
  // Row detail for the results grid (TablePlus's "row detail"), the grid's
  // Detail pane: the record under the grid cursor, one field per line — name +
  // type, the value wrapped in full (NULL dim, JSON pretty-printed), a
  // per-field copy. Read-only on purpose: editing stays in the grid / Vertical
  // view where it is review-gated. The footer steps through the rows in view
  // ("‹ Previous · 3 of 50 · Next ›"); ⋯ holds the raw JSON view. Inline
  // beside the grid while there is room, a sheet otherwise (full width on a
  // phone). ⌥⌘B opens / closes it.
  import Icon from '../../lib/components/Icon.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { copyWithToast } from './results-format';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import type { ComponentProps } from 'svelte';
  import type RowDetailFields from './RowDetailFields.svelte';

  type FieldProps = ComponentProps<typeof RowDetailFields>;
  interface Props extends Omit<FieldProps, 'fieldFilter' | 'hideNulls' | 'peek'> {
    /** liveRows index of the record under the grid cursor. */
    rowIdx: number | null;
    /** Position of the row within the filtered/sorted view (-1 = not in view). */
    position: number;
    total: number;
    onstep: (delta: number) => void;
    /** Open the whole row as searchable raw JSON (labelled `rawLabel`). */
    onraw?: () => void;
    rawLabel?: string;
    open: boolean;
    onclose: () => void;
    /** ⌥⌘B: open / close. */
    ontoggle: () => void;
  }
  let { result, row, rowIdx, position, total, onstep, onopen, onfilter, onraw, rawLabel = 'View raw JSON', open, onclose, ontoggle, onpeek, fkCols }: Props = $props();

  let fieldFilter = $state('');
  let hideNulls = $state(false);
  let peek = $state.raw<FieldProps['peek']>(null);
  // Closing the pane keeps the preview. Moving the cursor invalidates it
  // even while the field renderer is unmounted.
  $effect(() => { void rowIdx; peek = null; });
  function copyRowJson(): void {
    if (!row) return;
    const obj: Record<string, unknown> = {};
    const used = new Set<string>();
    for (let i = 0; i < result.columns.length; i++) {
      const base = result.columns[i].name;
      let key = base;
      let n = 2;
      while (used.has(key)) key = `${base} (${n++})`;
      used.add(key);
      obj[key] = row[i] ?? null;
    }
    void copyWithToast(JSON.stringify(obj, null, 2), ['Copied', 'Row copied as JSON']);
  }
</script>

{#snippet rowNav()}
  <button type="button" class="btn small ghost" disabled={position <= 0} onclick={() => onstep(-1)} aria-label="Previous row" title="Previous row">
    <Icon name="chevronLeft" size={12} /> Previous
  </button>
  <span class="rd-pos">{position >= 0 ? `${position + 1} of ${formatNumber(total)}` : ''}</span>
  <button type="button" class="btn small ghost" disabled={position < 0 || position >= total - 1} onclick={() => onstep(1)} aria-label="Next row" title="Next row">
    Next <Icon name="chevronRight" size={12} />
  </button>
{/snippet}

<DetailPane
  module="database"
  pane="row"
  title={rowIdx === null ? 'Row' : `Row ${rowIdx + 1}`}
  {open}
  {onclose}
  {ontoggle}
  menu={onraw ? () => [{ label: rawLabel, icon: 'eye', disabled: !row, action: () => onraw?.() }] : undefined}
  footer={rowNav}
  testid="row-detail"
>
  {#snippet action()}
    <button
      type="button"
      class="icon-btn"
      disabled={!row}
      onclick={copyRowJson}
      aria-label="Copy row as JSON"
      title="Copy row as JSON"
    >
      <Icon name="copy" size={13} />
    </button>
  {/snippet}
  <LazyMount lazy={Fields} what="row fields" variant="panel">
    {#snippet children(C)}
      <C {result} {row} {onopen} {onfilter} {onpeek} {fkCols} bind:fieldFilter bind:hideNulls bind:peek />
    {/snippet}
  </LazyMount>
</DetailPane>

<style>
  .rd-pos {
    flex: 1;
    text-align: center;
    font-variant-numeric: tabular-nums;
  }
</style>
