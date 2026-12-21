<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { workAttention } from '../../lib/stores/workAttention.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { today } from './today.svelte';

  import { watches, matchPin, pinned, buildScope, reconcileBuild } from './buildSnooze.svelte';
  import { poll } from './boxes/poll';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { mapLimit } from '../../lib/poll';
  const active = usePageActive();
  let missing = $state(false);
  const builds = $derived(new Map(watches().map(w => [w.id, w])));
  $effect(() => {
    const owner = buildScope(), workspace = ws.currentId;
    const checking = rows.flatMap(r => builds.get(r.id) ?? []);
    if (!active() || !checking.length || !owner || !workspace) return;
    const gate = poll(async signal => {
      if (!signal) return false;
      try {
        const { jenkinsApi } = await import('../../lib/api/jenkins');
        const pins = await pinned(workspace);
        let gap = false;
        await mapLimit(checking, 2, async watch => {
          if (signal.aborted || owner !== buildScope()) return;
          const pin = matchPin(watch, pins);
          if (!pin) { gap = true; return; }
          const result = await jenkinsApi.verifyBuild(watch.controller, pin.job, watch.number, signal).catch(() => null);
          if (!signal.aborted && !reconcileBuild(watch, owner, result?.detail)) gap = true;
        });
        if (!signal.aborted) missing = gap;
        return !gap;
      } catch {
        if (!signal.aborted) missing = true;
        return false;
      }
    }, 60_000);
    return () => gate.stop();
  });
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
        {#if builds.has(row.id)}<span>Build #{builds.get(row.id)?.number} · by </span>{/if}
        <span>{formatDateTime(approvalFeed.until(row.id), { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })}</span>
        <button class="btn small" aria-label={'Show ' + row.title + ' now'} onclick={() => restore(row.id)}>Show now</button>
      </div>
    {/each}
    {#if missing && builds.size}<p>Couldn’t check a pinned build. Home will retry, or choose Show now.</p>{/if}
    {#if failed}<p use:announceShown={"Couldn’t restore request"}>Check device storage and try again.</p>{/if}
  </details>
{/if}

<style>
  details { padding: var(--sp-4); border-radius: var(--radius-l); background: var(--surface); }
  summary { font-size: var(--fs-m); font-weight: 600; cursor: pointer; }
  .later { display: flex; flex-wrap: wrap; gap: var(--sp-3); align-items: center; padding-block-start: var(--sp-3); font-size: var(--fs-s); }
  .later span:first-child { flex: 1; min-inline-size: 0; }
  p { color: var(--danger); }
</style>
