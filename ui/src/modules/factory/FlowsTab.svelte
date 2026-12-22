<script lang="ts">
  // The flow library (#/factory/flows[/<id>]): the person's own flows and
  // Otto's built-in ones, each opening on its settings. `new` is a flow not
  // saved yet, started from Feature Implementation or from a copied one.
  import type { FlowPreset } from '../../lib/api/types';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import SideSection from '../../lib/components/side/SideSection.svelte';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import { router } from '../../lib/router.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import FlowDetail from './FlowDetail.svelte';
  import { clonePreset, presetIcon } from './flows/flowModel';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import { formFor } from './setup/newItem.svelte';
  import { flowRows } from './setup/pickerModel';

  let { workspaceId, id, canEdit }: { workspaceId: string; id: string | null; canEdit: boolean } = $props();
  const PAGE = 'factory.flows';
  let q = $state('');
  let copyOf = $state.raw<FlowPreset | null>(null);
  $effect(() => void threadFlows.loadPresets(workspaceId));

  const presets = $derived(threadFlows.presets);
  const rows = $derived(flowRows(presets, q));
  const mine = $derived(rows.filter((r) => !r.value.builtin));
  const builtin = $derived(rows.filter((r) => r.value.builtin));
  const loading = $derived(threadFlows.presetsLoading && !presets.length);

  // A list opens on an item (a phone opens on the list).
  $effect(() => {
    if (id || viewport.navDrawer || !presets.length) return;
    const first = initialSelection(PAGE, rows, (r) => r.id);
    if (first) router.replace(`factory/flows/${encodeURIComponent(first)}`);
  });
  $effect(() => { if (id && id !== 'new') rememberSelection(PAGE, id); });

  const fresh = $derived.by((): FlowPreset | null => {
    if (id !== 'new') return null;
    if (copyOf) return clonePreset(copyOf);
    const from = presets.find((p) => p.id === 'feature-implementation') ?? presets[0];
    return from ? { ...clonePreset(from, 'My flow'), category: 'custom', description: '' } : null;
  });
  const open = $derived(id === 'new' ? fresh : (presets.find((p) => p.id === id) ?? null));

  const go = (to: string): void => router.go(`factory/flows/${encodeURIComponent(to)}`);
  function startNew(): void {
    copyOf = null;
    go('new');
  }
  function use(p: FlowPreset): void {
    const f = formFor(workspaceId);
    f.flowId = p.id;
    router.go('factory/new');
  }
</script>

{#snippet row(p: FlowPreset)}
  <SideRow title={p.name} icon={presetIcon(p.icon)} selected={p.id === id} tip={p.description} testid="flow-row-{p.id}" onclick={() => go(p.id)} />
{/snippet}

<ListDetail module="factory" pane="flows" name="Flows" open={!!id} onback={() => router.go('factory/flows')}>
  {#snippet list()}
    <ListPane count={presets.length || null} primary={canEdit ? { icon: 'plus', label: 'New flow', onclick: startNew, testid: 'flow-new' } : undefined} {loading}
      error={presets.length ? null : threadFlows.presetsError} onretry={() => void threadFlows.loadPresets(workspaceId, true)} testid="flow-list">
      {#snippet searchRow()}
        <label class="input-group"><Icon name="search" size={13} /><input type="search" placeholder="Filter flows" aria-label="Filter flows" dir="auto" bind:value={q} /></label>
      {/snippet}
      {#if id === 'new'}<SideSection title="Not saved"><SideRow title={copyOf ? `${copyOf.name} (copy)` : 'My flow'} icon="plus" selected onclick={() => {}} /></SideSection>{/if}
      {#if mine.length}<SideSection title="Yours">{#each mine as r (r.id)}{@render row(r.value)}{/each}</SideSection>{/if}
      {#if builtin.length}<SideSection title="Built in">{#each builtin as r (r.id)}{@render row(r.value)}{/each}</SideSection>{/if}
      {#if q.trim() && !rows.length}<EmptyState variant="panel" icon="search" title="No flows match" actionLabel="Clear the filter" actionKind="secondary" onaction={() => (q = '')} />{/if}
    </ListPane>
  {/snippet}
  {#if open}
    {#key `${open.id}:${open.updated_at}:${open.name}`}
      <FlowDetail {workspaceId} flow={open} {canEdit} ondone={(next) => (next ? router.go(`factory/flows/${encodeURIComponent(next)}`) : router.go('factory/flows'))} onduplicate={(p) => { copyOf = p; go('new'); }} onuse={use} />
    {/key}
  {:else if id && !loading && !threadFlows.presetsError}
    <EmptyState variant="page" icon="layers" title="This flow is gone" body="It was deleted, or it belongs to another workspace." actionLabel="Show all flows" actionKind="secondary" onaction={() => router.go('factory/flows')} />
  {/if}
</ListDetail>
