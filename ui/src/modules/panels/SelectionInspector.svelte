<script lang="ts">
  import { onDestroy } from 'svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { selectionDetails, type SelectionSource } from '../../lib/selectionInspector';

  let { read, scope }: { read: () => SelectionSource; scope: string } = $props();
  const source = $derived(read());
  const item = $derived(selectionDetails(source));
  const histories = $derived(item?.history.filter(([, value]) => value != null) ?? []);
  const hints = {
    file: 'Open a file in the editor.',
    thread: 'Select a local thread.',
    issue: 'Open a Jira issue in Overview.',
    pr: 'Open a pull request.',
    pod: 'Select a pod in the resource list.',
    table: 'Open a table in Structure.',
  };

  // Resolve the current row after the drawer and the tab strip have finished
  // restoring focus. A route change or switching tabs must never steal focus.
  // A keyed PR unmount can unregister the getter before onDestroy runs.
  // Remember only the last rendered target, never call a disposed getter.
  let origin: string | undefined;
  let owner: string;
  $effect(() => { origin = item?.origin; owner = scope; });
  onDestroy(() => {
    const target = origin;
    if (!target) return;
    requestAnimationFrame(() => {
      if (rightPanel.module !== owner || ui.overlayOpen) return;
      if (ui.rightOpenNow && rightPanel.openTabIds.includes('page:selection')) return;
      const row = document.querySelector<HTMLElement>(target);
      if (row?.getClientRects().length) row.focus({ preventScroll: true });
    });
  });
</script>

<section class="selection" aria-label="Selection" data-testid="selection-inspector">
  <header aria-live="polite" aria-atomic="true">
    {#if item}
      <span>{item.kind}</span>
      <h2 dir="auto">{item.title}</h2>
    {/if}
  </header>
  {#if item}
    {@const current = item}
    <dl>
      {#each item.facts as [label, value]}
        {#if value != null && value !== ''}
          <dt>{label}</dt><dd dir="auto">{value}</dd>
        {/if}
      {/each}
    </dl>
    <h3>History</h3>
    {#if histories.length}
      <dl>
        {#each histories as [label, value]}
          <dt>{label}</dt><dd>{value}</dd>
        {/each}
      </dl>
    {:else}
      <p>{source.kind === 'table' ? 'No matching previews in open query tabs.' : 'No history available.'}</p>
    {/if}
    <button type="button" class="btn small" onclick={() => void copyWithToast(current.copy[1], current.copy[0])}>
      <Icon name="copy" size={13} /> Copy {item.copy[0]}
    </button>
  {:else}
    <EmptyState variant="panel" icon="info" title="No selection" body={hints[source.kind]} />
  {/if}
</section>

<style>
  .selection {
    min-inline-size: 0;
    min-block-size: 0;
    overflow: auto;
    overflow-wrap: anywhere;
    padding: 16px;
    font-size: var(--fs-m);
  }
  header span, dt, p { color: var(--text-dim); }
  h2 { font-size: var(--fs-l); margin: 4px 0 0; }
  h3 { font-size: inherit; border-block-start: 1px solid var(--border); padding-block-start: 14px; }
  dl {
    display: grid;
    grid-template-columns: minmax(0, 34%) minmax(0, 1fr);
    gap: 8px 12px;
    margin-block: 16px;
  }
  dd { margin: 0; }
  button { max-inline-size: 100%; white-space: normal; }
</style>
