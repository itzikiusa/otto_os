<script lang="ts">
  import { formatTime } from '../../lib/intlCache';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { workAttention } from '../../lib/stores/workAttention.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import HomeFold from './HomeFold.svelte';
  import HomeRow from './HomeRow.svelte';
  import { today } from './today.svelte';

  let failed = $state(false);
  const rows = $derived([
    ...approvalFeed.snoozed.filter(a => !a.workspace_id || a.workspace_id === ws.currentId)
      .map(a => ({ id: 'approval:' + a.id, title: a.title, icon: 'shield' as const })),
    ...workAttention.later.map(n => ({ id: n.revision, title: n.notice.title, icon: 'bell' as const })),
  ]);
  function restore(id: string) {
    failed = !approvalFeed.setLater(id, false);
    if (!failed) today.workQuery = '';
  }
</script>

{#if rows.length}
  <HomeFold title="Snoozed ({rows.length})" card="snoozed" open={!!today.expanded.snoozed} ontoggle={(open) => (today.expanded.snoozed = open)}>
    {#each rows as row (row.id)}
      <HomeRow icon={row.icon} title={row.title} detail="Back at {formatTime(approvalFeed.until(row.id), { hour: '2-digit', minute: '2-digit' })}">
        {#snippet actions()}
          <button type="button" class="btn small" aria-label={'Show ' + row.title + ' now'} onclick={() => restore(row.id)}>Show now</button>
        {/snippet}
      </HomeRow>
    {/each}
    {#if failed}<p use:announceShown={"Couldn’t restore request"}>Check device storage and try again.</p>{/if}
  </HomeFold>
{/if}

<style>
  p { font-size: var(--fs-s); color: var(--danger); }
</style>
