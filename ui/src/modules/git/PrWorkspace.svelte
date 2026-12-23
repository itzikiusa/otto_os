<script lang="ts">
  // A repo's Pull requests tab. It opens on the TABLE: the PR list across the
  // page (ListDetail `full`). An opened PR brings the split view, and "All pull
  // requests" goes back; the list stays the same mounted component, so its
  // search, filters and pages survive the trip, and so does a PR once shown.
  // Split view (ListDetail): the PR list is the list pane
  // (wide preset; ⋯ › Hide Pull requests ⌘B), the open PRs the content — as
  // tabs once two or more are open (several can be open together). The open
  // PR's Files tree sits under the list while its Code view shows. The Detail
  // pane holds the PR's details card or its agent thread (views; ⓘ / ✦ in the
  // PR header, ⌥⌘B). A phone pushes: the stacked table is the page, an opened
  // PR is pushed with "‹ Pull requests". Open tabs are persisted per repo
  // (prWorkspace store). Only the PR in front is mounted: switching tabs
  // repaints from the SWR caches instantly, and nothing heavy (a big diff's
  // row model) stays alive for tabs nobody is looking at.
  import { untrack, type Snippet } from 'svelte';
  import type { PrSummary } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { paneResizer } from '../../lib/paneResizer';
  import { startMouseDrag } from '../../lib/dragCursor';
  import { prWorkspace } from './prWorkspaceStore.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { rememberWork } from '../../lib/rememberWork';
  import { invalidatePr, prDetailCache, prKey } from './pr-cache';
  import PrList from './PrList.svelte';
  import PrDetail from './PrDetail.svelte';
  import PrFilesPanel from './PrFilesPanel.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { prAgentBridge } from './pr-agent-bridge.svelte';

  // Code-split heavy optional PR workspace panels/modals until first use.
  const PrAgentPanelLazy = lazyComponent(() => import('./PrAgentPanel.svelte'));
  const PrAgentLinePickLazy = lazyComponent(() => import('./PrAgentLinePick.svelte'));
  const CreatePrLazy = lazyComponent(() => import('./CreatePr.svelte'));
  import { prAgentOriginId } from './pr-agent-thread';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { RESIZE_TITLE_VERTICAL } from '../../lib/paneResizer';
  import { nextTabAfterClose } from './gitUiHelpers';
  import type { PrRowAction } from './prTable';

  interface Props {
    repoId: string;
  }
  let { repoId }: Props = $props();

  const tabs = $derived(prWorkspace.tabs(repoId));
  $effect(() => {
    const n = prWorkspace.front(repoId);
    const repo = git.allRepos.find(r => r.id === repoId);
    if (n && repo) rememberWork({ kind: 'git', repo: repoId, tab: 'pr', ref: String(n),
      path: repo.path, label: repo.name + ' · PR #' + n }, repo.workspace_id);
  });
  /** Freshest copy of each PR the detail pane has read (list row patches). */
  let patch = $state.raw<PrSummary | null>(null);
  /** Titles for the tab strip (from the list rows or the detail cache). */
  let titles = $state<Record<number, string>>({});
  type PrTabDraft = { editMode: boolean; editTitle: string; editDesc: string; newComment: string; showRequestChanges: boolean; requestChangesBody: string };
  /** Unsaved PR drafts preserved per (repo, PR) across tab switches (UX #42). */
  let prDrafts = $state<Record<string, PrTabDraft>>({});
  function draftOf(n: number): PrTabDraft | null { return prDrafts[prKey(repoId, n)] ?? null; }
  function setDraft(n: number, draft: PrTabDraft | null): void {
    const k = prKey(repoId, n);
    if (!draft) {
      if (!(k in prDrafts)) return;
      const next = { ...prDrafts };
      delete next[k];
      prDrafts = next;
    } else {
      prDrafts = { ...prDrafts, [k]: draft };
    }
  }
  function dropDrafts(nums: number[]): void {
    const next = { ...prDrafts };
    let changed = false;
    for (const n of nums) {
      const k = prKey(repoId, n);
      if (k in next) { delete next[k]; changed = true; }
    }
    if (changed) prDrafts = next;
  }
  $effect(() => prWorkspace.bindEditor(repoId, { dirty: (n) => !!draftOf(n), close: closeTab }));
  $effect(() => guardUnsaved(
    () => tabs.open.some((n) => (n !== tabs.active || !detailMounted) && !!draftOf(n)),
    { what: 'unsaved pull request drafts in background tabs' },
  ));

  const readNum = (k: string, d: number): number => {
    try { return Number(localStorage.getItem(k)) || d; } catch { return d; }
  };
  function persist(k: string, v: string): void {
    try { localStorage.setItem(k, v); } catch { /* not persisted */ }
  }
  /** The repository has no pull request at all: no list pane, the EmptyState owns the page. */
  let listEmpty = $state(false);
  /** The table is the page (a phone keeps its own push, `phoneOpen`). */
  const atTable = $derived(!listEmpty && !tabs.shown && !viewport.navDrawer);
  /** A PR mounts when it is first shown and stays behind the table after that,
   *  with whatever was being written in it. */
  let seen = $state('');
  $effect(() => { if (tabs.shown && tabs.active !== null) seen = prKey(repoId, tabs.active); });
  const detailMounted = $derived(tabs.active !== null && (!!tabs.shown || seen === prKey(repoId, tabs.active)));
  /** What a row's button asked for besides opening the PR, until the PR took it. */
  let ask = $state.raw<{ n: number; what: PrRowAction; view?: string } | null>(null);
  /** The open PR's view (PrDetail): the Files tree shows beside 'code' only. */
  let prView = $state('summary');
  const tabletFiles = $derived(viewport.isTablet && !viewport.navDrawer && !atTable && prView === 'code' && tabs.active !== null);
  let queueShown = $state(false);
  $effect(() => { void tabs.active; void prView; queueShown = false; });
  /** The tab strip earns its row with two or more open PRs. */
  const strip = $derived(tabs.open.length >= 2);
  /** Phone: an opened PR is the page (pushed from the list; a deep link lands on it); Back returns. */
  let phoneOpen = $state(false);
  $effect(() => {
    if (prWorkspace.revealed !== repoId) return;
    untrack(() => {
      phoneOpen = true;
      prWorkspace.revealed = null;
    });
  });
  let createOpen = $state(false);
  // The Files panel under the list (the open PR's files): its height and
  // whether it is folded to its header, both persisted.
  const FILES_H_KEY = 'otto_pr_files_h';
  const FILES_FOLDED_KEY = 'otto_pr_files_folded';
  const clampH = (h: number): number => Math.max(120, Math.min(900, Math.round(h)));
  let filesH = $state(clampH(readNum(FILES_H_KEY, 320)));
  let filesFolded = $state((() => { try { return localStorage.getItem(FILES_FOLDED_KEY) === '1'; } catch { return false; } })());
  function setFilesH(h: number): void {
    filesH = clampH(h);
    persist(FILES_H_KEY, String(filesH));
  }
  function toggleFilesFolded(): void {
    filesFolded = !filesFolded;
    persist(FILES_FOLDED_KEY, filesFolded ? '1' : '0');
  }
  function startFilesResize(e: MouseEvent): void {
    const startY = e.clientY;
    const startH = filesH;
    startMouseDrag(e, {
      cursor: 'row-resize',
      // The bar sits on the panel's top edge: dragging up grows it.
      onMove: (ev) => { filesH = clampH(startH - (ev.clientY - startY)); },
      onEnd: () => persist(FILES_H_KEY, String(filesH)),
    });
  }

  // The Detail pane: the open PR's details card or its agent thread. Which
  // one is remembered (an inline pane stays open across PRs); a sheet — a
  // phone, or no room beside the PR — opens only when asked.
  type PaneView = 'details' | 'agent';
  const VIEW_KEY = 'otto.pane.git.pr.view';
  function readView(): PaneView | null {
    try {
      const v = localStorage.getItem(VIEW_KEY);
      if (v !== null) return v === 'details' || v === 'agent' ? v : null;
      // rc.5 kept the agent thread unfolded under the list: start on it.
      return localStorage.getItem('otto_pr_agent_folded') === '0' ? 'agent' : 'details';
    } catch { return 'details'; }
  }
  let paneView = $state<PaneView | null>(readView());
  let sheet = $state(false);
  let asked = $state(false);
  let agentMax = $state(false);
  const paneOpen = $derived(tabs.active !== null && !atTable && paneView !== null && (!sheet || asked));
  const PANE_VIEWS = [{ id: 'details', label: 'Details' }, { id: 'agent', label: 'Agent' }];
  function showPane(v: PaneView): void {
    paneView = v;
    persist(VIEW_KEY, v);
    asked = true;
  }
  function closePane(): void {
    if (sheet) asked = false;
    else {
      paneView = null;
      persist(VIEW_KEY, '');
    }
  }
  /** The open PR's view: another one puts a details sheet away, except the
   *  sheet "See failure" opened together with the PR. */
  function noteView(n: number, v: string): void {
    const overlay = sheet;
    untrack(() => {
      prView = v;
      if (ask?.what === 'failure' && ask.n === n && (ask.view ??= v) === v) return;
      if (overlay) asked = false;
    });
  }
  const togglePane = (v: PaneView): void => (paneOpen && paneView === v ? closePane() : showPane(v));
  /** The open PR's details card (PrDetail hands it over). */
  let detailsCard = $state.raw<Snippet | null>(null);

  // The agent thread's live state: the ✦ button's dot while the thread is not
  // on screen (a hidden status-only panel keeps the embed reporting it).
  const agentLive = $derived(tabs.active === null ? null : (prAgentBridge.status[prAgentOriginId(repoId, tabs.active)] ?? null));
  const agentLabel = $derived(agentLive === 'working' ? 'Agent thread: the agent is working' : agentLive === 'needs-you' ? 'Agent thread: the agent needs you' : 'Agent thread');
  const agentShown = $derived(paneOpen && paneView === 'agent');
  // An ask (⋯ menu, Files panel, diff, the thread's own box) brings the
  // thread forward; its panel mounts with the pane and takes the waiting ask.
  $effect(() => {
    const p = prAgentBridge.pending;
    const n = tabs.active;
    if (!p || n === null || p.key !== prAgentOriginId(repoId, n)) return;
    untrack(() => showPane('agent'));
  });

  function titleOf(n: number): string {
    return titles[n] ?? prDetailCache.get(prKey(repoId, n))?.value.title ?? '';
  }
  function remember(pr: PrSummary): void {
    if (titles[pr.number] !== pr.title) titles = { ...titles, [pr.number]: pr.title };
  }

  function openPr(pr: PrSummary, opts: { background: boolean; ask?: PrRowAction }): void {
    remember(pr);
    prWorkspace.open(repoId, pr.number, opts.background);
    if (opts.background) return;
    phoneOpen = true;
    queueShown = false;
    ask = opts.ask && opts.ask !== 'review' ? { n: pr.number, what: opts.ask } : null;
    if (opts.ask === 'failure') showPane('details');
    focusRow(pr.number);
  }
  function openMany(prs: PrSummary[]): void {
    for (const p of prs) remember(p);
    prWorkspace.openMany(repoId, prs.map((p) => p.number));
    phoneOpen = true;
  }
  /** Back to the table (a phone: to its list). */
  function showTable(): void {
    const n = tabs.active;
    phoneOpen = false;
    ask = null;
    prWorkspace.showTable(repoId);
    if (n !== null && !viewport.navDrawer) focusRow(n);
  }
  /** The table and the pane draw the row differently: keep the keyboard on it. */
  function focusRow(n: number): void {
    afterFrame(() => {
      // A control that was just hidden still counts as focused until the next paint.
      const on = document.activeElement;
      if (viewport.navDrawer || (on && on !== document.body && on.getClientRects().length > 0)) return;
      const row = prwEl?.querySelector<HTMLElement>(`.pr-row[data-pr="${n}"] .tr-main`);
      const target = row?.getClientRects().length ? row : prwEl?.querySelector<HTMLElement>(atTable ? '.pr-search' : '.prw-back');
      target?.focus({ preventScroll: target !== row });
    });
  }

  let prwEl = $state<HTMLDivElement | null>(null);
  let tablistEl = $state<HTMLElement | null>(null);
  let findPrBtnEl = $state<HTMLButtonElement | null>(null);

  async function confirmDiscardDrafts(nums: number[]): Promise<boolean> {
    const dirty = nums.filter((n) => !!draftOf(n));
    if (dirty.length === 0) return true;
    const label = dirty.length === 1 ? `PR #${dirty[0]}` : `${dirty.length} pull requests (${dirty.map((n) => `#${n}`).join(', ')})`;
    return confirmer.ask(
      `Closing discards your unsaved edits or comment draft on ${label}.`,
      { title: 'Discard unsaved PR draft?', confirmLabel: 'Discard', cancelLabel: 'Keep editing', danger: true },
    );
  }

  let focusRaf = 0;
  function afterFrame(fn: () => void): void {
    if (focusRaf) cancelAnimationFrame(focusRaf);
    focusRaf = requestAnimationFrame(() => { focusRaf = 0; fn(); });
  }
  $effect(() => () => { if (focusRaf) { cancelAnimationFrame(focusRaf); focusRaf = 0; } });

  async function closeTab(n: number): Promise<void> {
    if (!(await confirmDiscardDrafts([n]))) return;
    dropDrafts([n]);
    const nextFocus = nextTabAfterClose(tabs.open, n);
    prWorkspace.close(repoId, n);
    afterFrame(() => {
      if (nextFocus !== null) {
        tablistEl?.querySelector<HTMLElement>(`[data-pr-tab="${nextFocus}"]`)?.focus();
      } else if (findPrBtnEl?.isConnected) {
        findPrBtnEl.focus();
      } else {
        prwEl?.querySelector<HTMLInputElement>('.pr-search')?.focus();
      }
    });
  }

  async function closeOthers(n: number): Promise<void> {
    const victims = tabs.open.filter((x) => x !== n);
    if (!(await confirmDiscardDrafts(victims))) return;
    dropDrafts(victims);
    prWorkspace.closeOthers(repoId, n);
  }

  async function closeAll(): Promise<void> {
    const victims = [...tabs.open];
    if (!(await confirmDiscardDrafts(victims))) return;
    dropDrafts(victims);
    prWorkspace.closeAll(repoId);
    afterFrame(() => findPrBtnEl?.focus());
  }

  function tabMenu(e: MouseEvent, n: number): void {
    ctxMenu.show(e, [
      { label: 'Close', icon: 'x', action: () => void closeTab(n) },
      { label: 'Close others', disabled: tabs.open.length < 2, action: () => void closeOthers(n) },
      { label: 'Close all', action: () => void closeAll() },
    ]);
  }
  function onTabKeydown(e: KeyboardEvent, n: number): void {
    const i = tabs.open.indexOf(n);
    if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
      e.preventDefault();
      const d = (e.key === 'ArrowRight') !== (getComputedStyle(e.currentTarget as Element).direction === 'rtl') ? 1 : -1;
      const next = tabs.open[(i + d + tabs.open.length) % tabs.open.length];
      prWorkspace.activate(repoId, next);
      afterFrame(() => tablistEl?.querySelector<HTMLElement>(`[data-pr-tab="${next}"]`)?.focus());
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      closeTab(n);
    }
  }
  /** "+": bring the list back (a phone: go back to it) and put the cursor in its search box. */
  function focusSearch(): void {
    if (viewport.navDrawer) phoneOpen = false;
    else { pageNav.show?.onclick(); queueShown = true; }
    afterFrame(() => prwEl?.querySelector<HTMLInputElement>('.pr-search')?.focus());
  }
</script>

{#snippet back()}
  {#if !viewport.navDrawer}
    <button class="btn small ghost prw-back" aria-label="All pull requests" title="Back to all pull requests" data-testid="pr-all" onclick={showTable}>
      <Icon name="chevronLeft" size={14} /><span>All pull requests</span>
    </button>
  {/if}
{/snippet}

{#snippet lead()}
  {@render back()}
  {@render paneToggles()}
{/snippet}

{#snippet paneToggles()}
  <button class="icon-btn prw-pane-toggle" aria-pressed={paneOpen && paneView === 'details'} aria-label="Details" title="Details: reviewers, checks, labels (⌥⌘B)"
    onclick={() => togglePane('details')} data-testid="pr-details-toggle">
    <Icon name="info" size={13} />
  </button>
  <button class="icon-btn prw-pane-toggle prw-agent-open" aria-pressed={agentShown} aria-label={agentLabel} title={agentLabel} onclick={() => togglePane('agent')}
    data-testid="pr-agent-open" data-status={agentLive ?? 'idle'}>
    <Icon name="sparkle" size={13} />
    {#if !agentShown && (agentLive === 'working' || agentLive === 'needs-you')}<span class="prw-agent-dot" class:needs={agentLive === 'needs-you'} aria-hidden="true"></span>{/if}
  </button>
{/snippet}

<!-- WebKit can mount this lazy workspace before its stylesheet applies. Give
     ListDetail its final height before its first resize notification. -->
<div class="prw" bind:this={prwEl} style="display: flex; height: 100%; min-height: 0; min-width: 0">
  <ListDetail
    module="git"
    pane="prs"
    name="Pull requests"
    title={tabs.active !== null ? `#${tabs.active} ${titleOf(tabs.active)}`.trim() : undefined}
    wide
    open={phoneOpen && !atTable}
    onback={showTable}
    empty={listEmpty}
    full={atTable}
    legacy={{ w: 'otto_pr_list_w', hidden: () => { try { const v = localStorage.getItem('otto_pr_list_hidden'); return v === null ? null : v === '1'; } catch { return null; } } }}
  >
    {#snippet list()}
      {#if tabletFiles}
        <button type="button" class="btn ghost prw-switch" onclick={() => (queueShown = !queueShown)}>
          <Icon name={queueShown ? 'file' : 'chevronLeft'} size={14} />
          {queueShown ? `Files in #${tabs.active}` : 'Back to pull requests'}
        </button>
      {/if}
      <div class="prw-queue" class:at-table={atTable} hidden={tabletFiles && !queueShown}>
      <PrList
        {repoId}
        activeNumber={tabs.active}
        openNumbers={tabs.open}
        table={viewport.navDrawer ? 'stack' : atTable ? 'wide' : null}
        onopen={openPr}
        onopenmany={openMany}
        {patch}
        onfirst={() => (listEmpty = false)}
        onempty={() => (listEmpty = true)}
      />
      </div>
      <!-- The open PR's Files under the list (a phone: the diff's Files picker). -->
      {#if tabs.active !== null && prView === 'code' && !viewport.navDrawer && !atTable}
        {#if !filesFolded && !tabletFiles}
          <div
            class="prw-files-resize"
            role="separator"
            aria-label="Resize the files panel"
            title={RESIZE_TITLE_VERTICAL}
            use:paneResizer={{ value: filesH, min: 120, max: 900, orientation: 'horizontal', invert: true, onChange: setFilesH, onReset: () => setFilesH(320), onDragStart: startFilesResize, text: (v) => `${Math.round(v)} pixels tall` }}
          ></div>
        {/if}
        <div class="prw-files" class:tablet={tabletFiles} hidden={tabletFiles && queueShown} style={filesFolded || tabletFiles ? undefined : `block-size:${filesH}px`}>
          <PrFilesPanel {repoId} number={tabs.active} collapsed={!tabletFiles && filesFolded} ontogglecollapsed={tabletFiles ? () => (queueShown = true) : toggleFilesFolded} />
        </div>
      {/if}
    {/snippet}

    {#snippet detail()}
      <DetailPane
        module="git"
        pane="pr"
        title={paneView === 'agent' ? `Agent · PR #${tabs.active}` : 'Pull request details'}
        open={paneOpen}
        onclose={closePane}
        ontoggle={() => { if (paneOpen) closePane(); else if (!atTable) showPane(paneView ?? 'details'); }}
        bind:maximized={() => agentMax && paneView === 'agent', (wide) => { if (paneView === 'agent') agentMax = wide; }}
        bind:sheet
        menu={paneView === 'agent' ? () => [{ label: agentMax ? 'Narrow' : 'Widen', icon: agentMax ? 'minimize' : 'maximize', action: () => (agentMax = !agentMax) }] : undefined}
        testid="pr-pane"
      >
        {#snippet views()}
          <Tabs label="Pull request panes" size="s" idBase="pr-pane" testid="pr-pane-tabs" tabs={PANE_VIEWS} value={paneView ?? 'details'} onchange={(id) => showPane(id as PaneView)} />
        {/snippet}
        <div class="prw-pane-body" role="tabpanel" id="pr-pane-panel-{paneView}" aria-labelledby="pr-pane-tab-{paneView}">
          {#if tabs.active !== null && paneView === 'agent'}
            {#key `${repoId}:${tabs.active}`}
              <LazyMount lazy={PrAgentPanelLazy} what="the PR agent" variant="panel" props={{ repoId, number: tabs.active, title: titleOf(tabs.active), onmaximize: () => (agentMax = !agentMax), onasked: () => showPane('agent') }} />
            {/key}
          {:else}
            <div class="prw-card">{@render detailsCard?.()}</div>
          {/if}
        </div>
      </DetailPane>
    {/snippet}

    {#if listEmpty}
      <EmptyState variant="page" icon="pr" title="No pull requests" body="Open one from your current branch." actionLabel="New pull request" actionIcon="plus" onaction={() => (createOpen = true)} />
    {:else}
    <section class="prw-detail" aria-label="Open pull requests">
      {#if strip}
      <div class="prw-tabs">
        {@render back()}
        <nav class="prw-tablist" aria-label="Open pull requests" bind:this={tablistEl}>
          {#each tabs.open as n (n)}
            {@const title = titleOf(n)}
            <div class="prw-tab" class:active={tabs.active === n}>
              <button
                class="prw-tab-btn"
                data-pr-tab={n}
                aria-current={tabs.active === n ? 'page' : undefined}
                title={title ? `#${n} ${title}` : `#${n}`}
                onclick={() => prWorkspace.activate(repoId, n)}
                onauxclick={(e) => { if (e.button === 1) closeTab(n); }}
                oncontextmenu={(e) => tabMenu(e, n)}
                onkeydown={(e) => onTabKeydown(e, n)}
              >
                <Icon name="pr" size={12} />
                <span class="prw-tab-num num">#{n}</span>
                {#if title}<span class="prw-tab-title">{title}</span>{/if}
              </button>
              <button class="prw-tab-x" aria-label="Close #{n}" title="Close #{n}" onclick={() => closeTab(n)}>
                <Icon name="x" size={12} />
              </button>
            </div>
          {/each}
        </nav>
        <button class="icon-btn" bind:this={findPrBtnEl} aria-label="Find a pull request" title="Find a pull request" onclick={focusSearch}><Icon name="plus" size={13} /></button>
        <span class="grow"></span>
        {@render paneToggles()}
      </div>
      {/if}

      <div class="prw-pane">
        {#if tabs.active !== null && detailMounted}
          {@const activeNum = tabs.active}
          {#key `${repoId}:${activeNum}`}
            <PrDetail
              {repoId}
              number={activeNum}
              initialDraft={draftOf(activeNum)}
              ondraft={(d) => setDraft(activeNum, d)}
              onloaded={(p) => { patch = p; remember(p); }}
              onview={(v) => noteView(activeNum, v)}
              askMerge={ask?.what === 'merge' && ask.n === activeNum}
              onaskedmerge={() => (ask = null)}
              ondetails={(card) => (detailsCard = card)}
              lead={strip ? undefined : lead}
            />
          {/key}
        {/if}
      </div>
    </section>
    {/if}
  </ListDetail>
</div>

{#if tabs.active !== null && detailMounted}
  {#if PrAgentLinePickLazy.component}
    {@const PrAgentLinePick = PrAgentLinePickLazy.component}
    <PrAgentLinePick onexplain={(n, pick) => prAgentBridge.ask(repoId, n, { kind: 'lines', pick })} />
  {:else}
    <LazyMount lazy={PrAgentLinePickLazy} what="line explain" quiet props={{ onexplain: (n: number, pick: unknown) => prAgentBridge.ask(repoId, n, { kind: 'lines', pick } as never) }} />
  {/if}
  {#if !agentShown && PrAgentPanelLazy.component}
    {@const PrAgentPanel = PrAgentPanelLazy.component}
    <div hidden>
      {#key `${repoId}:${tabs.active}`}<PrAgentPanel {repoId} number={tabs.active} title={titleOf(tabs.active)} statusOnly />{/key}
    </div>
  {/if}
{/if}

{#if createOpen}
  <LazyMount
    lazy={CreatePrLazy}
    what="the New pull request sheet"
    quiet
    onerror={() => (createOpen = false)}
    props={{
      repoId,
      onclose: () => (createOpen = false),
      oncreated: (pr: PrSummary) => {
        createOpen = false;
        invalidatePr(repoId);
        listEmpty = false;
        openPr(pr, { background: false });
      },
    }}
  />
{/if}

<style>
  .prw-switch { min-block-size: 44px; flex: none; align-self: stretch; justify-content: flex-start; }
  .prw-queue { display: contents; }
  /* The table is the page: the page's own margins, no pane edge. */
  .at-table :global(.side-list) { border-inline-end: 0; }
  .at-table :global(.side-pane-search) { padding: 12px 24px 8px; }
  .at-table :global(.side-pane-body) { padding-inline: 12px; }
  .prw-back { flex: none; gap: 4px; }
  .prw-back:dir(rtl) :global(svg) { transform: scaleX(-1); }
  @media (max-width: 1024px) {
    .prw-back span { display: none; }
  }
  .prw-files.tablet { flex: 1; max-block-size: none; }
  .prw-queue[hidden], .prw-files[hidden] { display: none; }
  .prw-files { flex: none; min-height: 0; max-block-size: 70%; display: flex; flex-direction: column; background: var(--bg-sidebar); }
  .prw-files-resize {
    flex: none;
    height: 6px;
    margin-block: -4px -2px;
    position: relative;
    z-index: 2;
    cursor: row-resize;
  }
  .prw-files-resize:hover, .prw-files-resize:focus-visible { background: var(--accent-line); }
  .prw-detail { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
  .prw-tabs {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 6px 8px;
    border-block-end: 1px solid var(--separator);
    min-width: 0;
  }
  .prw-tablist { display: flex; gap: 4px; overflow-x: auto; min-width: 0; scrollbar-width: none; }
  .prw-tab {
    display: inline-flex;
    align-items: center;
    flex: none;
    max-width: 220px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    color: var(--text-dim);
  }
  .prw-tab:hover { background: var(--hover); }
  .prw-tab.active { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); font-weight: 600; }
  .prw-tab-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding-block: 4px;
    padding-inline: 8px 4px;
    background: none;
    border: none;
    color: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .prw-tab-num { font-weight: 600; font-variant-numeric: tabular-nums; }
  .prw-tab-title { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 130px; }
  .prw-tab-x {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: none;
    border: none;
    color: var(--text-dim);
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .prw-tab-x { width: 18px; height: 18px; margin-inline-end: 4px; opacity: 0.6; }
  .prw-tab-x:hover, .prw-tab.active .prw-tab-x { opacity: 1; }
  .prw-tab-x:hover { background: var(--hover); color: var(--text); }
  .prw-pane-toggle[aria-pressed='true'] { color: var(--text); background: var(--sel-fill); }
  .prw-agent-open { position: relative; }
  .prw-agent-dot {
    position: absolute;
    inset-block-start: 4px;
    inset-inline-end: 4px;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--accent-solid);
    animation: otto-pulse 1.6s ease-in-out infinite;
  }
  .prw-agent-dot.needs { background: var(--warning); animation: none; }
  @media (prefers-reduced-motion: reduce) { .prw-agent-dot { animation: none; } }
  .prw-pane { flex: 1; min-height: 0; min-width: 0; }
  .prw-pane-body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .prw-card { padding: 12px; }
  /* Touch: the strip's controls take a finger. */
  @media (pointer: coarse) {
    .prw-tab-x, .prw-pane-toggle, .prw-back { min-width: 44px; min-height: 44px; }
  }
</style>
