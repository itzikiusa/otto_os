<script lang="ts">
  // Pass 5 inline terminal guardrails strip (OT-05.04, OT-05.05, OT-05.08,
  // OT-05.11, OT-05.17, OT-05.19, OT-05.23). Renders ONLY when at least one
  // signal or command-search panel is active so idle terminals stay calm.
  import Icon from './Icon.svelte';
  import { announceShown } from '../announce.svelte';
  import { copyWithToast } from '../clipboard';
  import { plural } from '../plural';
  import {
    cleanCommandForCopy,
    searchCommandBlocks,
    type CommandBlock,
    type ExitStatusFilter,
    type ScrollbackGapBannerModel,
  } from './termScrollbackOps';
  import type {
    BellMuterState,
    BracketedPasteStatus,
    PtyDimensionAuthorityView,
    WriterReattachOffer,
  } from './termRuntimeGuards';

  let {
    gapBanner = null,
    ptyAuthority = null,
    writerOffer = null,
    bracketedPaste = null,
    bellState = null,
    commandBlocks = [],
    commandSearchOpen = false,
    onreloadhistory,
    ondismissgap,
    ontakesizecontrol,
    ontakewritecontrol,
    onackbracketedpaste,
    onunmutebell,
    onjumpcommand,
    onopencommandsearch,
    onclosecommandsearch,
  }: {
    gapBanner?: ScrollbackGapBannerModel | null;
    ptyAuthority?: PtyDimensionAuthorityView | null;
    writerOffer?: WriterReattachOffer | null;
    bracketedPaste?: BracketedPasteStatus | null;
    bellState?: BellMuterState | null;
    commandBlocks?: readonly CommandBlock[];
    commandSearchOpen?: boolean;
    onreloadhistory?: () => void;
    ondismissgap?: () => void;
    ontakesizecontrol?: () => void;
    ontakewritecontrol?: () => void;
    onackbracketedpaste?: () => void;
    onunmutebell?: () => void;
    onjumpcommand?: (block: CommandBlock) => void;
    onopencommandsearch?: (initialFilter?: 'all' | 'failed') => void;
    onclosecommandsearch?: () => void;
  } = $props();

  let cmdQuery = $state('');
  let statusFilter = $state<'all' | 'failed' | 'succeeded' | 'running'>('all');

  const exitFilter = $derived<ExitStatusFilter>(statusFilter);
  const cmdHits = $derived(
    commandSearchOpen
      ? searchCommandBlocks(commandBlocks, { query: cmdQuery, exitStatus: exitFilter })
      : [],
  );
  const failedBlockCount = $derived(
    commandBlocks.filter((b) => !b.running && b.exitCode !== null && b.exitCode !== 0).length,
  );

  const showAuthority = $derived(
    !!ptyAuthority &&
      (ptyAuthority.owner === 'other' ||
        ptyAuthority.diverged ||
        ptyAuthority.badgeText.startsWith('Size owner')),
  );
  const showWriter = $derived(!!writerOffer && writerOffer.mode === 'offer_read_only');
  const showGap = $derived(!!gapBanner?.visible);
  const showBp = $derived(!!bracketedPaste?.changedDuringReconnect && !!bracketedPaste.notice);
  const showBell = $derived(!!bellState?.pillLabel);
  const showFailedCue = $derived(!commandSearchOpen && failedBlockCount > 0 && !!onopencommandsearch);

  const anyVisible = $derived(
    showGap ||
      showAuthority ||
      showWriter ||
      showBp ||
      showBell ||
      showFailedCue ||
      commandSearchOpen,
  );

  function openCmdSearch(filter: 'all' | 'failed'): void {
    statusFilter = filter;
    onopencommandsearch?.(filter);
  }

  function copyCleanBlock(block: CommandBlock): void {
    const clean = cleanCommandForCopy(block.command);
    if (!clean) return;
    void copyWithToast(clean, 'Clean command copied');
  }
</script>

{#if anyVisible}
  <div class="term-p5-chrome" data-testid="term-p5-chrome">
    {#if showGap && gapBanner}
      <div class="p5-strip warn" use:announceShown={gapBanner.headline} data-testid="term-overflow-gap">
        <Icon name="warning" size={12} />
        <span class="p5-text" title={gapBanner.detail}>{gapBanner.headline}</span>
        {#if gapBanner.canReloadHistory && onreloadhistory}
          <button type="button" class="btn small ghost" onclick={onreloadhistory}>Reload history</button>
        {/if}
        {#if ondismissgap}
          <button type="button" class="icon-btn" onclick={ondismissgap} title="Dismiss scrollback gap" aria-label="Dismiss scrollback gap">
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
    {/if}

    {#if showWriter && writerOffer}
      <div class="p5-strip info" use:announceShown={writerOffer.headline} data-testid="term-writer-reattach">
        <Icon name="lock" size={12} />
        <span class="p5-text" title={writerOffer.detail}>{writerOffer.headline}</span>
        {#if writerOffer.canRequestWriteTakeover && ontakewritecontrol}
          <button type="button" class="btn small ghost" onclick={ontakewritecontrol}>Take write control</button>
        {/if}
      </div>
    {/if}

    {#if showAuthority && ptyAuthority}
      <div class="p5-strip neutral" use:announceShown={ptyAuthority.badgeText} data-testid="term-pty-authority">
        <Icon name="sliders" size={12} />
        <span class="p5-text" title={ptyAuthority.tooltip}>{ptyAuthority.badgeText}</span>
        {#if ptyAuthority.canTakeControl && ontakesizecontrol}
          <button type="button" class="btn small ghost" onclick={ontakesizecontrol}>Take size control</button>
        {/if}
      </div>
    {/if}

    {#if showBp && bracketedPaste?.notice}
      <div class="p5-strip warn" use:announceShown={bracketedPaste.notice} data-testid="term-bracketed-paste-drift">
        <Icon name="info" size={12} />
        <span class="p5-text">{bracketedPaste.notice}</span>
        {#if onackbracketedpaste}
          <button type="button" class="btn small ghost" onclick={onackbracketedpaste}>Got it</button>
        {/if}
      </div>
    {/if}

    {#if showBell && bellState?.pillLabel}
      <div class="p5-strip neutral" use:announceShown={bellState.pillLabel} data-testid="term-bell-muted">
        <Icon name="bell" size={12} />
        <span class="p5-text">{bellState.pillLabel}</span>
        {#if onunmutebell}
          <button type="button" class="btn small ghost" onclick={onunmutebell}>Unmute</button>
        {/if}
      </div>
    {/if}

    {#if showFailedCue}
      <div class="p5-strip neutral" data-testid="term-failed-commands-cue">
        <Icon name="search" size={12} />
        <span class="p5-text">{plural(failedBlockCount, 'failed command')} in scrollback</span>
        <button type="button" class="btn small ghost" onclick={() => openCmdSearch('failed')}>
          Filter failed
        </button>
        <button type="button" class="btn small ghost" onclick={() => openCmdSearch('all')}>
          All commands ({commandBlocks.length})
        </button>
      </div>
    {/if}

    {#if commandSearchOpen}
      <div class="p5-cmd-search" data-testid="term-command-search">
        <div class="p5-cmd-bar">
          <Icon name="search" size={12} />
          <input
            dir="auto"
            class="p5-cmd-input"
            type="search"
            bind:value={cmdQuery}
            placeholder="Filter commands or output…"
            aria-label="Search commands by boundary and exit status"
          />
          <div class="p5-cmd-filters" role="group" aria-label="Exit status filter">
            {#each (['all', 'failed', 'succeeded', 'running'] as const) as f (f)}
              <button
                type="button"
                class="p5-filter-btn"
                class:active={statusFilter === f}
                aria-pressed={statusFilter === f}
                onclick={() => (statusFilter = f)}
              >{f === 'all' ? 'All' : f === 'failed' ? 'Failed' : f === 'succeeded' ? 'OK' : 'Running'}</button>
            {/each}
          </div>
          <span class="p5-cmd-count">{plural(cmdHits.length, 'command')}</span>
          {#if onclosecommandsearch}
            <button type="button" class="icon-btn" onclick={onclosecommandsearch} title="Close command search" aria-label="Close command search">
              <Icon name="x" size={12} />
            </button>
          {/if}
        </div>
        {#if cmdHits.length > 0}
          <div class="p5-cmd-list" role="listbox" aria-label="Matching commands">
            {#each cmdHits.slice(-12) as hit (hit.block.id)}
              <div class="p5-cmd-row" role="option" aria-selected="false">
                <button
                  type="button"
                  class="p5-cmd-jump"
                  onclick={() => onjumpcommand?.(hit.block)}
                >
                  <span
                    class="p5-exit-pill"
                    class:ok={!hit.block.running && hit.block.exitCode === 0}
                    class:bad={!hit.block.running && hit.block.exitCode !== null && hit.block.exitCode !== 0}
                  >{hit.block.running ? 'run' : hit.block.exitCode ?? '–'}</span>
                  <code class="p5-cmd-text" dir="ltr">{hit.block.command || '(output)'}</code>
                </button>
                <button
                  type="button"
                  class="icon-btn"
                  title="Copy clean command (prompts & escapes removed)"
                  aria-label="Copy clean command"
                  onclick={() => copyCleanBlock(hit.block)}
                ><Icon name="copy" size={12} /></button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .term-p5-chrome {
    display: flex;
    flex-direction: column;
    border-block-end: 1px solid var(--border);
    background: var(--surface-2);
    z-index: 3;
  }
  .p5-strip {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-block-size: 26px;
    padding-block: 2px;
    padding-inline: 10px 6px;
    font-size: var(--fs-xs);
    color: var(--text);
    border-block-end: 1px solid var(--separator);
  }
  .p5-strip:last-child {
    border-block-end: 0;
  }
  .p5-strip.warn {
    background: var(--warning-soft);
  }
  .p5-strip.warn :global(svg) {
    color: var(--warning);
  }
  .p5-strip.info {
    background: var(--info-soft);
  }
  .p5-strip.info :global(svg) {
    color: var(--info);
  }
  .p5-strip.neutral :global(svg) {
    color: var(--text-dim);
  }
  .p5-text {
    flex: 1 1 auto;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .p5-cmd-search {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: 10px;
    background: var(--surface-2);
  }
  .p5-cmd-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .p5-cmd-input {
    flex: 1 1 140px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    padding-block: 4px;
    padding-inline: 8px;
    background: var(--surface);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .p5-cmd-filters {
    display: inline-flex;
    gap: 2px;
    flex-shrink: 0;
  }
  .p5-filter-btn {
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .p5-filter-btn.active {
    background: var(--accent-soft);
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .p5-cmd-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .p5-cmd-list {
    display: flex;
    flex-direction: column;
    max-block-size: 140px;
    overflow-y: auto;
    gap: 2px;
  }
  .p5-cmd-row {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-inline: 4px;
    border-radius: var(--radius-s);
  }
  .p5-cmd-row:hover {
    background: var(--hover);
  }
  .p5-cmd-jump {
    flex: 1 1 auto;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    border: 0;
    background: transparent;
    color: var(--text);
    text-align: start;
    padding-block: 4px;
    cursor: pointer;
  }
  .p5-exit-pill {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    padding-block: 0;
    padding-inline: 6px;
    border-radius: 999px;
    background: var(--surface-3);
    color: var(--text-dim);
  }
  .p5-exit-pill.ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .p5-exit-pill.bad {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .p5-cmd-text {
    flex: 1 1 auto;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
  }
</style>
