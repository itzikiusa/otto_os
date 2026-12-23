<script lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  import type { Session } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { tick, untrack } from 'svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { sessionUsage } from '../../lib/stores/sessionUsage.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import SharedEdits from './SharedEdits.svelte';
  import type { WorkRuntime } from './workEvidence';
  import type { sessionOverview } from './agentsInbox';

  let { rows, runtime, hideThreads, multiWorkspace, usageWs, canUsage, refreshing, refresh, onclose, onopen }: {
    rows: ReturnType<typeof sessionOverview>;
    runtime: WorkRuntime | null;
    hideThreads: boolean;
    multiWorkspace: boolean;
    usageWs: string;
    canUsage: boolean;
    refreshing: boolean;
    refresh: () => Promise<void>;
    onclose: () => void;
    onopen: (session: Session) => void;
  } = $props();

  const WorkLog = lazyComponent(() => import('./WorkLog.svelte'));
  let logging = $state(false);
  let logButton = $state<HTMLButtonElement>();
  function closeLog() {
    logging = false;
    void tick().then(() => logButton?.focus());
  }
  const Checkpoints = lazyComponent(() => import('./AgentCheckpoints.svelte'));
  const canRestore = $derived(ws.currentId && ws.myRole !== 'viewer' && !auth.isImpersonating && auth.can('agents', 'edit'));
  let restoring = $state(false);
  let inspecting = $state(false);
  let attentionOnly = $state(false);
  const attention = $derived(rows.filter(r => r.kind === 'needs' || r.kind === 'failed'));
  const visible = $derived(attentionOnly ? attention : rows);
  const stale = $derived(rows.filter(r => r.stale).length);
  // Read at most one workspace rollup on demand. Expanding the scope must
  // never trigger a workspace or per-session request fanout.
  $effect(() => {
    const id = usageWs;
    if (canUsage) untrack(() => void sessionUsage.loadWorkspace(id));
  });
  const usageAt = $derived(canUsage && sessionUsage.available ? sessionUsage.workspaceReadAt[usageWs] : null);
  const cost = getNumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 3 });
  // A split can have focus while the route still names its sibling. A
  // same-hash navigation then does nothing, so explicitly focus the pane.
  function openSession(session: Session) {
    const pane = ws.panes.indexOf(session.id);
    if (pane >= 0 && session.workspace_id === ws.currentId && !session.archived) {
      ws.focusPane(pane);
      onclose();
    } else onopen(session);
  }
  function nextStep(row: typeof rows[number]): string {
    if (row.stale) return 'Last known · Refresh to confirm';
    if (row.kind === 'failed') return 'Review failure';
    if (row.kind !== 'needs') return '';
    if (row.status === 'Question') return 'Answer question';
    if (row.status === 'Approval') return 'Review request';
    return 'Check session';
  }
  // On a phone the open session hides its sibling inbox. Keep the dialog
  // visible and keyboard-accessible when a desktop window narrows mid-review.
  function portal(node: HTMLElement) {
    // The shared confirmation dialog lives inside the app. Keep it last in
    // DOM order so the modal stack gives it both pointer and keyboard focus.
    document.body.prepend(node);
    return { destroy: () => node.remove() };
  }
</script>

<div use:portal>
<Modal title="Session overview" width={780} dismissable={!restoring} {onclose}>
  <div class="overview">
    {#if logging}
      <LazyMount lazy={WorkLog} what="work log" onerror={closeLog}
        props={{ rows, runtime, onopen: openSession, onclose, usageAt, usageWs, refresh, refreshing, onbusy: (v: boolean) => (restoring = v), onback: closeLog }} />
    {:else if inspecting && canRestore}
      <LazyMount lazy={Checkpoints} what="file checkpoints" onerror={() => (inspecting = false)}
        props={{ rows, onclose, onbusy: (value: boolean) => (restoring = value), onback: () => (inspecting = false) }} />
    {:else}
    <div class="filters">
      <span>{rows.length} sessions · {multiWorkspace ? 'All workspaces' : 'Current workspace and scratch'}{hideThreads ? ' · Threads hidden' : ''}</span>
      <button type="button" class="btn small" aria-pressed={attentionOnly} onclick={() => (attentionOnly = !attentionOnly)}>Needs review ({attention.length})</button>
      <button type="button" class="btn small" bind:this={logButton} onclick={() => (logging = true)}>Work log</button>
      {#if canRestore}
        <button type="button" class="btn small" onclick={() => (inspecting = true)}>File checkpoints…</button>
      {/if}
      <button type="button" class="btn small" disabled={refreshing} onclick={() => void refresh()}>Refresh sessions</button>
    </div>
    {#if stale}
      <p class="stale">Updates are delayed for {stale} {stale === 1 ? 'session' : 'sessions'}. Status and review counts may have changed.</p>
    {/if}
    {#if canUsage}
      <LoadState what="usage" variant="compact" rows={1}
        error={sessionUsage.workspaceLoad[usageWs] === 'error' ? 'Cost information may be incomplete.' : null}
        loading={sessionUsage.workspaceLoad[usageWs] === 'loading'}
        empty={!usageAt && sessionUsage.workspaceLoad[usageWs] !== 'ready'}
        onretry={() => void sessionUsage.loadWorkspace(usageWs, true)}>
        <p>{usageAt ? 'Current workspace cost · Last 30 days · Read ' + rel(usageAt, { long: true }) + ' · Missing costs are unknown.' : 'Usage tracking is unavailable.'}</p>
      </LoadState>
    {/if}
    {#if rows.length > 1}<SharedEdits {rows} {onopen} {onclose} />{/if}
    {#if !visible.length}
      <EmptyState title={attentionOnly ? 'No sessions need review' : 'No sessions in this view'}
        body={attentionOnly ? 'Show all sessions to see other activity.' : 'Open a session or change the scope in the inbox.'}
        actionLabel={attentionOnly ? 'Show all sessions' : undefined} onaction={() => (attentionOnly = false)} />
    {:else}
      <div class="sessions">
        {#each visible as row (row.session.id)}
          {@const s = row.session}
          {@const totals = usageAt && s.workspace_id === usageWs ? sessionUsage.byWorkspace[usageWs]?.[s.id] : null}
          <button type="button" class="entry" onclick={() => openSession(s)}>
            <span class="details">
              <strong dir="auto">{s.title}</strong>
              <span>{row.workspace} · {typeof s.meta?.nested_provider === "string" ? s.meta.nested_provider : s.provider} · Last activity {rel(s.last_active_at, { long: true })}</span>
              {#if row.parentTitle}<span>Delegated by {row.parentTitle}</span>{/if}
            </span>
            <span class="details state">
              <strong class:attention={row.kind === 'needs'} class:failed={row.kind === 'failed'}>{row.status}</strong>
              {#if nextStep(row)}<span>{nextStep(row)}</span>{/if}
              {#if totals && totals.events > 0 && Number.isFinite(totals.cost_usd)}<span>{cost.format(totals.cost_usd)}</span>{/if}
            </span>
          </button>
        {/each}
      </div>
    {/if}
    {/if}
  </div>
</Modal>
</div>

<style>
  .overview { color: var(--text-dim); font-size: var(--fs-s); }
  .filters { display: flex; flex-wrap: wrap; gap: var(--sp-2); align-items: center; }
  .filters span { margin-inline-end: auto; }
  [aria-pressed='true'] { background: var(--sel-fill); color: var(--text); box-shadow: var(--sel-edge); }
  p { margin-block: var(--sp-2); }
  .sessions { margin-block-start: var(--sp-3); }
  .entry { display: flex; justify-content: space-between; inline-size: 100%; gap: var(--sp-3); padding: var(--sp-3) var(--sp-2); font: inherit; color: inherit; background: transparent; border: 0; border-block-start: 1px solid var(--separator); text-align: start; cursor: pointer; }
  .entry:hover { background: var(--hover); }
  .entry:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .details { display: grid; gap: var(--sp-1); min-inline-size: 0; overflow-wrap: anywhere; }
  .state { text-align: end; max-inline-size: 42%; font-variant-numeric: tabular-nums; }
  strong { font-size: var(--fs-m); color: var(--text); }
  .attention, .stale { color: var(--warning); }
  .failed { color: var(--danger); }
</style>
