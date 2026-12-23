<script lang="ts">
  import { changeCount } from '../../lib/gitNextStep';
  // The Threads right panel (design.md §3, DetailPane), the only one: Changes,
  // Files, Browser and More as fixed tabs, the thread's details (folder,
  // context, subagents) at its foot. More lists what a thread needs now and
  // then (side chat, pull request, background tasks, connections, MCP, Flow
  // Monitor; S and P open the first two, C F B the tabs, while the list has
  // focus) and holds an opened subagent. Inline while the conversation keeps
  // its floor, else a right sheet (a phone, a tablet), where Widen goes. Every
  // view is its own lazy chunk, prefetched on hover, so the panel stays light.
  import { tick, untrack } from 'svelte';
  import { runtimeDrafts } from '../../lib/stores/runtimeDrafts.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { addComposerContext, type ComposerContext } from './runtime/composerContext';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { isRuntimeThread } from './runtime/runtimeThreads.svelte';
  import { loadBrowserView } from '../../lib/browserPort';
  import { ws } from '../../lib/stores/workspace.svelte';
  import ThreadDetailsCard from './ThreadDetailsCard.svelte';
  import { panelFoot } from './threadDetails';
  import ThreadMoreList, { type MoreRow } from './ThreadMoreList.svelte';
  import { factoryRunId } from '../../lib/factoryRuns.ts';
  import { openRunInFactory } from '../../lib/factoryLinks';
  import { mcpServerRows, mcpSummary } from './runtime/mcpServers';
  import { mcpServersSheet } from './runtime/mcpServersSheet.svelte';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { MIN_CONVERSATION_W, SURFACE_W } from './threadsLayout';
  import { PrSurfaceView, SideChatView } from './threadLazy.svelte';
  import { branchPrs as threadPrs } from '../../lib/stores/branchPrs.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { isPlainShellSession, relToRoot } from './threadsHelpers';
  import { threads, type ThreadsInspectorTab } from './threadsStore.svelte';
  import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';

  const FilesView = lazyComponent(() => import('./ThreadFileTabs.svelte'));
  const ChangesView = lazyComponent(() => import('./ThreadChangesTab.svelte'));
  const ConnectionsView = lazyComponent(() => import('./ThreadConnectionsTab.svelte'));
  const ThreadAgentsTasksView = lazyComponent(() => import('./runtime/ThreadAgentsTasks.svelte'));
  const RuntimeSubagentPaneView = lazyComponent(() => import('./runtime/RuntimeSubagentPane.svelte'));
  const RuntimeSubagentTaskPaneView = lazyComponent(() => import('./runtime/RuntimeSubagentTaskPane.svelte'));
  // The Browser opens HERE, as an inspector tab — never the shell's Side
  // panel, which Threads hides (it would be a second right column).
  const BrowserTab = lazyComponent(loadBrowserView);

  // On the new-thread stage the panel follows the draft's folder.
  const focusedSession = $derived.by(() => {
    const id = threads.newDraftMode ? null : threads.focusedSessionId;
    const rt = runtimeThreads.get(id);
    return id ? (ws.getAnySession(id) ?? (rt ? asThreadSession(rt) : null)) : null;
  });
  const contextCwd = $derived(
    focusedSession?.cwd ?? (threads.newDraftMode ? threads.stageCwd : null) ?? ws.current?.root_path ?? null,
  );
  const workspaceId = $derived(focusedSession?.workspace_id ?? ws.currentId ?? null);
  let { wsKey }: { wsKey: string } = $props();
  const rootPath = $derived(contextCwd ?? ws.scratch?.root_path ?? '');
  const repo = $derived(threadRepos.repoFor(contextCwd, workspaceId));
  const repoError = $derived(threadRepos.error(contextCwd, workspaceId));
  const ottoFolder = $derived(threadRepos.ottoFolder(contextCwd, workspaceId));
  const repoHint = $derived(ottoFolder ? 'Otto’s own folder for a run' : repoError ? 'Couldn’t verify the checkout' : threadRepos.checked(contextCwd, workspaceId) ? 'Not a git repository' : 'Checking the checkout…');
  // A picked commit, file selection and pending PR belong to one checkout.
  // Replacing the surface also aborts its requests before the next pane loads.
  const checkoutKey = $derived(JSON.stringify([wsKey, contextCwd, repo?.id]));
  const branch = $derived(repo ? (git.statusById[repo.id]?.branch ?? null) : null);
  const pr = $derived(threadPrs.prFor(repo, branch));
  const prNeedsAccount = $derived(!!repo && threadPrs.needsAccount(repo, branch));
  const canSide = $derived(!!focusedSession && !isPlainShellSession(focusedSession));

  const contextThreadId = $derived(focusedSession && isRuntimeThread(focusedSession) ? focusedSession.id : null);

  $effect(() => {
    const task = threadsChrome.subagentTask;
    if (task && task.sessionId !== contextThreadId) untrack(() => {
      threadsChrome.subagentTask = null;
      if (!threadsChrome.subagentId) threads.leaveInspectorTab('subagent');
    });
  });

  function addContext(context: ComposerContext, ownerId: string): boolean {
    if (contextThreadId !== ownerId || threads.focusedSessionId !== ownerId) return false;
    const draft = runtimeDrafts.for(ownerId);
    const existing = draft.context.find(c => c.id === context.id);
    if (!existing && draft.context.length >= 32) {
      toasts.info('Message context full', 'Remove a context item before adding another.');
      return false;
    }
    // A path from Files must not overwrite a richer excerpt already attached.
    if (!existing || !context.id.startsWith('file:')) draft.context = addComposerContext(draft.context, context);
    if (threads.inspectorCompact) threads.setInspectorOpen(false);
    void tick().then(() => {
      if (threads.focusedSessionId !== ownerId) return;
      document.querySelector<HTMLTextAreaElement>(`[data-testid="runtime-thread-${CSS.escape(ownerId)}"] [data-testid="runtime-composer"]`)?.focus();
    });
    return true;
  }

  const SURFACE_LABEL: Record<ThreadsInspectorTab, string> = {
    changes: 'Changes',
    files: 'Files',
    browser: 'Browser',
    more: 'More',
    side: 'Side chat',
    pr: 'Pull request',
    connections: 'Connections',
    tasks: 'Background tasks',
    subagent: 'Subagent',
  };
  const TABS = ['changes', 'files', 'browser', 'more'] as const;
  type PanelTab = (typeof TABS)[number];
  const subagentOpen = $derived(!!(threadsChrome.subagentId || threadsChrome.subagentTask));
  /** The view on screen. One whose subject is gone falls back to More's list. */
  const active = $derived<ThreadsInspectorTab>(
    (threads.inspectorTab === 'subagent' && !subagentOpen) || (threads.inspectorTab === 'tasks' && !contextThreadId) ? 'more' : threads.inspectorTab,
  );
  const foot = $derived(panelFoot(active, contextCwd, threadsChrome.cardVisible));
  const tab = $derived<PanelTab>(active === 'changes' || active === 'files' || active === 'browser' ? active : 'more');
  /** The view opened from More; null while its list shows. */
  const moreView = $derived(tab === 'more' && active !== 'more' ? active : null);
  const moreTitle = $derived(
    moreView === 'subagent' ? (threadsChrome.subagentTask?.title ?? runtimeThreads.get(threadsChrome.subagentId)?.title ?? 'Subagent') : SURFACE_LABEL[active],
  );
  // Tabs are labels until selected. Retain visited views for instant
  // return, but never prefetch a different thread's files, changes or browser.
  let visited = $state.raw<ThreadsInspectorTab[]>([]);
  let lastKey = '';
  $effect.pre(() => {
    const scope = wsKey, shown = active, visible = threads.inspectorVisible;
    const keep = visible && scope === lastKey ? [...untrack(() => visited)] : [];
    lastKey = scope;
    if (visible && !keep.includes(shown)) keep.push(shown);
    visited = keep;
  });
  const files = $derived(threads.fileState(wsKey));
  /** The open file's folder, on the Files tab's tooltip. */
  const parentFolder = $derived.by(() => {
    const path = relToRoot(files.activeFilePath ?? '', rootPath);
    const slash = path.lastIndexOf('/');
    return slash === 0 ? '/' : slash > 0 ? path.slice(0, slash) : '';
  });
  const changesCount = $derived.by(() => {
    const status = repo && git.statusById[repo.id];
    return status ? changeCount(status) : 0;
  });
  const tabs = $derived(
    TABS.map((id) => ({
      id,
      label: SURFACE_LABEL[id],
      count: (id === 'changes' ? changesCount : id === 'files' ? files.tabs.length : 0) || undefined,
      title: id === 'files' && parentFolder ? `Files in ${parentFolder}` : undefined,
      testid: `threads-tab-${id}`,
    })),
  );
  const PREFETCH: Partial<Record<PanelTab, () => void>> = {
    changes: () => ChangesView.prefetch(), files: () => FilesView.prefetch(), browser: () => BrowserTab.prefetch(),
  };

  // More: what a thread needs now and then. Connections shows once the thread
  // has touched a database, the Flow Monitor when a run started it. The
  // terminals are the toolbar ⋯ › Terminal; related threads live in
  // ⋯ › Send to another thread… (subagents sit at the panel's foot).
  const connCount = $derived(focusedSession ? threads.mcpActivities.filter((a) => a.session_id === focusedSession.id).length : 0);
  const runId = $derived(factoryRunId(focusedSession));
  const mcpServers = $derived(contextThreadId ? (runtimeViews.projections[contextThreadId]?.mcpServers ?? null) : null);
  const moreRows = $derived.by((): MoreRow[] => {
    const rows: MoreRow[] = [
      { id: 'side', label: 'Side chat', key: 'S', icon: 'comment', disabled: canSide ? null : 'Open an agent thread first', prefetch: () => SideChatView.prefetch() },
      {
        id: 'pr', label: 'Pull request', key: 'P', icon: 'pr',
        disabled: pr || prNeedsAccount ? null : repo ? 'No open pull request for this branch' : repoHint,
        prefetch: () => PrSurfaceView.prefetch(),
      },
    ];
    if (contextThreadId) rows.push({ id: 'tasks', label: 'Background tasks', icon: 'terminal', prefetch: () => ThreadAgentsTasksView.prefetch() });
    if (connCount) rows.push({ id: 'connections', label: 'Connections', icon: 'db', count: connCount, prefetch: () => ConnectionsView.prefetch() });
    if (contextThreadId && mcpServers?.length) {
      const id = contextThreadId;
      rows.push({ id: 'mcp', label: mcpSummary(mcpServerRows(mcpServers, [], 'The agent')), icon: 'plug', testid: 'details-mcp', title: 'What this thread’s agent can use over MCP, and why a server is missing', open: () => mcpServersSheet.open(id) });
    }
    if (runId && focusedSession) {
      const run = { id: runId, workspace_id: focusedSession.workspace_id, title: focusedSession.title };
      rows.push({ id: 'flow', label: 'Flow Monitor', icon: 'pipeline', title: 'The run this thread belongs to', open: () => void openRunInFactory(run) });
    }
    return rows;
  });

  function openMoreRow(row: MoreRow): void {
    if (row.disabled) return;
    if (row.open) row.open();
    else threads.setInspectorTab(row.id as ThreadsInspectorTab);
  }

  /** Back to More's list, on the row this view was opened from. */
  function backToMore(): void {
    const from = active;
    if (from === 'subagent') { threadsChrome.subagentId = null; threadsChrome.subagentTask = null; }
    threads.setInspectorTab('more');
    void tick().then(() => {
      const panel = document.querySelector<HTMLElement>('[data-testid="threads-inspector"]');
      (panel?.querySelector<HTMLElement>(`[data-testid="threads-surface-${from}"]`) ?? panel?.querySelector<HTMLElement>('[data-testid="threads-tab-more"]'))?.focus({ preventScroll: true });
    });
  }

  // One remembered width through every tab.
  const SURFACE_RANGE = { default: SURFACE_W, min: 300, max: Infinity };
  // svelte-ignore state_referenced_locally
  let sheet = $state(threads.inspectorCompact);
  // A tablet can start wide, then need a sheet once the inbox is measured.
  // Keep the visible panel through that handoff, including review notes.
  $effect(() => threads.setInspectorCompact(sheet, true));

  function dismissPanel(): void {
    const id = threads.focusedSessionId;
    const filesOpen = active === 'files';
    threads.setInspectorOpen(false);
    if (!filesOpen || !id) return;
    // DetailPane / Drawer restores the opener first. A streamed correction
    // can have replaced that link while the reader was open.
    requestAnimationFrame(() => {
      if (document.activeElement !== document.body || threads.inspectorVisible || threads.focusedSessionId !== id) return;
      document.querySelector<HTMLElement>(`[data-testid="thread-pane-${CSS.escape(id)}"] [data-testid="runtime-composer"]:enabled`)?.focus({ preventScroll: true });
    });
  }

  function paneMenu(): MenuItem[] {
    return [{ label: threadsChrome.maximized ? 'Restore panel width' : 'Widen panel', icon: threadsChrome.maximized ? 'minimize' : 'maximize', title: 'The conversation stays beside it', action: () => (threadsChrome.maximized = !threadsChrome.maximized) }];
  }

  // Single-key shortcuts only while More's list is shown (never hijack bare
  // letters while viewing Files, Changes, PR, Browser, etc.).
  const TAB_KEYS: Record<string, PanelTab> = { b: 'browser', f: 'files', c: 'changes' };
  function surfaceKeys(node: HTMLElement): { destroy(): void } {
    node.addEventListener('keydown', onKey);
    return { destroy: () => node.removeEventListener('keydown', onKey) };
  }

  function onKey(e: KeyboardEvent): void {
    if (active !== 'more' || e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
    const t = e.target as HTMLElement | null;
    if (t?.closest('input, textarea, select, [contenteditable="true"], .xterm, .cm-editor')) return;
    const key = e.key.toLowerCase();
    const row = moreRows.find((x) => x.key?.toLowerCase() === key);
    if (!row && !TAB_KEYS[key]) return;
    e.preventDefault();
    if (row) openMoreRow(row);
    else threads.setInspectorTab(TAB_KEYS[key]);
  }
</script>

<DetailPane
  module="threads"
  pane="surface"
  legacy={{ w: 'threads.surfaceW' }}
  title="Thread details"
  inlineClose={false}
  open={threads.inspectorVisible}
  onclose={dismissPanel}
  menuLabel={active === 'files' && !sheet ? 'Panel' : undefined}
  ontoggle={() => threads.toggleInspector()}
  range={SURFACE_RANGE}
  minContent={MIN_CONVERSATION_W}
  bind:maximized={threadsChrome.maximized}
  bind:sheet
  menu={sheet ? undefined : paneMenu}
  testid="threads-inspector"
>
  {#snippet views()}
    <Tabs {tabs} value={tab} label="Side panel" idBase="threads-insp" testid="threads-inspector-tabs"
      onchange={(id) => threads.setInspectorTab(id)} onwarm={(id) => PREFETCH[id]?.()} />
  {/snippet}
<div class="ti" use:surfaceKeys>
  <div class="ti-panel" id="thread-inspector-content">
    {#if visited.includes('changes')}
      <div class="ti-surface" hidden={active !== 'changes'} role="tabpanel" id="threads-insp-panel-changes" aria-labelledby="threads-insp-tab-changes">
        {#key checkoutKey}
          <LazyMount lazy={ChangesView} what="changes" variant="panel" props={{ workspaceId, sessionCwd: contextCwd, wsKey, threadId: contextThreadId, oncontext: addContext, visible: active === 'changes' && threads.inspectorVisible }} />
        {/key}
      </div>
    {/if}
    {#if visited.includes('files')}
      <div class="ti-surface" hidden={active !== 'files'} role="tabpanel" id="threads-insp-panel-files" aria-labelledby="threads-insp-tab-files">
        {#key wsKey}
          <LazyMount lazy={FilesView} what="files" variant="panel" props={{ rootPath, wsKey, visible: active === 'files', oncontext: addContext }} />
        {/key}
      </div>
    {/if}
    {#if visited.includes('browser')}
      <div class="ti-surface" hidden={active !== 'browser'} role="tabpanel" id="threads-insp-panel-browser" aria-labelledby="threads-insp-tab-browser">
        <!-- The ask bar submits to the focused terminal thread; a structured
             thread has no PTY to type into, so it gets the unbound hint. -->
        <LazyMount lazy={BrowserTab} what="the browser" variant="panel" props={{ embedded: true, targetSessionId: focusedSession && !isRuntimeThread(focusedSession) && focusedSession.kind === 'agent' ? focusedSession.id : null }} />
      </div>
    {/if}
    <div class="ti-surface" hidden={tab !== 'more'} role="tabpanel" id="threads-insp-panel-more" aria-label={moreView ? moreTitle : 'More'}>
      {#if moreView}
        <div class="ti-back">
          <button type="button" class="btn small ghost" title="Back to More" data-testid="threads-more-back" onclick={backToMore}><Icon name="chevronLeft" size={12} />More</button>
          <span class="ti-title ellipsis" dir="auto" title={moreTitle} data-testid="threads-more-title">{moreTitle}</span>
        </div>
      {:else}
        <ThreadMoreList rows={moreRows} onpick={openMoreRow} />
      {/if}
      {#if visited.includes('pr')}
        <div class="ti-surface" hidden={active !== 'pr'}>
          {#key checkoutKey}
            <LazyMount lazy={PrSurfaceView} what="the pull request" variant="panel" props={{ repo, branch, threadId: contextThreadId, oncontext: addContext, visible: active === 'pr' && threads.inspectorVisible }} />
          {/key}
        </div>
      {/if}
      {#if visited.includes('side')}
        <div class="ti-surface" hidden={active !== 'side'}>
          <LazyMount lazy={SideChatView} what="the side chat" variant="panel" props={{ mainId: focusedSession?.id ?? null }} />
        </div>
      {/if}
      {#if visited.includes('connections')}
        <div class="ti-surface" hidden={active !== 'connections'}>
          <LazyMount lazy={ConnectionsView} what="connections" variant="panel" props={{ workspaceId, focusedSessionId: threads.focusedSessionId }} />
        </div>
      {/if}
      {#if active === 'tasks' && contextThreadId}
        <div class="ti-surface ti-scroll">
          <LazyMount lazy={ThreadAgentsTasksView} what="background tasks" variant="panel" props={{ sessionId: contextThreadId }} />
        </div>
      {/if}
      {#if visited.includes('subagent') && subagentOpen}
        <div class="ti-surface" hidden={active !== 'subagent'}>
          {#if threadsChrome.subagentId}
            <LazyMount lazy={RuntimeSubagentPaneView} what="subagent" variant="panel" props={{ id: threadsChrome.subagentId }} />
          {:else if threadsChrome.subagentTask}
            <LazyMount lazy={RuntimeSubagentTaskPaneView} what="subagent" variant="panel" props={{ sessionId: threadsChrome.subagentTask.sessionId, itemId: threadsChrome.subagentTask.itemId, title: threadsChrome.subagentTask.title }} />
          {/if}
        </div>
      {/if}
    </div>
  </div>
  <!-- A file keeps its full reading height. -->
  {#if foot && contextCwd}
    <div class="ti-foot" class:ti-foot-list={foot !== 'line'}>
      <ThreadDetailsCard cwd={contextCwd} threadId={focusedSession?.id ?? null} summary={foot === 'line'} overview={active === 'more'} />
    </div>
  {/if}
</div>
</DetailPane>

<style>
  .ti {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  /* The foot never takes more than half: the view above keeps the room. */
  .ti-foot {
    flex: 0 1 auto;
    min-block-size: 0;
    max-block-size: 45%;
    overflow-y: auto;
  }
  /* Room under the last row: scrolled to its end, the row stays clear of the screen edge. */
  .ti-foot-list { padding-block-end: 8px; }
  .ti-back {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    min-block-size: 36px;
    padding-inline: 8px 12px;
    border-block-end: 1px solid var(--separator);
  }
  .ti-title {
    min-inline-size: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .ti-scroll { overflow-y: auto; }
  .ti-panel {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .ti-surface {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .ti-surface[hidden] {
    display: none;
  }
</style>
