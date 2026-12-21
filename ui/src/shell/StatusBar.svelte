<script module lang="ts">
  import { getDateTimeFormat } from '../lib/intlCache';
  // Singleton formatters — allocated once per window instead of per minute tick.
  const TIME_FMT = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  const DATE_FMT = getDateTimeFormat(undefined, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' });
</script>

<script lang="ts">
  // Status bar: working agents · event stream · current branch ·
  // machine load · network listener · clock · Side panel toggle.
  import Icon from '../lib/components/Icon.svelte';
  import Modal from '../lib/components/Modal.svelte';
  import { rowMenu } from '../lib/rowMenu';
  import { copyText, copyWithToast } from '../lib/clipboard';
  import { announceShown } from '../lib/announce.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { barStore } from '../lib/stores/bar.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { agentRunsWorking } from '../lib/stores/agentRunsWorking.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { events } from '../lib/events.svelte';
  import { pageChrome } from '../lib/stores/pageChrome.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { router } from '../lib/router.svelte';
  import { nowMinute } from '../lib/stores/now.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { sidePanelChrome } from '../lib/stores/sidePanelChrome.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';
  import { keepAwake, timeLeft } from '../lib/keepAwake.svelte';
  import { daemonStatus } from '../modules/settings/daemonStatus.svelte';
  import { listenerIndicator } from '../modules/settings/daemonIndicators';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { MachineChipChunk } from './lazyDialogs';
  import { triage } from './triage.svelte';
  import './sidePanelBadges.svelte'; // registers the Side panel's live badges (sidePanelChrome.badges)

  let { restart, onprobe, details = $bindable(false) }: { details?: boolean; restart?: 'pending' | 'failed'; onprobe?: () => void } = $props();
  const live = $derived(!restart && events.state === 'connected');

  $effect(() => {
    daemonStatus.ensureSecrets(auth.me?.id, auth.isRoot);
  });
  $effect(() => {
    if (events.bootId !== null) daemonStatus.refreshPosture(auth.isRoot);
  });
  const listener = $derived(listenerIndicator(auth.meta?.network_listener, daemonStatus.posture));

  const sessionsWorking = $derived(ws.workingCount);
  const personalAgentsWorking = $derived(agentRunsWorking.count);
  const threadsWorking = $derived(ws.threadsWorkingCount);
  const wfWorking = $derived(
    ws.activeWorkflowRuns.filter(
      (r) =>
        r.overview?.state !== 'paused' &&
        !(r.overview ? ['needs_you', 'blocked', 'exhausted'].includes(r.overview.state) : r.waiting_approval),
    ).length,
  );
  const totalWorking = $derived(sessionsWorking + personalAgentsWorking + threadsWorking + wfWorking);

  function onWorkingClick(e: MouseEvent): void {
    const active: { label: string; icon: string; count: number; route: string }[] = [];
    if (sessionsWorking > 0) active.push({ label: 'Agents', icon: 'terminal', count: sessionsWorking, route: 'agents' });
    if (personalAgentsWorking > 0) active.push({ label: 'Personal Agents', icon: 'sparkle', count: personalAgentsWorking, route: 'personal-agents' });
    if (threadsWorking > 0) active.push({ label: 'Threads', icon: 'threads', count: threadsWorking, route: 'threads' });
    if (wfWorking > 0) active.push({ label: 'Workflows', icon: 'split', count: wfWorking, route: 'workflows' });
    if (active.length <= 1) {
      router.go(active[0]?.route ?? 'agents');
      return;
    }
    const items: MenuItem[] = active.map((s) => ({
      label: s.label,
      icon: s.icon,
      hint: `${s.count} working`,
      action: () => router.go(s.route),
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items);
  }

  function openPrimaryRepo(): void {
    const repo = git.primary;
    if (repo) {
      git.openRepoTab(repo.id);
      router.go(`git/${encodeURIComponent(repo.id)}`);
    } else {
      router.go('git');
    }
  }

  // Keep an open sheet independent of the desktop status bar's breakpoint.
  // The selected repository must still be the one being inspected.
  let inspected = $state('');
  $effect(() => {
    if (details && inspected !== git.primary?.id) details = false;
  });
  function onBranchMenu(e: MouseEvent): void {
    const branch = git.primaryStatus?.branch;
    if (!branch) return;
    const repoName = git.primary?.name;
    ctxMenu.show(e, [
      { label: 'Repository details…', disabled: !git.primary, action: () => { if (git.primary) { inspected = git.primary.id; details = true; } } },
      {
        label: 'Copy branch',
        icon: 'copy',
        action: () => {
          void copyText(branch).then((ok) => {
            if (ok) toasts.info('Copied branch', branch);
          });
        },
      },
      { label: 'Open Git panel', icon: 'panel', action: () => ui.openRight('git') },
      { label: repoName ? `Open ${repoName} in Git` : 'Open Git', icon: 'branch', action: openPrimaryRepo },
    ]);
  }

  const nowDate = $derived(new Date(nowMinute()));
  const clock = $derived(TIME_FMT.format(nowDate));
  const fullDate = $derived(DATE_FMT.format(nowDate));
</script>

<!-- A page may trim the bar (Threads); a lost connection always shows it. -->
{#if (!viewport.navDrawer && !pageChrome.hideStatusBar) || !live}
<footer class="statusbar chrome-material">
  <div class="sb-group sb-left" class:recovering={!!restart}>
    <button
      type="button"
      class="sb-item sb-btn"
      onclick={onWorkingClick}
      title={live ? 'Working activity — click to jump' : 'Working activity (last known — reconnecting) — click to jump'}
    >
      <span class="working-dot" class:on={totalWorking > 0} class:stale={!live} aria-hidden="true"></span>
      All activity · {totalWorking} working
    </button>
    <span class="sr-only">
      {triage.items.length > 0 ? `${triage.items.length} ${triage.items.length === 1 ? 'needs' : 'need'} you` : ''}
    </span>
    {#if restart === 'failed'}
      <button type="button" class="sb-item sb-btn sb-warn" onclick={onprobe} title="Check whether Otto is ready"
        use:announceShown={{ text: 'Otto unavailable. Check again in the status bar.', assertive: true }}>
        Otto unavailable · Check again
      </button>
    {:else if restart}
      <button type="button" class="sb-item sb-btn" onclick={onprobe} title="Check whether Otto is ready"
        use:announceShown={'Restarting Otto…'}>
        <span class="spinner" aria-hidden="true"></span>
        Restarting Otto…
      </button>
    {:else if live}
      <span class="sb-item dim" title="Event stream: live">
        <span class="conn-dot connected" aria-hidden="true"></span>
        live
      </span>
    {:else}
      <button
        type="button"
        class="sb-item sb-btn dim"
        onclick={() => events.reconnectNow()}
        title="Event stream: {events.state} — live status may be out of date. Click to reconnect now"
      >
        <span class="conn-dot {events.state}" aria-hidden="true"></span>
        Reconnecting…
      </button>
    {/if}
  </div>

  {#if barStore.dock}
    <button type="button" class="dock" data-preserve-focus
      onclick={() => barStore.requestFocus()} title="Open the Otto bar to ask a question or run a command"
      aria-describedby={barStore.dock === 'unread' ? 'bar-unread' : undefined} aria-keyshortcuts="Meta+K">
      <Icon name="sparkle" size={12} />
      <span>Ask Otto</span>
      <kbd aria-hidden="true">⌘K</kbd>
      {#if barStore.dock === 'unread'}<span class="unread" aria-hidden="true"></span><span class="sr-only" id="bar-unread">New reply</span>{/if}
    </button>
  {/if}
  <div class="sb-group sb-right">
    {#if git.primaryStatus}
      {@const repoName = git.primary?.name}
      <button
        type="button"
        class="sb-item sb-btn sb-branch"
        onclick={openPrimaryRepo}
        use:rowMenu
        aria-keyshortcuts="Shift+F10"
        oncontextmenu={onBranchMenu}
        title={repoName
          ? `${repoName} (${git.primaryStatus.branch}) — click to open in Git, right-click for actions`
          : `Current branch: ${git.primaryStatus.branch} — click to open Git, right-click for actions`}
      >
        <Icon name="branch" size={12} />
        {#if repoName}<bdi class="sb-repo-name">{repoName}</bdi><span class="dim sb-sep" aria-hidden="true">/</span>{/if}
        <bdi class="sb-branch-name" dir="ltr">{git.primaryStatus.branch}</bdi>
        {#if git.primaryStatus.ahead > 0}<span class="dim">↑{git.primaryStatus.ahead}</span>{/if}
        {#if git.primaryStatus.behind > 0}<span class="dim">↓{git.primaryStatus.behind}</span>{/if}
      </button>
    {/if}
    <LazyMount lazy={MachineChipChunk} what="machine status" quiet />
    {#if daemonStatus.secretsUnencrypted}
      <button
        type="button"
        class="sb-item sb-btn sb-warn"
        onclick={() => router.go('settings/trust-safety')}
        title="Integration secrets are stored in a plaintext file. Open Trust & safety to encrypt them"
        aria-label="Secrets not encrypted — open Trust & safety"
        data-testid="statusbar-secrets-warning"
      >
        <Icon name="warning" size={12} />
        <span class="sb-warn-text">Secrets not encrypted</span>
      </button>
    {/if}
    <span class="sb-item dim sb-listener" class:pending={listener.pending} title={listener.title} data-testid="statusbar-listener">
      <Icon name="globe" size={12} />
      <span class="sb-truncate">{listener.text}</span>
    </span>
    {#if keepAwake.state.active}
      {@const left = timeLeft(keepAwake.state, nowMinute())}
      {@const what = `Keeping this Mac awake ${left ? `— ${left} left` : 'until turned off'}`}
      <button type="button" class="sb-item sb-btn" onclick={() => void keepAwake.stop()} title="{what}. Click to turn off" aria-label="{what}. Turn off">
        <Icon name="eye" size={12} />
        Awake{left ? ` · ${left}` : ''}
      </button>
    {/if}
    <span class="sb-item dim sb-clock" title={fullDate}>{clock}</span>
  </div>
  <!-- Only where no page header hosts the Side panel toggle (HeaderChrome). -->
  {#if !viewport.isPhone && sidePanelChrome.headerToggles === 0 && !sidePanelChrome.docked}
    <button
      type="button"
      class="sb-item sb-btn sb-panel"
      class:on={ui.sidePanelOpen}
      aria-expanded={ui.sidePanelOpen}
      aria-controls={ui.pagePanel?.id ?? 'side-panel-content'}
      aria-keyshortcuts="Meta+J"
      aria-label="Side panel"
      title={ui.sidePanelOpen ? 'Hide Side panel (⌘J)' : 'Show Side panel (⌘J)'}
      data-testid="statusbar-side-panel"
      onclick={() => ui.toggleRight()}
    >
      <Icon name={ui.sidePanelOpen ? 'panelOpen' : 'panel'} size={12} />
    </button>
  {/if}
</footer>
{/if}

{#if details && git.primary && inspected === git.primary.id}
  {@const repo = git.primary}
  <Modal title="Repository details" onclose={() => { details = false; }}>
    <div class="repo-info">
      <strong><bdi>{repo.name}</bdi></strong>
      <code dir="ltr">{repo.path}</code>
      {#if git.primaryStatus}<span>Branch · <bdi dir="ltr">{git.primaryStatus.branch}</bdi></span>{/if}
    </div>
    {#snippet footer()}
      <button class="btn" onclick={() => void copyWithToast(repo.path, 'the repository path')}>Copy path</button>
      <button class="btn" onclick={() => { details = false; }}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .repo-info { display: grid; gap: 10px; overflow-wrap: anywhere; }
  .repo-info code { unicode-bidi: isolate; user-select: text; white-space: pre-wrap; }
  .statusbar {
    block-size: 24px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-block: 0;
    padding-inline: 12px;
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    line-height: 1.2;
    color: var(--text-dim);
    flex-shrink: 0;
    min-inline-size: 0;
    overflow: hidden;
  }
  .sb-group {
    display: flex;
    align-items: center;
    gap: 12px;
    min-inline-size: 0;
    overflow: hidden;
  }
  .sb-left {
    flex: 0 1 auto;
  }
  .statusbar:has(.dock) .sb-left { flex: 1 1 0; }
  /* Keep the recovery action reachable even in a narrow workspace. */
  .statusbar .sb-left.recovering { min-inline-size: max-content; }
  .recovering .sb-btn { min-block-size: 20px; }
  @media (max-width: 1024px) {
    .recovering > :first-child { display: none; }
  }
  .dock {
    position: relative;
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 20px;
    padding-inline: 8px 4px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .dock :global(svg) {
    color: var(--accent-text);
  }
  .dock:hover {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .dock kbd {
    padding: 2px 4px;
  }
  .dock .unread {
    position: absolute;
    inset-block-start: -2px;
    inset-inline-end: -2px;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--accent-solid);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  .sb-right {
    flex: 1 1 0;
    justify-content: flex-end;
  }
  .sb-item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
    white-space: nowrap;
  }
  .sb-btn {
    border: none;
    background: transparent;
    cursor: pointer;
    font: inherit;
    color: inherit;
    padding-block: 2px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .sb-btn:hover { background: var(--hover); color: var(--text); }
  .sb-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .sb-branch {
    flex-shrink: 1;
    min-inline-size: 0;
    overflow: hidden;
  }
  .sb-repo-name {
    max-inline-size: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
  }
  .sb-sep { flex-shrink: 0; }
  .sb-branch-name {
    max-inline-size: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sb-listener {
    flex-shrink: 1;
    min-inline-size: 0;
    overflow: hidden;
  }
  .sb-truncate {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sb-clock { font-variant-numeric: tabular-nums; }
  .sb-panel {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .sb-panel:hover,
  .sb-panel.on { color: var(--text); }
  .sb-panel.on { background: var(--hover); }
  .working-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--status-idle);
  }
  .working-dot.on {
    background: var(--status-working);
    animation: otto-pulse 1.6s ease-in-out infinite;
  }
  .working-dot.on.stale {
    background: transparent;
    box-shadow: inset 0 0 0 1.5px var(--status-working);
    animation: none;
  }
  @media (prefers-reduced-motion: reduce) {
    .working-dot.on { animation: none; }
  }
  .sb-warn { color: var(--warning); font-weight: 600; }
  .pending { color: var(--warning); }
  @media (max-width: 640px) {
    .sb-warn-text { display: none; }
  }
  .conn-dot {
    inline-size: 6px;
    block-size: 6px;
    border-radius: 50%;
    background: var(--status-exited);
  }
  .conn-dot.connected { background: var(--status-working); }
  .conn-dot.connecting { background: var(--status-warn); }
</style>
