<script lang="ts">
  import { keyAt } from '../../../lib/eachKeys';
  // Struct layout results (IdeGoOptPanel): structs a different field order makes smaller,
  // each with its fields and a draft reorder the person reviews and applies.
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import type { GoStructItem } from '../../../lib/api/types';
  import { ide, ideBasename } from '../ideStore.svelte';
  import { structKey } from './ideGoOptModel';
  import { ideGoOpt } from './ideGoOptState.svelte';

  const DiffViewLazy = lazyComponent(() => import('../../../lib/components/DiffView.svelte'));

  const v = $derived(ideGoOpt.view);
  const items = $derived(v.structs?.items ?? []);
  // List/detail opens on an item: the kept selection, else the biggest saving.
  const selected = $derived(items.find((s) => structKey(s) === v.structSel) ?? items[0] ?? null);
  const rowH = $derived(viewport.isMobile ? 44 : 30);

  /** The struct body lines the draft replaces, as the open tab has them now (null: not open). */
  function currentBody(s: GoStructItem): string | null {
    const tab = ide.tabs.find((t) => t.path === s.path);
    if (!tab || !s.edit) return null;
    const lines = tab.content.split('\n').slice(s.edit.start_line - 1, s.edit.end_line);
    return lines.map((l) => `${l}\n`).join('');
  }

  async function apply(s: GoStructItem): Promise<void> {
    const e = s.edit;
    if (!e) return;
    const now = currentBody(s);
    if (now !== null && now !== e.old_text) {
      toasts.warn('The file changed since the analysis', 'Run Struct layout again, then apply.');
      return;
    }
    const ok = await ide.applyQuickFixEdits(
      [{ path: s.path, start_line: e.start_line, start_col: 1, end_line: e.end_line + 1, end_col: 1, new_text: e.new_text }],
      `Reordered the fields of ${s.name}`,
    );
    if (ok && v.structs) ideGoOpt.patch({ structs: { ...v.structs, items: v.structs.items.filter((x) => x !== s) }, structSel: null });
  }

  const pct = (s: GoStructItem): number => (s.size > 0 ? Math.round(((s.size - s.optimal_size) / s.size) * 100) : 0);
</script>

{#if !v.structs}
  {#if !ideGoOpt.running && !ideGoOpt.error}
    <EmptyState variant="panel" icon="layers" title="Find structs that waste memory" body="Reads each struct’s size with go/types and lists the ones a different field order makes smaller, with the reorder as a draft you apply." />
  {/if}
{:else if items.length === 0}
  <EmptyState variant="panel" icon="check" title="Every struct is tightly packed" body={`${v.structs.scanned} structs checked; none gets smaller by reordering its fields.`} />
{:else}
  <div class="gs">
    <div class="gs-list">
      <p class="gs-sum">{items.length} of {v.structs.scanned} structs can be smaller</p>
      <VirtualList items={items} estimateHeight={rowH} class="gs-vlist" key={(s) => structKey(s)}>
        {#snippet row(s)}
          <button type="button" class="gs-row" style:block-size="{rowH}px" class:sel={selected === s} onclick={() => ideGoOpt.patch({ structSel: structKey(s) })}>
            <span class="gs-name">{s.name}</span>
            <span class="gs-file">{ideBasename(s.path)}</span>
            <span class="gs-save">−{s.size - s.optimal_size} B</span>
          </button>
        {/snippet}
      </VirtualList>
    </div>
    {#if selected}
      {@const s = selected}
      <div class="gs-detail" data-testid="ide-goopt-struct-detail">
        <div class="gs-head">
          <strong>{s.name}</strong>
          <button type="button" class="btn small ghost" onclick={() => void ide.openFile(s.path, { line: s.line })} title={s.path}>{ide.relativePath(s.path)}:{s.line}</button>
        </div>
        <p class="gs-sizes">{s.size} B → <strong>{s.optimal_size} B</strong> · saves {s.size - s.optimal_size} B ({pct(s)}%) per value</p>
        <table class="gs-fields">
          <thead><tr><th>Field</th><th>Type</th><th>Size</th><th>Align</th></tr></thead>
          <tbody>
            {#each s.fields as f, fi (keyAt(f.name, fi))}
              <tr><td class="mono">{f.name}</td><td class="mono">{f.type}</td><td>{f.size}</td><td>{f.align}</td></tr>
            {/each}
          </tbody>
        </table>
        <p class="gs-order">Smallest order: <span class="mono">{s.optimal_order.join(', ')}</span></p>
        {#if s.edit}
          <div class="gs-diff"><LazyMount lazy={DiffViewLazy} what="the draft" variant="compact" props={{ before: s.edit.old_text, after: s.edit.new_text, mode: 'line', language: 'go' }} /></div>
          <div class="gs-apply">
            <button type="button" class="btn small primary" onclick={() => void apply(s)} data-testid="ide-goopt-apply-reorder"><Icon name="check" size={12} /> Apply reorder</button>
            <span class="gs-hint">A draft: nothing changes until you apply it (⌘Z undoes it in an open file).</span>
          </div>
        {:else}
          <p class="gs-hint">Some fields share a line (<span class="mono">a, b int</span>), so there’s no draft — reorder by hand.</p>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .gs { flex: 1; min-block-size: 0; display: flex; container-type: inline-size; }
  .gs-list { flex: 0 0 min(320px, 40%); display: flex; flex-direction: column; min-block-size: 0; border-inline-end: 1px solid var(--border); }
  .gs-list :global(.gs-vlist) { flex: 1; min-block-size: 0; }
  .gs-sum { margin: 0; padding: 6px 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .gs-row { display: flex; align-items: center; gap: 8px; inline-size: 100%; padding-inline: 10px; border: 0; background: transparent; color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer; }
  .gs-row:hover { background: var(--hover); }
  .gs-row.sel { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .gs-name { font-weight: 600; flex-shrink: 0; }
  .gs-file { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-dim); }
  .gs-save { flex-shrink: 0; font-variant-numeric: tabular-nums; color: var(--success); }
  .gs-detail { flex: 1; min-inline-size: 0; overflow: auto; padding: 8px 12px; font-size: var(--fs-xs); }
  .gs-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: var(--fs-s); }
  .gs-sizes, .gs-order { margin: 6px 0; }
  .gs-fields { border-collapse: collapse; margin-block: 6px; }
  .gs-fields th, .gs-fields td { padding-block: 2px; padding-inline: 0 10px; text-align: start; font-variant-numeric: tabular-nums; }
  .gs-fields th { color: var(--text-dim); font-weight: 500; }
  .mono { font-family: var(--font-mono); }
  .gs-diff { margin-block: 8px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .gs-apply { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .gs-hint { color: var(--text-dim); margin: 0; }
  @container (max-inline-size: 560px) {
    .gs { flex-direction: column; overflow-y: auto; }
    .gs-list { flex: none; block-size: 40%; min-block-size: 140px; border-inline-end: 0; border-block-end: 1px solid var(--border); }
    .gs-detail { overflow: visible; }
  }
  @media (pointer: coarse) {
    .gs-apply :global(.btn), .gs-head :global(.btn) { min-block-size: var(--hit-min); }
  }
</style>
