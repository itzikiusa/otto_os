<script lang="ts">
  import './graph/narrow.css';
  import { changeCount, changeNoun } from '../../lib/gitNextStep';
  import { tick, untrack } from 'svelte';
  import { graphCache } from './graph-cache';
  import { rowMenu } from '../../lib/rowMenu';
  import { plural } from '../../lib/plural'; import { fmtLocalDateTime } from '../../lib/dateFmt';
  import type { RepoStatusResp } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import { focusAppContent } from '../../lib/announce.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { detailFit, LIST_PANE, type PaneRange } from '../../lib/components/side/paneKeys';
  import { canOpenPrs } from '../../lib/api/git';
  import { rel } from '../../lib/stores/now.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { LANE_W, NODE_R, type LaneRow } from './graph-lanes';
  import { branchTracking } from './refTracking';
  import { normPath, primaryChip, shouldCollapseRow, stashShortMsg, type RefChip as Chip } from './ref-menus';
  import { createGraphActions } from './graph/graphActions.svelte';
  import { createGraphMenus } from './graph/graphMenus';
  import { createGraphData } from './graph/graphData.svelte';
  import { createGraphRefIndex } from './graph/graphRefIndex.svelte';
  import { createGraphViewport } from './graph/graphViewport.svelte';
  import { createGraphSelection } from './graph/graphSelection.svelte';
  import { createRefPopover } from './graph/refPopoverState.svelte';
  import HistoryPicker from './graph/HistoryPicker.svelte';
  import RefSidebar from './graph/RefSidebar.svelte';
  import GraphSearchBar from './GraphSearchBar.svelte';
  import RefChip from './graph/RefChip.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import CommitDetailPane from './graph/CommitDetailPane.svelte';

  interface Props {
    repoId: string;
    /** Absolute path of this repo tab (main or linked worktree). Used to tell
     *  "branch lives in another worktree" vs "this checkout". */
    repoPath?: string;
    /** Workspace that owns this repo — used when registering a worktree path. */
    workspaceId?: string;
    status: RepoStatusResp;
    onstatus: (s: RepoStatusResp) => void;
    /** Drag-to-merge: dropping branch `source` onto a different local branch
     *  `target` asks the parent to open the merge approval modal. Nothing merges
     *  here — the parent owns the modal + conflict-resolver routing. */
    onmergerequest?: (source: string, target: string) => void;
    /** Open the parent's conflict-resolver view (WIP panel's conflicted rows). */
    onresolveconflicts?: () => void;
  }
  let {
    repoId, repoPath = '', workspaceId = '', status,
    onstatus,
    onmergerequest,
    onresolveconflicts,
  }: Props = $props();

  /** History opens on the graph. On phones, Back reveals the Branches list. */
  let phoneOpen = $state(true);
  /** The Detail pane is a sheet over the graph right now (DetailPane decides). */
  let detailSheet = $state(false);
  // The sheet belongs to the graph: on a phone, whatever opens it (the
  // Changes action, an agent's WIP request) pushes the graph first.
  $effect(() => {
    if (sel.detailOpen && viewport.navDrawer) phoneOpen = true;
  });
  /** The Detail pane holds diffs, so it may grow past the shared range; the
   *  graph keeps 320 px beside it (its old commit-list floor) or the pane
   *  becomes a sheet. */
  const GRAPH_MIN = 320;
  let graph: HTMLDivElement;
  const DETAIL: PaneRange = { default: 440, min: 340, max: 1200 };

  let checkoutBusy = $state('');
  /** Path of the worktree currently being opened as a git tab (busy guard). */
  let openWtBusy = $state('');

  /** Absolute path of the repo tab we're viewing (main or linked worktree). */
  const currentRepoPath = $derived(
    normPath(repoPath || git.allRepos.find((r) => r.id === repoId)?.path || ''),
  );

  const cachedUi = untrack(() => graphCache.peek(repoId));
  const data = createGraphData({
    get repoId() { return repoId; },
    onstatus: (s) => onstatus(s),
    graphVisible: () => vp.visible(),
    onresolveconflicts: () => onresolveconflicts?.(),
  });
  const index = createGraphRefIndex({
    get refs() { return data.refs; },
    get commits() { return data.commits; },
    get stashes() { return data.stashes; },
    get worktrees() { return data.worktrees; },
    get status() { return status; },
    isForeignWorktree: (w) => actions.isForeignWorktree(w),
  });
  const vp = createGraphViewport({
    get commits() { return data.commits; },
    get laneNames() { return index.laneNames; },
    get headSha() { return index.headSha; },
    get loadingMore() { return data.loadingMore; },
    get hasMore() { return data.hasMore; },
    loadMore: () => void data.loadMore(),
    flushResync: () => data.flushResync(),
    initialScrollTop: cachedUi?.scrollTop,
    onscrolltop: (scrollTop) => graphCache.patchUi(repoId, { scrollTop }),
  });
  const sel = createGraphSelection({
    get repoId() { return repoId; },
    get status() { return status; },
    get compact() { return detailSheet; },
    // At initial selection the closed pane may not have reported its fit.
    // Use the rendered graph width, allowing for the inline divider.
    sheetOnOpen: () => detailSheet || detailFit(graph?.clientWidth ?? 0, DETAIL.default, DETAIL, GRAPH_MIN + 1).sheet,
    get phone() { return viewport.navDrawer; },
    showGraph: () => {
      if (!viewport.navDrawer) return Promise.resolve();
      phoneOpen = true;
      return tick();
    },
    get refs() { return data.refs; },
    get commits() { return data.commits; },
    get commitsLoading() { return data.commitsLoading; },
    get bySha() { return index.bySha; },
    get firstParentChild() { return index.firstParentChild; },
    has: (sha) => data.has(sha),
    loadUntil: (sha) => data.loadUntil(sha),
    chipsFor: (c) => index.chipsFor(c),
    branchTipCommit: (b) => index.branchTipCommit(b),
    scrollToCommit: (sha) => vp.scrollToCommit(sha),
    focusRow: (sha) => void vp.focusRow(sha),
    isHeadCommit: (c) => index.isHeadCommit(c),
    initialSelection: cachedUi ? { selectedSha: cachedUi.selectedSha, wipSelected: cachedUi.wipSelected, summaryOnly: cachedUi.summaryOnly } : undefined,
    onselectionchange: (s) => graphCache.patchUi(repoId, s),
  });
  const tabSha = $derived(vp.tabStop(sel.selectedSha)); // G-546: one Tab stop in the list
  function moveGraphSelection(e: KeyboardEvent, sha: string | null): void {
    const next = vp.keyTarget(e.key, vp.rowIndex(sha));
    if (next === null || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    e.preventDefault();
    const commit = vp.laneRows[next]?.commit;
    if (commit) {
      if (commit.sha !== sel.selectedSha) sel.selectCommit(commit, { quiet: detailSheet });
      void vp.focusRow(commit.sha, true);
    } else if (next === -1 && (status.changes.length || sel.wipSelected)) {
      if (!sel.wipSelected && !detailSheet) sel.selectWip();
      void vp.focusRow(null, true);
    }
  }

  // ── Actions and context menus (graph/graphActions, graph/graphMenus) ──────
  const actions = createGraphActions({
    get repoId() { return repoId; },
    get workspaceId() { return workspaceId; },
    get onstatus() { return onstatus; },
    get checkoutBusy() { return checkoutBusy; },
    set checkoutBusy(v) { checkoutBusy = v; },
    get openWtBusy() { return openWtBusy; },
    set openWtBusy(v) { openWtBusy = v; },
    get worktrees() { return data.worktrees; },
    set worktrees(v) { data.worktrees = v; },
    get submodules() { return data.submodules; },
    set submodules(v) { data.submodules = v; },
    get currentRepoPath() { return currentRepoPath; },
    get refKnowledge() { return index.refKnowledge; },
    normPath,
    adoptRefsRev: () => data.adoptRefsRev(),
    refreshAfter: (s) => data.refreshAfter(s),
    refreshAfterCheckout: (s, stashed) => data.refreshAfterCheckout(s, stashed),
    mutate: (path, body, okTitle, okDetail) => data.mutate(path, body, okTitle, okDetail),
    holdDiff: () => sel.holdDiff(),
    stashShortMsg,
    onresolveconflicts: () => onresolveconflicts?.(),
  });
  const menus = createGraphMenus(
    {
      get repoId() { return repoId; },
      get onmergerequest() { return onmergerequest; },
      get refs() { return data.refs; },
      get selectedCommit() { return sel.selectedCommit; },
      get worktreeByBranch() { return index.worktreeByBranch; },
      get worktreeBranches() { return index.worktreeBranches; },
      get refKnowledge() { return index.refKnowledge; },
      get baseBranch() { return index.baseBranch; },
      get canOpenPr() { return canOpenPrs(git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId)); },
      openCreatePr,
      chipsFor: (c) => index.chipsFor(c),
      setCleanupBase: (name) => data.setCleanupBase(name),
    },
    actions,
  );
  const { commitMenu, fileToolsMenu } = menus;

  // The "▾ +N" popover (graph/refPopoverState); its view loads on first open.
  const RefPopover = lazyComponent(() => import('./graph/RefPopover.svelte'));
  // The New pull request sheet loads with its first open (not with the graph).
  const CreatePrLazy = lazyComponent(() => import('./CreatePr.svelte'));
  const refPop = createRefPopover({
    get refs() { return data.refs; },
    get selectedSha() { return sel.selectedSha; },
    get worktreeByBranch() { return index.worktreeByBranch; },
    selectCommit: (c, opts) => sel.selectCommit(c, opts),
    holdDiff: () => sel.holdDiff(),
    checkout: (name, create) => actions.checkout(name, create),
    checkoutRemoteRef: (label) => actions.checkoutRemoteRef(label),
    openWorktree: (w) => actions.openWorktree(w),
    branchMenu: (e, b) => menus.branchMenu(e, b),
    tagMenu: (e, t) => menus.tagMenu(e, t),
  });

  // ── Create-PR sheet (branch / commit menus; `initialSource` pre-fills it). ──
  let createPrOpen = $state(false);
  let createPrSource = $state<string | undefined>(undefined);
  function openCreatePr(source: string): void {
    createPrSource = source;
    createPrOpen = true;
  }

  // WIP row: sits on the HEAD commit's lane (O(1) via `vp.wipCol`).
  const wipCol = $derived(vp.wipCol);
  const noun = $derived(changeNoun(status));
  const wipStagedCount = $derived(status.changes.filter((c) => c.staged).length);
  const wipConflictCount = $derived(status.changes.filter((c) => c.kind === 'conflicted').length);

  function fmtDateTitle(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? '' : fmtLocalDateTime(d);
  }

  // A file's history / blame or a compare (through `gitBridge`) takes the Detail pane while open.
  const FileHistoryLazy = lazyComponent(() => import('./FileHistoryPanel.svelte'));
  const BlameLazy = lazyComponent(() => import('./BlamePanel.svelte'));
  const CompareLazy = lazyComponent(() => import('./graph/ComparePane.svelte'));
  const fileTool = $derived(gitBridge.fileTool?.repoId === repoId ? gitBridge.fileTool : null);
  const detailTitle = $derived(
    fileTool ? { history: 'File history', blame: 'Blame', compare: 'Compare' }[fileTool.kind] : sel.wipSelected ? 'Changes' : 'Commit detail',
  );
  function closeDetail(): void {
    if (fileTool) gitBridge.closeFileTool();
    else sel.closeDetail();
  }
  /** Move focus into the file tool on open and back to its opener (the diff
   *  header's ⋯, still mounted under it) on close, never down to <body>. */
  function toolFocus(el: HTMLElement): () => void {
    const prev = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    el.focus({ preventScroll: true });
    return () => {
      const hadFocus = el.contains(document.activeElement);
      requestAnimationFrame(() => {
        if (!hadFocus && document.activeElement && document.activeElement !== document.body) return;
        if (prev?.isConnected) prev.focus({ preventScroll: true });
        else void focusAppContent();
      });
    };
  }
</script>

<!-- One commit-row ref chip — shared by the inline (single ref) and collapsed
     (primary ref) renderings so they never drift apart. -->
{#snippet chipView(chip: Chip, label: string)}
  <RefChip
    {chip}
    {label}
    tracking={branchTracking(chip.kind === 'head' || chip.kind === 'local' ? index.localBranchByName.get(chip.label) : undefined, status)}
    title={chip.kind === 'stash'
      ? `Stash · ${label}`
      : chip.current
        ? `Checked out · ${chip.label}`
        : chip.worktree
          ? `Worktree · ${chip.label} — open worktree (do not switch branch)`
          : chip.label}
  />
{/snippet}

<ListDetail
  module="git"
  pane="refs"
  name="Branches"
  open={phoneOpen}
  onback={() => (phoneOpen = false)}
  drawerBelow={LIST_PANE.min + GRAPH_MIN + 1}
  defaultWidth={278}
  legacy={{ w: 'otto_git_graph_side_width' }}
  testid="git-history"
>
  {#snippet list()}
    <RefSidebar {repoId}
      refs={data.refs} refsLoading={data.refsLoading} refsError={data.refsError}
      onretry={() => data.loadRefs(repoId)} {status} stashes={data.stashes}
      worktrees={data.worktrees} submodules={data.submodules} {currentRepoPath}
      {checkoutBusy} {openWtBusy} {index} {actions} {menus} selection={sel} {onmergerequest}
      initialState={cachedUi?.sidebarState}
      onstatechange={(sidebarState) => graphCache.patchUi(repoId, { sidebarState })}
    />
  {/snippet}

  <div class="graphview" bind:this={graph} class:touch={!viewport.isDesktop}>
  <HistoryPicker head={index.headSha} onhead={(sha) => void sel.revealSha(sha, 'HEAD', { quiet: detailSheet })} branch={status.branch} busy={!!checkoutBusy || !!openWtBusy} refs={data.refs} worktrees={data.worktrees}
    currentPath={currentRepoPath} onbranch={(b) => void sel.selectBranchRow(b)} onworktree={(w) => void actions.openWorktree(w)} />
  <GraphSearchBar {repoId} scope={data.scope} onscope={(s) => void data.setScope(s)} />
  <div class="graph-panel" class:tight={vp.tight} class:single-line={vp.singleLine} bind:this={vp.panelEl} onscroll={vp.onScroll}>
    {#if data.commitsError && data.commits.length === 0}
      <LoadState what="commits" error={data.commitsError} empty loading={data.commitsLoading} onretry={() => data.retryCommits()} />
    {:else if data.commitsLoading}
      <Skeleton rows={12} height={vp.rowH} label="commits" />
    {:else if data.commits.length === 0 && status.changes.length === 0 && !sel.wipSelected}
      <EmptyState variant="panel" icon="branch" title="No commits yet" body="Working tree changes and commits will appear here." />
    {:else}
      {#if data.refreshError}
        <div class="graph-stale">
          <LoadState what="the graph" error={data.refreshError} onretry={() => void data.reloadGraph()} />
        </div>
      {:else if data.refsStaleError && data.commits.length > 0}
        <!-- Two background ref reads in a row failed: branches may be stale. -->
        <div class="graph-stale">
          <LoadState what="branches" error={data.refsStaleError} onretry={() => void data.refreshAfter().catch(data.noteBackgroundRead)} />
        </div>
      {/if}
      <div class="graph-list">
        <div class="graph-head" aria-hidden="true">
          <span class="gh-branch" title="Branch / tag">BRANCH / TAG</span>
          <!-- The label is hidden (not clipped to "GRA") when a 1-lane gutter is
               too narrow to hold it at the readable size. -->
          <span class="gh-graph" class:gh-label-hidden={vp.gutterWidth < 40} style="width: {vp.gutterWidth}px" title="Graph">GRAPH</span>
          <span class="gh-msg">COMMIT MESSAGE</span>
        </div>
        {#if status.changes.length > 0 || sel.wipSelected}
          {@const cx = wipCol * LANE_W + LANE_W / 2}
          {@const rowH = vp.rowH}
          <button
            class="graph-row wip-row"
            style:height="{rowH}px"
            class:graph-row-selected={sel.wipSelected}
            onclick={sel.selectWip}
            onkeydown={(e) => moveGraphSelection(e, null)}
            title="Open working tree changes"
            aria-pressed={sel.wipSelected}
          >
            <div class="branch-cell">
              <span class="wip-chip mono">WIP</span>
            </div>
            <svg class="gutter" width={vp.gutterWidth} height={rowH} style="flex-shrink: 0; width: {vp.gutterWidth}px;">
              <!-- dashed stub hanging toward the HEAD commit's lane -->
              <line x1={cx} y1={rowH / 2 + NODE_R} x2={cx} y2={rowH} stroke="var(--accent)" stroke-width="1.5" stroke-dasharray="2 2" opacity="0.7" />
              {#if sel.wipSelected}
                <circle cx={cx} cy={rowH / 2} r={NODE_R + 3} fill="none" stroke="var(--accent)" stroke-width="1.5" opacity="0.55" />
              {/if}
              <circle cx={cx} cy={rowH / 2} r={NODE_R} fill="var(--surface)" stroke="var(--accent)" stroke-width="1.5" stroke-dasharray="2.5 1.8" />
            </svg>
            <div class="commit-info">
              <div class="ci-top">
                <span class="ci-subject wip-subject">Changes</span>
              </div>
              <div class="ci-meta">
                <span class="dim">
                  {status.changes.length ? `${plural(changeCount(status), noun)} changed` : 'No uncommitted changes'}{wipStagedCount > 0 ? ` · ${wipStagedCount} staged` : ''}
                </span>
                {#if wipConflictCount > 0}
                  <span class="wip-conflicts" title="{plural(wipConflictCount, 'conflicted file')} — open the WIP panel to resolve">
                    <Icon name="warning" size={12} /> {wipConflictCount} conflicted
                  </span>
                {/if}
              </div>
            </div>
          </button>
        {/if}
        <!-- Windowed rows: the spacers stand in for everything scrolled past /
             not yet reached, so the scrollbar reflects the FULL history while
             only ~a screenful of rows exists in the DOM. -->
        <div bind:this={vp.topSpacerEl} class="row-spacer" style="height: {vp.padTop}px" aria-hidden="true"></div>
        {#each vp.visibleRows as row (row.commit.sha)}
          {@render commitRow(row)}
        {/each}
        <div class="row-spacer" style="height: {vp.padBottom}px" aria-hidden="true"></div>
        <!-- History footer: more pages stream in on scroll, so this is a status
             line (and a manual fallback for anyone who can't scroll-trigger it),
             never a cap. -->
        <div class="graph-more">
          {#if data.loadingMore}
            <span class="spinner" role="img" aria-label="Loading more history" title="Loading more history"></span>
          {:else if data.hasMore}
            <button class="btn small" onclick={() => void data.loadMore()}>
              Load older commits
            </button>
          {:else}
            <span class="dim">{plural(data.commits.length, 'commit')} · beginning of history</span>
          {/if}
        </div>
      </div>
    {/if}
  </div>
  </div>

  <!-- Create-PR sheet, opened from a branch/commit context menu. -->
  {#if createPrOpen}
    <LazyMount lazy={CreatePrLazy} what="the New pull request sheet" quiet onerror={() => (createPrOpen = false)} props={{
      repoId, initialSource: createPrSource, onclose: () => (createPrOpen = false),
      oncreated: () => { createPrOpen = false; void data.refreshAfter(); },
    }} />
  {/if}

  {#snippet detail()}
    <DetailPane
      module="git"
      title={detailTitle}
      open={!!fileTool || sel.detailOpen}
      onclose={closeDetail}
      ontoggle={() => (fileTool || sel.detailOpen ? closeDetail() : sel.reopen())}
      range={DETAIL}
      minContent={GRAPH_MIN}
      bind:sheet={detailSheet}
      testid="git-detail"
    >
      {#snippet action()}
        {#if !fileTool && sel.wipSelected}<span class="dim">{plural(changeCount(status), noun)}</span>{/if}
      {/snippet}
      {#if fileTool}
        <div class="file-tool" tabindex="-1" {@attach toolFocus}>
          {#if fileTool.kind === 'history'}
            <LazyMount lazy={FileHistoryLazy} what="the file history" variant="panel" props={{ repoId, path: fileTool.path }} />
          {:else if fileTool.kind === 'blame'}
            <LazyMount lazy={BlameLazy} what="the blame view" variant="panel" props={{ repoId, path: fileTool.path, rev: fileTool.rev, line: fileTool.line }} />
          {:else}
            <LazyMount lazy={CompareLazy} what="the comparison" variant="panel" props={{ repoId, base: fileTool.base ?? '', rev: fileTool.rev ?? '' }} />
          {/if}
        </div>
      {/if}
      <!-- Stays mounted under the file tool: closing it returns to the same diff. -->
      <div class="detail-host" hidden={!!fileTool}>
        <CommitDetailPane
          {repoId}
          {status}
          {onstatus}
          onresolve={onresolveconflicts}
          compact={detailSheet}
          wipSelected={sel.wipSelected}
          selectedSha={sel.selectedSha}
          selectedCommit={sel.selectedCommit}
          chips={sel.selectedCommit ? index.chipsFor(sel.selectedCommit) : []}
          stashLabel={index.stashLabel}
          selectedBranch={sel.selectedBranch}
          diffSha={sel.diffSha}
          diffHeld={sel.diffHeld} summaryOnly={sel.summaryOnly}
          onresume={() => sel.selectedSha && sel.scheduleDiff(sel.selectedSha, 0)}
          onfiletools={fileToolsMenu}
          oncommitmenu={commitMenu}
          oncommitted={(sha) => { sel.selectWhenLoaded(sha); void data.refreshAfter(); }}
        />
      </div>
    </DetailPane>
  {/snippet}
</ListDetail>

<!-- Collapsed-row ref popover: rendered at the component root (position:fixed)
     so it clears the scroll container. -->
{#if refPop.menu}
  <LazyMount lazy={RefPopover} what="the ref list" quiet props={{ pop: refPop, menu: refPop.menu }} onerror={refPop.close} />
{/if}

<!-- One windowed commit row: the BRANCH / TAG cell, the SVG lane gutter and
     the subject / sha / author / date. -->
{#snippet commitRow(row: LaneRow)}
  {@const rowH = vp.rowH}
  {@const svgW = vp.gutterWidth}
  {@const cx = row.col * LANE_W + LANE_W / 2}
  {@const cy = rowH / 2}
  {@const isSelected = sel.selectedSha === row.commit.sha}
  {@const isHead = index.isHeadCommit(row.commit)}
  {@const isStash = index.isStashNode(row.commit.sha)}
  {@const chips = index.chipsFor(row.commit)}
  {@const collapsed = shouldCollapseRow(chips)}
  {@const spine = sel.highlightSpine}
  <div
    class="graph-row"
    style:height="{rowH}px"
    class:graph-row-selected={isSelected}
    class:graph-row-head={isHead}
    class:dimmed={spine !== null && !spine.has(row.commit.sha)}
    class:on-spine={spine !== null && spine.has(row.commit.sha)}
    class:stash-row-commit={isStash}
    class:row-pulse={vp.pulseSha === row.commit.sha}
    data-sha={row.commit.sha}
    title={isHead ? `${row.commit.subject} — you are here (HEAD)` : row.commit.subject}
  >
    {#if !vp.tight || collapsed}
    <div class="branch-cell">
      {#snippet selectRef(chip: Chip)}
        {@const label = chip.kind === 'stash' ? index.stashLabel(row.commit.sha) : chip.label}
        <button use:rowMenu class="ref-select" tabindex="-1" title={label} aria-label={`Select ${label}`}
          onclick={() => sel.selectCommit(row.commit)} oncontextmenu={(e) => commitMenu(e, row.commit)}>{@render chipView(chip, label)}</button>
      {/snippet}
      {#if collapsed}
        {#if !vp.tight}{@render selectRef(primaryChip(chips))}{/if}
        <button class="ref-expander" aria-label={`Show ${chips.length} refs for ${row.commit.subject}`}
          aria-haspopup="dialog" disabled={data.refsLoading || !data.refs}
          aria-expanded={refPop.menu?.commit.sha === row.commit.sha}
          title="{chips.length} refs on this commit — click to list"
          onclick={(e) => refPop.open(e, row.commit, chips)}
        ><Icon name="chevronDown" size={12} />{vp.tight ? chips.length : `+${chips.length - 1}`}</button>
      {:else}
        {#each chips as chip (chip.kind + chip.label)}{@render selectRef(chip)}{/each}
      {/if}
      {#if isHead && !vp.tight}<span class="head-badge" title="HEAD — checked-out commit">HEAD</span>{/if}
    </div>
    {/if}

    <button use:rowMenu class="graph-select" tabindex={row.commit.sha === tabSha ? 0 : -1} title={row.commit.subject} aria-label={row.commit.subject} aria-pressed={isSelected} onclick={() => sel.selectCommit(row.commit)} onkeydown={(e) => moveGraphSelection(e, row.commit.sha)} oncontextmenu={(e) => commitMenu(e, row.commit)}>
    <svg class="gutter" width={svgW} height={rowH} style="flex-shrink: 0; width: {svgW}px;">
      <!-- Lane lines (behind the node). Each segment gets an invisible WIDE
           companion stroke carrying the <title>: the real line is 1.5px, far
           too thin to hover, and a nested SVG <title> wins over the row's own
           title — so pointing at a line names its branch. -->
      {#each row.lines as line (`${line.kind}:${line.fromCol}:${line.toCol}:${line.color}`)}
        {@const x1 = line.fromCol * LANE_W + LANE_W / 2}
        {@const x2 = line.toCol * LANE_W + LANE_W / 2}
        {@const d =
          line.kind === 'vert'
            ? `M${x1},0 L${x1},${rowH}`
            : line.kind === 'converge'
              ? `M${x1},0 Q${x1},${cy - 10} ${cx},${cy}`
              : `M${cx},${cy} Q${cx},${cy + 10} ${x2},${rowH}`}
        <path d={d} stroke={line.color} stroke-width="1.5" fill="none" />
        {#if line.branch}
          <path class="lane-hit" d={d} fill="none">
            <title>{line.branch}</title>
          </path>
        {/if}
      {/each}
      {#if row.hiddenLanes}<text x={svgW - 1} y={cy + 3} text-anchor="end" font-size="9" fill="var(--text-dim)"><title>{plural(row.hiddenLanes, 'more lane')} not shown</title>+{row.hiddenLanes}</text>{/if}
      <!-- Faint leader line tying this row's ref chip(s) to their node. -->
      {#if chips.length > 0 && cx > NODE_R}
        <line x1={0} y1={cy} x2={cx - NODE_R} y2={cy} stroke={row.color} stroke-width="1" opacity="0.45" />
      {/if}
      <!-- The node's OWN lane, split around the node: the half above (only
           when a lane above feeds into it — a tip has nothing above) and the
           half below (only when it has a parent — a root has nothing below). -->
      {#if row.hasAbove}
        <line x1={cx} y1={0} x2={cx} y2={cy - NODE_R} stroke={row.color} stroke-width="1.5" />
      {/if}
      {#if row.hasBelow}
        <line x1={cx} y1={cy + NODE_R} x2={cx} y2={rowH} stroke={row.color} stroke-width="1.5" />
      {/if}
      <!-- node: dashed + muted for stash plumbing; a halo ring when selected -->
      {#if isStash}
        <circle cx={cx} cy={cy} r={NODE_R} fill="var(--surface)" stroke="var(--text-dim)" stroke-width="1.3" stroke-dasharray="2 1.6" />
      {:else}
        {#if isSelected}
          <circle cx={cx} cy={cy} r={NODE_R + 3} fill="none" stroke={row.color} stroke-width="1.5" opacity="0.55" />
        {/if}
        <circle cx={cx} cy={cy} r={NODE_R} fill={row.color} />
      {/if}
      <!-- The node's own column: one hit target spanning the full row height,
           so hovering this commit's dot OR its line names the lane's branch.
           Last in the SVG so it sits above the painted marks. -->
      {#if row.branch}
        <path class="lane-hit" d="M{cx},0 L{cx},{rowH}" fill="none">
          <title>{row.branch}</title>
        </path>
      {/if}
    </svg>

    <div class="commit-info">
      <div class="ci-top">
        <span class="ci-subject">{row.commit.subject}</span>
      </div>
      <div class="ci-meta">
        {#if vp.tight}<span class="mono ci-sha" dir="ltr">{row.commit.short_sha}</span>{/if}
        <span class="dim ci-author">{row.commit.author}</span>
        <span class="dim ci-date" title={fmtDateTitle(row.commit.date)}>{rel(row.commit.date, { compact: true })}</span>
        {#if vp.tight && (isHead || (chips.length && !collapsed))}
          <span class="branch-cell">
            {#each collapsed ? [] : chips as chip (chip.kind + chip.label)}
              {@render chipView(chip, chip.kind === 'stash' ? index.stashLabel(row.commit.sha) : chip.label)}
            {/each}
            {#if isHead}<span class="head-badge" title="HEAD — checked-out commit">HEAD</span>{/if}
          </span>
        {/if}
      </div>
    </div>
    {#if !vp.tight}<span class="mono ci-sha" dir="ltr">{row.commit.short_sha}</span>{/if}
    </button>
  </div>
{/snippet}

<style>
  .graphview {
    container: graph / inline-size;
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }

  .graph-panel {
    /* Width of the BRANCH / TAG column on every row (kept equal so labels align
       vertically). Narrows with the graph (the Detail pane beside it, a phone). */
    --branch-col-w: clamp(136px, 31cqi, 224px);
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: auto;
    overscroll-behavior: contain;
    scroll-padding-block-start: 28px;
  }
  @container graph (max-width: 640px) {
    .graph-panel {
      --branch-col-w: 136px; /* fits ▾+N and HEAD side by side (History opens on HEAD) */
    }
  }
  /* The Detail pane's body: the file tool, or the commit / WIP under it. */
  .file-tool,
  .detail-host {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .file-tool:focus {
    outline: none;
  }
  .detail-host[hidden] {
    display: none;
  }
  /* Repeated refresh failures: the stale bar rides above the sticky column
     header and stays put while the history scrolls. */
  .graph-stale {
    position: sticky;
    top: 0;
    z-index: 4;
  }
  .graph-list {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  /* Column header. Mirrors the row layout exactly (branch cell width, then the
     gutter width, then the message column) so the labels sit over what they
     name. Sticky against the scrolling history. */
  .graph-head {
    position: sticky;
    top: 0;
    z-index: 3;
    display: flex;
    align-items: center;
    height: 28px;
    flex-shrink: 0;
    padding-inline-end: 12px;
    background: var(--surface);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    color: var(--text-dim);
    user-select: none;
  }
  .graph-head .gh-branch {
    width: var(--branch-col-w, 168px);
    flex-shrink: 0;
    text-align: start;
    padding-inline: 6px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .graph-head .gh-graph {
    flex-shrink: 0;
    overflow: hidden;
    white-space: nowrap;
    text-align: center;
  }
  .graph-head .gh-label-hidden {
    visibility: hidden;
  }
  .graph-head .gh-msg {
    flex: 1;
    min-width: 0;
    padding: 0 8px;
    overflow: hidden;
    white-space: nowrap;
  }
  .graph-select, .ref-select {
    display: flex;
    align-items: center;
    background: transparent;
    border: 0;
    padding: 0;
    color: inherit;
    text-align: inherit;
    min-width: 0;
    cursor: pointer;
  }
  .graph-select { flex: 1; height: 100%; }
  .graph-select:focus-visible { outline: none; }
  /* min-width 0 down the chain (button → chip): an automatic minimum reads
     the label's full nowrap width as the floor, so a long branch name
     pushed out of the cell's start. The label keeps its own 3ch floor. */
  .ref-select { flex-shrink: 1; min-width: 0; min-block-size: 24px; overflow: hidden; }
  .graph-row:has(.graph-select:focus-visible), .wip-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .graph-row {
    position: relative;
    display: flex;
    align-items: center;
    width: 100%;
    padding: 0;
    padding-inline-end: 12px;
    border: none;
    border-block-end: 1px solid var(--separator);
    background: transparent;
    cursor: pointer;
    text-align: start;
    transition: background var(--dur-fast) ease-out;
  }
  .graph-row:hover {
    background: var(--hover);
  }
  .graph-row-selected,
  .graph-row-selected:hover {
    background: var(--accent-soft);
  }
  /* Jump-to-ref landing flash: GPU-composited opacity overlay (no background repaints). */
  .row-pulse::after { content: ''; position: absolute; inset: 0; pointer-events: none; background: var(--accent-line); opacity: 0; animation: row-pulse 1.2s ease-out 1; }
  @keyframes row-pulse { /* ui-guards: allow */
    0%, 55% { opacity: 1; }
    100% { opacity: 0; }
  }
  @media (prefers-reduced-motion: reduce) { .row-pulse::after { animation: none; } }
  /* Invisible hover target for a lane. Transparent + a fat stroke so a 1.5px
     line is actually pointable; `pointer-events: stroke` keeps the hit area on
     the stroke itself (never the curve's implied fill), so neighbouring lanes
     stay independently hoverable. */
  .lane-hit {
    stroke: transparent;
    stroke-width: 11;
    pointer-events: stroke;
  }
  /* Windowing spacers: they only reserve height, so they must never be squeezed
     by the list's flex layout or the scroll geometry drifts off the row pitch. */
  .row-spacer {
    flex: 0 0 auto;
    width: 100%;
  }
  /* ── History footer (paging status / manual "load older") ── */
  .graph-more {
    display: flex;
    justify-content: center;
    padding: 10px 12px 16px;
    font-size: var(--fs-xs);
  }
  .wip-chip {
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 999px;
    color: var(--text-dim);
    background: var(--surface-2);
  }
  /* Conflicted-files chip on the WIP row — conflicts must be visible from the
     graph itself, not only after opening the WIP panel. */
  .wip-conflicts {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 0 6px;
    border-radius: var(--radius-s);
    color: var(--warning);
    background: var(--warning-soft);
  }

  /* HEAD is identified by its pill and the checked-out ref. */
  .head-badge {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    line-height: 1;
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--accent-text);
    white-space: nowrap;
  }
  .gutter {
    display: block;
    flex-shrink: 0;
    overflow: visible;
  }
  .commit-info {
    flex: 1;
    min-width: 0;
    padding: 0 8px;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 2px;
    line-height: 1.2;
  }
  .ci-top { display: flex; align-items: center; gap: 4px; overflow: hidden; }
  .ci-subject {
    font-size: var(--fs-m);
    font-weight: 550;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-width: 0;
  }
  .ci-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .ci-sha {
    flex: none;
    text-align: end;
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .ci-author {
    max-width: 140px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ci-date {
    font-size: var(--fs-xs);
    white-space: nowrap;
  }

  /* Fixed ref width keeps the SVG lanes aligned as labels truncate. */
  .branch-cell {
    width: var(--branch-col-w, 168px);
    display: flex;
    align-items: center;
    gap: 4px;
    overflow: hidden;
    padding-inline: 6px;
  }
  .graph-row > .branch-cell { flex-shrink: 0; }
  /* HEAD already marks the current ref. Reserve those pixels for its name. */
  .graph-row-head .branch-cell :global(.current-chip > svg:first-child) { display: none; }
  /* The HEAD badge and +N expander stay rigid while ref names truncate. */
  .branch-cell :global(.ref-chip) { flex-shrink: 1; min-width: 0; }

  /* ── Multi-ref collapse: the "▾ +N" expander + its grouped popover ──────────── */
  .ref-expander {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
    min-block-size: 24px;
    font-size: var(--fs-xs);
    font-weight: 600;
    line-height: 1;
    padding: 2px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    border: 1px solid transparent;
    cursor: pointer;
    white-space: nowrap;
    user-select: none;
  }
  .ref-expander:hover {
    /* Active highlight: the accent tint every selection uses. */
    background: var(--accent-soft);
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .touch .ref-expander { min-width: 36px; min-height: 36px; }

  /* ── Branch-line highlight (press a commit → see its branch) ───────────────
     Off-spine rows fade; spine rows get a faint wash. The selected row keeps its
     own accent wash (.graph-row-selected wins via later/!specificity). */
  .graph-row.dimmed {
    opacity: 0.34;
  }
  .graph-row.dimmed:hover {
    opacity: 0.62;
  }
  .graph-row.on-spine:not(.graph-row-selected):not(.graph-row-head) {
    /* A third of the soft tint: many rows sit on the spine at once. */
    background: color-mix(in srgb, var(--accent-soft) 33%, transparent);
  }
  /* A stash commit row: muted, italic subject (it's a WIP snapshot, not history). */
  .graph-row.stash-row-commit .ci-subject {
    color: var(--text-dim);
    font-style: italic;
  }

  /* Shared utilities */
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* ── Touch (phone / tablet): legible text on the 46 px rows (ROW_H) ── */
  .touch .ci-subject { font-size: var(--fs-l); }
  .touch .ci-meta,
  .touch .ci-sha,
  .touch .ci-date { font-size: var(--fs-s); }
  .touch .ci-author { font-size: var(--fs-s); max-width: 110px; }
  .touch .branch-cell { gap: 2px; padding-inline: 4px; }
  .touch .branch-cell :global(.ref-chip) { max-width: 96px; }
</style>
