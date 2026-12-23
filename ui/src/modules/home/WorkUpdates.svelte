<script lang="ts">
  import { tick } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { workAttention } from '../../lib/stores/workAttention.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import type { WorkNotice } from '../../lib/workAttention';
  import HomeRow from './HomeRow.svelte';
  import { clockOrAge } from './homeText';

  const LOOK = {
    Approval: { icon: 'shield', tone: 'warning' },
    Blocked: { icon: 'pause', tone: 'warning' },
    Review: { icon: 'pr', tone: 'warning' },
    Failed: { icon: 'x', tone: 'danger' },
    Finished: { icon: 'check', tone: 'success' },
  } as const;
  /** The notice's first line, or what kind of update it is. */
  const said = (row: WorkNotice): string => row.notice.body?.trim().split('\n')[0] || row.label;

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

{#if workAttention.updates.length || busy || notifications.error}
  <section class="updates" bind:this={area} aria-label="Updates ({workAttention.updates.length})">
    <h3>Updates</h3>
    {#if notifications.error}
      <LoadState variant="compact" what="work updates" error={notifications.error} empty={workAttention.updates.length === 0} onretry={() => void notifications.load()} />
    {/if}
    {#if busy}<p use:announceShown={'Marking as read…'}>Marking as read…</p>{/if}
    {#if failed && !retry}<p class="failure" use:announceShown={failed}>{failed}</p>{/if}
    {#each workAttention.updates.slice(0, expanded ? undefined : 5) as row (row.revision)}
      <HomeRow
        icon={LOOK[row.label].icon}
        tone={LOOK[row.label].tone}
        says={row.label}
        title={row.notice.title}
        detail={said(row)}
        when={`, ${clockOrAge(row.notice.created_at, nowMinute(), rel)}`}
        onclick={() => notifications.runAction(row.notice)}
      >
        {#snippet actions()}
          <button type="button" class="btn small ghost" disabled={!!busy} title="Snooze 15 min" aria-label={'Snooze ' + row.notice.title + ' for 15 minutes'}
            onclick={() => snooze(row)}>Snooze</button>
          {#if retry === row.revision}
            <LoadState variant="compact" what="notification status" errorTitle="Action didn’t complete"
              error={failed} empty onretry={() => read(row)} />
          {:else}
            <button type="button" class="btn small ghost" disabled={!!busy} onclick={() => read(row)}>Mark read</button>
          {/if}
          <button type="button" class="btn small" aria-label={'Open ' + row.notice.title} onclick={() => notifications.runAction(row.notice)}>Open</button>
        {/snippet}
      </HomeRow>
    {/each}
    {#if workAttention.updates.length > 5}
      <button type="button" class="more" aria-expanded={expanded} onclick={() => expanded = !expanded}>
        {expanded ? 'Show less' : workAttention.updates.length - 5 + ' more'}
      </button>
    {/if}
  </section>
{/if}

<style>
  .updates { margin-block-start: var(--sp-8); }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  p { margin: 0; padding-block: var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
  .failure { color: var(--danger); }
  .more { padding: var(--sp-4) 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-s); cursor: pointer; }
  @media (max-width: 640px), (pointer: coarse) {
    .more { min-block-size: 44px; }
  }
</style>
