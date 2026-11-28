<script lang="ts">
  // Call / type hierarchy in the Usages dock: the symbol at the caret, its callers or
  // callees (supertypes or subtypes) loaded from the language server one level at a
  // time as nodes open. Rows are the shared tree rows (SideRow).
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import { listNav } from '../../../lib/components/side/listNav';
  import { ide, ideBasename } from '../ideStore.svelte';
  import { ideHierarchy, visibleNodes, type HierarchyNode } from '../store/ideHierarchy.svelte';
  import type { HierarchyDirection } from '../../../lib/components/cm-ide-lsp-hierarchy';

  const directions = $derived<Array<{ id: HierarchyDirection; label: string }>>(
    ideHierarchy.kind === 'type'
      ? [{ id: 'subtypes', label: 'Subtypes' }, { id: 'supertypes', label: 'Supertypes' }]
      : [{ id: 'incoming', label: 'Callers' }, { id: 'outgoing', label: 'Callees' }],
  );
  const rows = $derived(visibleNodes(ideHierarchy.roots));
  const directionLabel = $derived(directions.find((d) => d.id === ideHierarchy.direction)?.label.toLowerCase() ?? 'entries');
  const title = $derived(ideHierarchy.kind === 'type' ? 'Type hierarchy' : 'Call hierarchy');

  function where(n: HierarchyNode): string {
    const at = `${ideBasename(n.entry.path)}:${n.entry.line}`;
    if (n.depth === 0 && n.children?.length === 0) return `${at} · no ${directionLabel}`;
    return n.entry.sites > 1 ? `${at} · ${n.entry.sites} calls` : at;
  }

  // The editor area opens it again at the caret (ideEditorWindowEvents.ts).
  function refresh(): void {
    if (ideHierarchy.kind) window.dispatchEvent(new CustomEvent('otto:ide-hierarchy', { detail: { kind: ideHierarchy.kind } }));
  }
</script>

<div class="hier-root" data-testid="ide-hierarchy">
  <header class="hier-bar">
    <span class="hier-title">{title}</span>
    {#if ideHierarchy.roots[0]}<Badge tone="accent" label={ideHierarchy.roots[0].entry.name} />{/if}
    <div class="segmented" role="group" aria-label="{title} direction">
      {#each directions as d (d.id)}
        <button type="button" aria-pressed={ideHierarchy.direction === d.id} data-testid="ide-hierarchy-{d.id}" onclick={() => ideHierarchy.setDirection(d.id)}>{d.label}</button>
      {/each}
    </div>
    <span class="grow"></span>
    {#if ide.activePath}
      <button type="button" class="btn small ghost" onclick={refresh}>
        <Icon name="refresh" size={12} /><span>At cursor</span>
      </button>
    {/if}
  </header>

  <div class="hier-body">
    <LoadState what={title.toLowerCase()} loading={ideHierarchy.loading} error={ideHierarchy.error} empty={rows.length === 0} variant="panel" rows={3} onretry={() => ideHierarchy.retry()}>
      {#snippet emptyView()}
        <EmptyState icon="function" title="No {title.toLowerCase()}" body={ideHierarchy.notice ?? 'Nothing to show.'} headingLevel={2} />
      {/snippet}
      <div class="hier-tree" role="tree" aria-label={title} use:listNav>
        {#each rows as n (n.key)}
          <SideRow
            tree
            title={n.entry.name}
            icon={ideHierarchy.kind === 'type' ? 'layers' : 'function'}
            depth={n.depth}
            expanded={n.children?.length === 0 && !n.loading ? undefined : n.open}
            ontoggle={() => ideHierarchy.toggle(n)}
            tip={`${ide.relativePath(n.entry.path) || n.entry.path}:${n.entry.line}${n.entry.detail ? ` — ${n.entry.detail}` : ''}`}
            testid="ide-hierarchy-row"
            onclick={() => void ide.openFile(n.entry.path, { line: n.entry.line, col: n.entry.column })}
          >
            {#snippet trailing()}{n.loading ? `Loading ${directionLabel}…` : where(n)}{/snippet}
          </SideRow>
          {#if n.open && n.error}
            <SideRow title="Couldn’t load — retry" icon="warning" depth={n.depth + 1} tip={n.error} onclick={() => void ideHierarchy.load(n)} />
          {/if}
        {/each}
      </div>
    </LoadState>
  </div>
</div>

<style>
  .hier-root { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; background: var(--surface); }
  .hier-bar { display: flex; align-items: center; gap: 8px; block-size: 32px; min-block-size: 32px; padding-inline: 10px; border-block-end: 1px solid var(--border); flex-shrink: 0; overflow: hidden; }
  .hier-title { font-size: var(--fs-xs); font-weight: 600; white-space: nowrap; }
  .hier-body { flex: 1; min-block-size: 0; display: flex; flex-direction: column; overflow: hidden; }
  .hier-tree { flex: 1; min-block-size: 0; overflow-y: auto; padding: 4px; }
</style>
