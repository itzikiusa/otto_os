<script lang="ts">
  // The flow library (#/factory/flows[/<id>]): the person's own flows and
  // Otto's built-in ones, each opening on its settings. `new` asks what to
  // start from, then is that copy, not saved yet.
  import { untrack } from 'svelte';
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
  import { isCombo } from '../../lib/flowShortcuts';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import { formFor } from './setup/newItem.svelte';
  import NewFlowStart from './setup/NewFlowStart.svelte';
  import { flowRows } from './setup/pickerModel';

  let { workspaceId, id, canEdit }: { workspaceId: string; id: string | null; canEdit: boolean } = $props();
  const PAGE = 'factory.flows';
  let q = $state('');
  /** What the new flow starts from; `named`: a duplicate keeps its name. */
  let source = $state.raw<{ flow: FlowPreset; named: boolean } | null>(null);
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
  // Leaving a new flow forgets its start: the next one asks again.
  $effect(() => { if (id !== 'new') untrack(() => (source = null)); });

  const fresh = $derived.by((): FlowPreset | null => {
    if (id !== 'new' || !source) return null;
    return source.named ? clonePreset(source.flow) : { ...clonePreset(source.flow, 'My flow'), description: '' };
  });
  const open = $derived(id === 'new' ? fresh : (presets.find((p) => p.id === id) ?? null));

  const go = (to: string): void => router.go(`factory/flows/${encodeURIComponent(to)}`);
  function use(p: FlowPreset): void {
    const f = formFor(workspaceId);
    f.flowId = p.id;
    router.go('factory/new');
  }
</script>

{#snippet row(p: FlowPreset)}
  <SideRow title={p.name} icon={presetIcon(p.icon)} selected={p.id === id} tip={p.description} testid="flow-row-{p.id}" onclick={() => go(p.id)}>
    {#snippet trailing()}{#if isCombo(p.shortcut)}<span class="ft-off" title="{p.shortcut} no longer starts this flow: key combos were replaced by words like /myflow. Open the flow to set one.">Shortcut off</span>{:else if p.shortcut}<span class="ft-key" dir="ltr">{p.shortcut}</span>{/if}{/snippet}
  </SideRow>
{/snippet}

<ListDetail module="factory" pane="flows" name="Flows" open={!!id} onback={() => router.go('factory/flows')}>
  {#snippet list()}
    <ListPane count={presets.length || null} {loading}
      error={presets.length ? null : threadFlows.presetsError} onretry={() => void threadFlows.loadPresets(workspaceId, true)} testid="flow-list">
      {#snippet searchRow()}
        <div class="ft-tools">
          <label class="input-group"><Icon name="search" size={13} /><input type="search" placeholder="Filter flows" aria-label="Filter flows" dir="auto" bind:value={q} /></label>
          {#if canEdit}<button type="button" class="btn small ft-new" data-testid="flow-new" onclick={() => { source = null; go('new'); }}><Icon name="plus" size={12} />New flow</button>{/if}
        </div>
      {/snippet}
      {#if id === 'new'}<SideSection title="Not saved"><SideRow title={fresh?.name ?? 'New flow'} icon="plus" selected onclick={() => {}} /></SideSection>{/if}
      {#if mine.length}<SideSection title="Yours">{#each mine as r (r.id)}{@render row(r.value)}{/each}</SideSection>{/if}
      {#if builtin.length}<SideSection title="Built in">{#each builtin as r (r.id)}{@render row(r.value)}{/each}</SideSection>{/if}
      {#if q.trim() && !rows.length}<EmptyState variant="panel" icon="search" title="No flows match" actionLabel="Clear the filter" actionKind="secondary" onaction={() => (q = '')} />{/if}
    </ListPane>
  {/snippet}
  {#if open}
    {#key `${open.id}:${open.updated_at}:${open.name}`}
      <FlowDetail {workspaceId} flow={open} {canEdit} ondone={(next) => (next ? router.go(`factory/flows/${encodeURIComponent(next)}`) : router.go('factory/flows'))} onduplicate={(p) => { source = { flow: p, named: true }; go('new'); }} onuse={use} />
    {/key}
  {:else if id === 'new' && canEdit}
    {#if presets.length}<NewFlowStart {presets} onpick={(p) => (source = { flow: p, named: false })} oncancel={() => router.go('factory/flows')} />{/if}
  {:else if id && !loading && !threadFlows.presetsError}
    <EmptyState variant="page" icon="layers" title="This flow is gone" body="It was deleted, or it belongs to another workspace." actionLabel="Show all flows" actionKind="secondary" onaction={() => router.go('factory/flows')} />
  {/if}
</ListDetail>

<style>
  .ft-tools {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    inline-size: 100%;
  }
  .ft-tools label {
    flex: 1;
    min-inline-size: 0;
  }
  .ft-new {
    flex: none;
  }
  .ft-off {
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .ft-key {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
