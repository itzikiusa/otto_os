<script lang="ts">
  // The Navigator's pinned "Now" block: up to three things waiting on the
  // person — MCP approvals, sessions / threads asking — from the Triage Bar's
  // own list (shell/triage.svelte.ts), each one a jump. The head counts them
  // (the number Home shows, needsNow.ts) and what runs; when items wait on you it folds the block, and when only
  // background work is running it jumps straight to what is running.
  import Icon, { type IconName } from '../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { lsGet, lsSet } from '../lib/storage';
  import { workingNow, workingPlaces } from '../lib/workingNow';
  import { router } from '../lib/router.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { needsNow } from './needsNow';
  import { triage } from './triage.svelte';
  import { approvalAsk, type TriageItem } from './triageModel';

  const LS_FOLD = 'otto_nav_now_folded';
  const MAX_ROWS = 3;
  const SOURCE: Record<TriageItem['kind'], string> = { approval: 'MCP', thread: 'Threads', workflow: 'Workflows', session: 'Agents' };
  const ICON: Record<TriageItem['kind'], IconName> = { approval: 'shield', thread: 'threads', workflow: 'split', session: 'terminal' };

  let folded = $state(lsGet(LS_FOLD) === '1');
  const needs = $derived(needsNow());
  const items = $derived(needs.items);
  const waits = $derived(needs.here + needs.elsewhere);
  const now = $derived(workingNow());
  const running = $derived(now.total);
  const hidden = $derived(Math.max(0, (needs.here || needs.elsewhere) - Math.min(items.length, MAX_ROWS)));
  /** Beside rows of this workspace: how many wait in the others. */
  const away = $derived(needs.here > 0 ? needs.elsewhere : 0);
  const moreText = $derived([hidden ? `+${hidden} more` : '', away ? `${away} elsewhere` : ''].filter(Boolean).join(', '));
  triage.watchApprovals();

  function onHeadClick(e: MouseEvent): void {
    if (waits > 0) {
      folded = !folded;
      lsSet(LS_FOLD, folded ? '1' : '0');
      return;
    }
    // Nothing waiting on you, only running work: jump straight to it (or pick when multiple kinds run).
    const sources = workingPlaces(now);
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
  /** Otto's own tools without their prefix: the row has little room. */
  const label = (it: TriageItem): string => (it.approval ? approvalAsk(it.approval).replace(/^Approve otto\./, 'Approve ') : it.title);
</script>

{#if waits > 0 || running > 0}
  <section class="now" aria-label="Now" data-testid="nav-now">
    <button
      type="button"
      class="now-h"
      aria-expanded={waits > 0 ? !folded : undefined}
      onclick={onHeadClick}
      title={waits > 0 ? (folded ? 'Show what needs you' : 'Hide what needs you') : 'Jump to running work'}
    >
      <span class="now-t ssh-title">Now</span>
      {#if waits > 0}<span class="now-needs ellipsis num">{needs.text}</span>{/if}
      <span class="now-grow"></span>
      {#if running > 0}<span class="now-sub now-run num"><span class="spinner nav-ring" aria-hidden="true"></span>{running} running</span>{/if}
      <Icon name={waits > 0 && !folded ? 'chevronDown' : 'chevronRight'} size={12} />
    </button>
    {#if waits > 0 && !folded}
      {#each items.slice(0, MAX_ROWS) as it (it.id)}
        <button type="button" class="now-row" onclick={() => jump(it)} title={`${label(it)} · ${it.title} · ${it.detail} · ${it.workspaceName}`} data-testid="nav-now-row">
          <span class="now-g" aria-hidden="true"><Icon name={ICON[it.kind]} size={14} /></span>
          <span class="sr-only">{it.kind === 'approval' ? 'Approval: ' : 'Waiting on you: '}</span>
          <span class="now-title ellipsis">{label(it)}</span>
          <span class="now-src">{SOURCE[it.kind]}</span>
        </button>
      {/each}
      {#if moreText}
        <button type="button" class="now-more" onclick={openTriage} aria-keyshortcuts="Meta+Shift+A" title="Open the Triage bar">
          <span class="ellipsis">{moreText}</span><kbd>⌘⇧A</kbd>
        </button>
      {/if}
    {/if}
  </section>
{/if}

<style>
  /* A section like the ones below it, not a box: the count and the icons carry
     the colour of what waits. */
  .now {
    margin-block: 0 4px;
    margin-inline: 8px;
    flex-shrink: 0;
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
    block-size: 26px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    color: var(--text-dim);
  }
  .now-t,
  .now-run {
    flex-shrink: 0;
  }
  .now-needs {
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
  }
  .now-grow {
    flex: 1;
  }
  .now-row {
    gap: 10px;
    block-size: 26px;
    padding-inline: 10px 8px;
    border-radius: var(--radius-s);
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
  /* As wide as a page's icon below, so the titles stand in one line. */
  .now-g {
    display: grid;
    place-items: center;
    inline-size: 16px;
    flex-shrink: 0;
    color: var(--badge-needs-text);
  }
  .now-title { flex: 1; }
  .now-src {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .now-more {
    block-size: 24px;
    padding-inline: 36px 8px; /* under the titles */
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    color: var(--text-dim);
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
