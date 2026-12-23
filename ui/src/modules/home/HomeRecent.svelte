<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { ApiError } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws, visibleOnThisDevice } from '../../lib/stores/workspace.svelte';
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { router } from '../../lib/router.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { taskPicker } from '../../lib/taskTargets.svelte';
  import { listedSession } from '../../lib/paletteSessions';
  import { sessionRoute } from '../../lib/stores/sessionBuckets';
  import { readHistory, removeRecent, clearRecent } from '../../lib/recentHistory';
  import { readTasks } from '../../lib/workspaceTasks';
  import { lightMode, lightRouteAllowed } from '../../lib/lightMode.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import ActionReceipts from './ActionReceipts.svelte';
  import HomeFold from './HomeFold.svelte';
  import HomeRow from './HomeRow.svelte';
  import WorkUpdates from './WorkUpdates.svelte';
  import SnoozedWork from './SnoozedWork.svelte';
  import { today } from './today.svelte';
  import { recentRows, type RecentRow } from './recentRows';

  let revision = $state(0);
  let unavailable = $state<Record<string, boolean>>({});
  let busy = $state('');
  let error = $state('');
  let area = $state<HTMLElement>();
  const scope = $derived({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' });
  const history = $derived.by(() => { void revision; return readHistory(scope); });
  const tasks = $derived.by(() => { void revision; void taskPicker.revision; return readTasks(scope); });
  const rows = $derived.by(() => {
    if (!scope.user || !ws.listSettled) return [];
    const designs = auth.can('design', 'view') ? today.designs.filter(d => !scope.workspace || d.workspace_id === scope.workspace) : [];
    const ended = auth.can('agents', 'view') ? ws.sessions.flatMap(s => {
      const status = ws.statusMap[s.id] ?? s.status;
      if (status !== 'exited' && status !== 'reconnectable') return [];
      if (s.workspace_id !== scope.workspace || s.kind !== 'agent' || ws.needsYou[s.id] || !listedSession(s) || !visibleOnThisDevice(s)) return [];
      const kind = sessionRoute(s, s.id, ws.sessionById).startsWith('threads/') ? 'threads' as const : 'agents' as const;
      return [{ id: s.id, title: s.title, at: s.last_active_at, kind, paused: status === 'reconnectable' }];
    }) : [];
    return recentRows(history, tasks?.tasks ?? [], designs, ended);
  });
  const expanded = $derived(!!today.expanded.recent);
  const ICONS: Record<string, IconName> = { agents: 'terminal', threads: 'threads', api: 'send', ci: 'pipeline', git: 'pr', ide: 'file', database: 'db', product: 'ticket', connection: 'plug', design: 'designHall' };
  const iconOf = (row: RecentRow): IconName => ICONS[row.link?.kind ?? row.kind] ?? 'clock';
  const ago = (at: number): string => at > 1 && Number.isFinite(at) && Math.abs(at) <= 8.64e15 ? `, ${rel(new Date(at).toISOString(), { long: true })}` : '';
  const inactive = 'Select the original database connection to reopen this query.';
  function disabled(row: RecentRow) {
    const kind = row.link?.kind ?? row.kind;
    if (lightMode.active && !lightRouteAllowed(kind === 'connection' ? 'connections' : kind)) return 'Unavailable in Light mode.';
    if (kind === 'connection') return auth.can('connections', 'view') || auth.can('database', 'view') ? '' : 'Connection access is unavailable.';
    if (!row.link) return '';
    const features = { git: 'git', api: 'api_client', product: 'product', ci: 'ci', ide: 'agents',
      agents: 'agents', threads: 'agents', database: 'database' } as const;
    if (!auth.can(features[row.link.kind], 'view')) return 'You no longer have access to this item.';
    if (row.link.kind === 'agents' || row.link.kind === 'threads') {
      const session = ws.getSession(row.link.id);
      if (session && (!listedSession(session) || session.workspace_id !== scope.workspace || !visibleOnThisDevice(session))) return 'Session unavailable on this device.';
    }
    if (row.link.kind === 'database' && (workbenchOpenState.selectedConnId !== row.link.connection || !workbenchOpenState.openConnIds.includes(row.link.connection))) return inactive;
    return '';
  }
  // A stale item can still be retried explicitly. Never continue somewhere
  // else silently after a failed lookup or a declined leave prompt.
  const usable = (row: RecentRow) => !unavailable[row.id] && !disabled(row);
  const resume = $derived(rows.find(r => r.task && usable(r)) ?? rows.find(usable));
  onMount(() => {
    const refresh = (event: Event) => {
      if (event instanceof StorageEvent && event.key && !event.key.startsWith('otto.recent.') && !event.key.startsWith('otto.tasks.')) return;
      revision++;
    };
    window.addEventListener('storage', refresh);
    window.addEventListener('otto:recent', refresh);
    return () => {
      window.removeEventListener('storage', refresh);
      window.removeEventListener('otto:recent', refresh);
    };
  });
  $effect(() => { void scope; error = ''; busy = ''; unavailable = {}; });

  async function open(row: RecentRow) {
    if (busy || disabled(row)) return;
    const origin = scope;
    const route = router.parts;
    const current = () => !!area?.isConnected && origin === scope && route === router.parts && busy === row.id && !disabled(row);
    error = '';
    busy = row.id;
    try {
      const { openRecent } = await import('./openRecent');
      if (current() && !await openRecent(origin, row, current) && current()) {
        error = 'Couldn’t reopen that item. Check its location and your access, or remove it from Recent.';
      }
    } catch (cause) {
      if (current()) error = cause instanceof ApiError && [403, 404].includes(cause.status)
        ? 'This item is missing or access changed. Remove it from Recent or retry the link.'
        : 'Couldn’t verify this item. Check the connection and try again.';
    } finally {
      if (current() && error) unavailable[row.id] = true;
      if (origin === scope) busy = '';
    }
  }

  function refresh(ok: boolean) {
    if (!ok) { error = 'Couldn’t update Recent. Check device storage and try again.'; return; }
    error = '';
    // Storage events reach other windows only. Refresh Home and its open
    // Work timeline here just as a new visit does.
    window.dispatchEvent(new Event('otto:recent'));
    void tick().then(() => area?.querySelector<HTMLButtonElement>('button:enabled')?.focus({ preventScroll: true }));
  }
  let clearing = false;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });

  async function clear(device: boolean) {
    if ((typeof busy === 'string' && busy) || (typeof clearing === 'boolean' && clearing) || (typeof destroyed === 'boolean' && destroyed)) return;
    const original = scope;
    const where = device ? 'all your workspaces on this device' : 'this workspace on this device';
    if (typeof clearing === 'boolean') clearing = true;
    let okAsk = false;
    try {
      okAsk = await confirmer.ask('Clear Recent for ' + where + '? Your saved tasks, designs and original items will stay in place.',
        { title: 'Clear recent history?', confirmLabel: 'Clear history' });
    } finally {
      if (typeof clearing === 'boolean') clearing = false;
    }
    if (!okAsk || original !== scope || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = clearRecent(original, device);
    refresh(ok);
    if (ok) toasts.success('Recent history cleared');
  }
  function clearMenu(e: MouseEvent) {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Clear this workspace…', action: () => clear(false) },
      { label: 'Clear all my workspaces on this device…', action: () => clear(true) },
    ], { align: 'end' });
  }
</script>

<WorkUpdates />
<div class="folds">
{#if rows.length || error}
  <div bind:this={area}>
    <HomeFold title="Recent ({rows.length})" card="recent" open={!!today.expanded.recentOpen || !!error} ontoggle={(open) => (today.expanded.recentOpen = open)}>
      {#snippet end()}
        {#if resume}
          <button type="button" class="btn small ghost resume" disabled={!!busy} title={resume.title} onclick={() => open(resume)}>
            <Icon name="play" size={12} /><span class="ellipsis">Continue {resume.task || resume.title}</span>
          </button>
        {/if}
        <button type="button" class="icon-btn" title="Manage recent history" aria-label="Manage recent history" aria-haspopup="menu"
          disabled={!!busy} onclick={clearMenu}><Icon name="more" size={16} /></button>
      {/snippet}
      {#if error}<p use:announceShown={error}>{error}</p>{/if}
      {#each rows.slice(0, expanded ? undefined : 5) as row (row.id)}
        {@const reason = disabled(row)}
        {@const label = reason && reason !== inactive ? 'Unavailable ' + row.kindName.toLowerCase() : row.title}
        <div class="recent-line">
          {#if reason}
            <HomeRow bare icon={iconOf(row)} title={label} detail={reason} />
          {:else}
            <HomeRow bare icon={iconOf(row)} title={row.title} detail={busy === row.id ? 'Checking access…' : `${row.kindName}, ${row.detail}`} when={busy === row.id ? '' : ago(row.at)}
              testid="home-row-{row.id}" state="recent" onclick={() => open(row)} />
          {/if}
          <button type="button" class="icon-btn" title="Remove from Recent" aria-label={'Remove ' + label + ' from Recent'}
            disabled={!!busy} onclick={() => refresh(removeRecent(scope, row.ids, row.keys, row.at))}><Icon name="x" size={14} /></button>
        </div>
      {/each}
      {#if rows.length > 5}
        <button type="button" class="more" aria-expanded={expanded} onclick={() => today.expanded.recent = !expanded}>
          {expanded ? 'Show less' : rows.length - 5 + ' more'}
        </button>
      {/if}
    </HomeFold>
  </div>
{/if}
<ActionReceipts />
<SnoozedWork />
</div>

<style>
  .folds { margin-block-start: var(--sp-8); }
  .recent-line { display: flex; align-items: center; gap: var(--sp-3); border-block-end: 1px solid var(--border); }
  .resume { min-inline-size: 0; }
  p { margin: 0; padding-block: var(--sp-3); overflow-wrap: anywhere; color: var(--danger); font-size: var(--fs-s); }
  .more { padding: var(--sp-4) 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-s); cursor: pointer; }
  @media (max-width: 640px), (pointer: coarse) {
    button { min-block-size: 44px; }
  }
</style>
