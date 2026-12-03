<script lang="ts">
  // The Navigator's pinned "Now" block: up to three things waiting on the
  // person — MCP approvals, sessions / threads asking — from the Triage Bar's
  // own list (shell/triage.svelte.ts), each one a jump. The head counts them
  // and what runs; when items wait on you it folds the block, and when only
  // background work is running it jumps straight to what is running.
  import Icon from '../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { lsGet, lsSet } from '../lib/storage';
  import { runningCount } from '../lib/navBadge';
  import { router } from '../lib/router.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { triage } from './triage.svelte';
  import { approvalAsk, type TriageItem } from './triageModel';

  const LS_FOLD = 'otto_nav_now_folded';
  const MAX_ROWS = 3;

  let folded = $state(lsGet(LS_FOLD) === '1');
  const items = $derived(triage.items);
  const running = $derived(runningCount());
  const needsText = $derived(items.length === 1 ? '1 needs you' : `${items.length} need you`);
  const wfRunning = $derived(
    ws.activeWorkflowRuns.filter(
      (r) =>
        r.overview?.state !== 'paused' &&
        !(r.overview ? ['needs_you', 'blocked', 'exhausted'].includes(r.overview.state) : r.waiting_approval),
    ).length,
  );

  triage.watchApprovals();

  function onHeadClick(e: MouseEvent): void {
    if (items.length > 0) {
      folded = !folded;
      lsSet(LS_FOLD, folded ? '1' : '0');
      return;
    }
    // Nothing waiting on you, only running work: jump straight to it (or pick when multiple kinds run).
    const sources: { label: string; icon: string; count: number; route: string }[] = [];
    if (ws.workingCount > 0) sources.push({ label: 'Agents', icon: 'terminal', count: ws.workingCount, route: 'agents' });
    if (ws.threadsWorkingCount > 0) sources.push({ label: 'Threads', icon: 'threads', count: ws.threadsWorkingCount, route: 'threads' });
    if (wfRunning > 0) sources.push({ label: 'Workflows', icon: 'split', count: wfRunning, route: 'workflows' });
    if (sources.length <= 1) {
      ui.navDrawerOpen = false;
      router.openModule(sources[0]?.route ?? 'agents');
      return;
    }
    const menu: MenuItem[] = sources.map((s) => ({
      label: s.label,
      icon: s.icon,
      hint: `${s.count} running`,
      action: () => {
        ui.navDrawerOpen = false;
        router.openModule(s.route);
      },
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, menu);
  }

  function jump(it: TriageItem): void {
    ui.navDrawerOpen = false;
    void triage.jumpTo(it);
  }
  function openTriage(): void {
    ui.navDrawerOpen = false;
    triage.show();
  }
  /** Lead with what is asked (the tool and its target), not the server. */
  const label = (it: TriageItem): string => (it.approval ? approvalAsk(it.approval) : it.title);
  const source = (it: TriageItem): string => (it.kind === 'approval' ? 'MCP' : it.kind === 'thread' ? 'Threads' : 'Agents');
</script>

{#if items.length > 0 || running > 0}
  <section class="now" class:urgent={items.length > 0} aria-label="Now" data-testid="nav-now">
    <button
      type="button"
      class="now-h"
      aria-expanded={items.length > 0 ? !folded : undefined}
      onclick={onHeadClick}
      title={items.length > 0 ? (folded ? 'Show what needs you' : 'Hide what needs you') : 'Jump to running work'}
    >
      <span class="now-t">Now</span>
      {#if items.length > 0}<span class="now-needs">{needsText}</span>{/if}
      <span class="now-grow"></span>
      {#if running > 0}<span class="now-sub now-run"><span class="spinner nav-ring" aria-hidden="true"></span>{running} running</span>{/if}
      {#if items.length > 0}
        <Icon name={folded ? 'chevronRight' : 'chevronDown'} size={12} />
      {:else}
        <Icon name="chevronRight" size={12} />
      {/if}
    </button>
    {#if items.length > 0 && !folded}
      {#each items.slice(0, MAX_ROWS) as it (it.id)}
        <button type="button" class="now-row" onclick={() => jump(it)} title={`${label(it)} · ${it.title} · ${it.detail} · ${it.workspaceName}`} data-testid="nav-now-row">
          <span class="now-g" aria-hidden="true">
            <Icon name={it.kind === 'approval' ? 'shield' : 'hand'} size={12} />
          </span>
          <span class="sr-only">{it.kind === 'approval' ? 'Approval: ' : 'Waiting on you: '}</span>
          <span class="now-title">{label(it)}</span>
          <span class="now-src">{source(it)}</span>
        </button>
      {/each}
      {#if items.length > MAX_ROWS}
        <button type="button" class="now-more" onclick={openTriage} aria-keyshortcuts="Meta+Shift+A" title="Open the Triage bar">
          +{items.length - MAX_ROWS} more<kbd>⌘⇧A</kbd>
        </button>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .now {
    margin-block: 0 6px;
    margin-inline: 8px;
    padding-block: 4px;
    border-radius: var(--radius-l);
    background: color-mix(in srgb, var(--surface) 55%, transparent);
    box-shadow: 0 0 0 0.5px var(--separator);
    flex-shrink: 0;
  }
  .now.urgent {
    background: var(--warning-soft);
    box-shadow: inset 0 0 0 0.5px color-mix(in srgb, var(--warning) 30%, transparent);
  }
  .now-h,
  .now-row,
  .now-more {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  /* One line, always: the needs count gives way (ellipsis), never the
     running counter. */
  .now-h {
    white-space: nowrap;
    block-size: 24px;
    padding-inline: 10px 8px;
    border-radius: var(--radius-m);
    color: var(--text-dim);
  }
  .now-t {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .now-t,
  .now-run {
    flex-shrink: 0;
  }
  .now-needs {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--badge-needs-text);
  }
  .now-sub {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .now-run {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-variant-numeric: tabular-nums;
  }
  .now-grow {
    flex: 1;
  }
  .now-row {
    gap: 8px;
    block-size: 30px;
    margin-inline: 4px;
    padding-inline: 6px;
    inline-size: calc(100% - 8px);
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
  }
  .now-h:hover,
  .now-row:hover,
  .now-more:hover {
    background: var(--hover);
  }
  .now-h:focus-visible,
  .now-row:focus-visible,
  .now-more:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  /* The waiting glyph: a filled warning disc with a crisp icon knocked out. */
  .now-g {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 18px;
    block-size: 18px;
    border-radius: 50%;
    background: var(--badge-solid-needs);
    color: var(--badge-solid-text);
  }
  .now-title {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .now-src {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .now-more {
    block-size: 26px;
    margin-inline: 4px;
    padding-inline: 6px;
    inline-size: calc(100% - 8px);
    border-radius: var(--radius-m);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--accent-text);
  }
  .now-more kbd {
    margin-inline-start: auto;
    padding-block: 1px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    background: var(--field-fill);
    box-shadow: inset 0 0 0 0.5px var(--border);
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .now-row {
      block-size: 40px;
      font-size: var(--fs-m);
    }
    .now-h,
    .now-more {
      min-block-size: 32px;
    }
  }
</style>
