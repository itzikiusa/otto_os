<script lang="ts">
  import { formatTime } from '../../lib/intlCache';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { workAttention } from '../../lib/stores/workAttention.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { today } from './today.svelte';

  let failed = $state(false);
  const rows = $derived([
    ...approvalFeed.snoozed.filter(a => !a.workspace_id || a.workspace_id === ws.currentId)
      .map(a => ({ id: 'approval:' + a.id, title: a.title })),
    ...workAttention.later.map(n => ({ id: n.revision, title: n.notice.title })),
  ]);
  function restore(id: string) {
    failed = !approvalFeed.setLater(id, false);
    if (!failed) today.workQuery = '';
  }
</script>

{#if rows.length}
  <details>
    <summary>Snoozed ({rows.length})</summary>
    {#each rows as row (row.id)}
      <div class="later">
        <span class="ellipsis" title={row.title} dir="auto">{row.title}</span>
        <span>{formatTime(approvalFeed.until(row.id), { hour: '2-digit', minute: '2-digit' })}</span>
        <button class="btn small" aria-label={'Show ' + row.title + ' now'} onclick={() => restore(row.id)}>Show now</button>
      </div>
    {/each}
    {#if failed}<p use:announceShown={"Couldn’t restore request"}>Check device storage and try again.</p>{/if}
  </details>
{/if}

<style>
  details { padding: var(--sp-4); border-radius: var(--radius-l); background: var(--surface); }
  summary { font-size: var(--fs-m); font-weight: 600; cursor: pointer; }
  .later { display: flex; gap: var(--sp-3); align-items: center; padding-block-start: var(--sp-3); font-size: var(--fs-s); }
  .later span:first-child { flex: 1; min-inline-size: 0; }
  p { color: var(--danger); }
</style>
