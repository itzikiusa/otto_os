<script lang="ts">
  import { tick } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { workAttention } from '../../lib/stores/workAttention.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { WorkNotice } from '../../lib/workAttention';

  import { today } from './today.svelte';
  import { router } from '../../lib/router.svelte';
  import { incidents, scheduledFor } from './attention';
  import BuildPicker from './BuildPicker.svelte';
  import FirstFailure from './FirstFailure.svelte';
  const tasks = $derived(new Map(today.scheduled.map(task => [task.id, task])));
  const groups = $derived(incidents(workAttention.updates, tasks));
  let busy = $state('');
  let retry = $state('');
  let failed = $state('');
  let expanded = $state(false);
  let area = $state<HTMLElement>();
  $effect(() => { void ws.currentId; void approvalFeed.user; busy = retry = failed = ''; expanded = false; });

  function snooze(row: WorkNotice) {
    failed = approvalFeed.setLater(row.revision, true) ? '' : 'Couldn’t save snooze on this device.';
    if (!failed) void tick().then(() => area?.querySelector<HTMLButtonElement>('button:enabled')?.focus({ preventScroll: true }));
  }

  async function read(row: WorkNotice) {
    if (busy || !workAttention.updates.includes(row)) return;
    const owner = approvalFeed.user;
    busy = row.revision;
    failed = retry = '';
    await notifications.markManyRead(row.ids);
    if (owner !== approvalFeed.user || row.workspace !== ws.currentId || busy !== row.revision) return;
    busy = '';
    if (notifications.notices.some(n => n.id === row.notice.id && !n.read && n.created_at === row.notice.created_at)) {
      failed = 'Couldn’t mark this update as read.';
      retry = row.revision;
    } else {
      void tick().then(() => area?.querySelector<HTMLButtonElement>('button:enabled')?.focus({ preventScroll: true }));
    }
  }
</script>

{#snippet notice(row: WorkNotice)}
  {@const task = scheduledFor(row, tasks)}
  <div class="update">
    <button class="open-update" title={row.notice.title} onclick={() => notifications.runAction(row.notice)}>
      <span>{row.label}</span>
      <strong class="ellipsis" dir="auto">{row.notice.title}</strong>
    </button>
    <div class="options">
      <button class="btn small ghost" disabled={!!busy} aria-label={'Snooze ' + row.notice.title + ' for 15 minutes'}
        onclick={() => snooze(row)}>Snooze 15 min</button>
      <BuildPicker id={row.revision} />
      {#if row.label === 'Failed' && task && row.run}
        <FirstFailure task={task.id} run={row.run} title={row.notice.title} />
      {/if}
      {#if retry === row.revision}
        <LoadState variant="compact" what="notification status" errorTitle="Action didn’t complete"
          error={failed} empty onretry={() => read(row)} />
      {:else}
        <button class="btn small" disabled={!!busy} onclick={() => read(row)}>Mark read</button>
      {/if}
    </div>
  </div>
{/snippet}

{#if workAttention.updates.length || busy || notifications.error}
  <section bind:this={area} aria-labelledby="work-updates">
    <h3 id="work-updates">Work updates ({workAttention.updates.length})</h3>
    <div class="updates">
      {#if notifications.error}
        <LoadState variant="compact" what="work updates" error={notifications.error} empty={workAttention.updates.length === 0} onretry={() => void notifications.load()} />
      {/if}
      {#if busy}<p use:announceShown={'Marking as read…'}>Marking as read…</p>{/if}
      {#if failed && !retry}<p class="failure" use:announceShown={failed}>{failed}</p>{/if}
      {#each groups.slice(0, expanded ? undefined : 5) as group (group[0].revision)}
        {#if group.length > 1}
          <details>
            <summary>{scheduledFor(group[0], tasks)?.provider} · Check sign-in · {group.length} affected jobs</summary>
            <button class="btn small" onclick={() => router.go('settings/agent-accounts')}>Check agent accounts</button>
            {#each group as row (row.revision)}
              {@render notice(row)}
            {/each}
          </details>
        {:else}
          {@render notice(group[0])}
        {/if}
      {/each}
      {#if groups.length > 5}
        <button class="btn small ghost" aria-expanded={expanded} onclick={() => expanded = !expanded}>
          {expanded ? 'Show less' : groups.length - 5 + ' more'}
        </button>
      {/if}
    </div>
  </section>
{/if}

<style>
  summary { cursor: pointer; padding: var(--sp-3); overflow-wrap: anywhere; font-weight: 600; }
  h3 { font-size: var(--fs-m); margin: 0; margin-block-end: var(--sp-3); }
  .updates { padding: var(--sp-3); border-radius: var(--radius-l); background: var(--surface); box-shadow: var(--shadow-card); }
  .update, .options { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; }
  .update { padding: var(--sp-2); }
  .options { margin-inline-start: auto; }
  .open-update {
    text-align: start; display: flex; flex-direction: column; flex: 1 1 180px; min-inline-size: 0; gap: var(--sp-2);
    background: transparent; color: var(--text); border: 0; padding: var(--sp-2); border-radius: var(--radius-s); cursor: pointer;
  }
  .open-update:hover { background: var(--hover); }
  .open-update:focus-visible { outline: 2px solid var(--accent-text); }
  .open-update span, p { color: var(--text-dim); font-size: var(--fs-s); }
  .open-update strong { max-inline-size: 100%; font-weight: 600; }
  .failure { color: var(--danger); }
  @media (max-width: 640px), (pointer: coarse) {
    button { min-block-size: 44px; }
  }
</style>
