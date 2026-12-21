<script lang="ts">
  import { changeCount } from '../../lib/gitNextStep';
  // Thread details: the Threads Detail pane (design.md §3, DetailPane) as T3's
  // "Open a surface" (person-facing: "panel"): with nothing open it lists them
  // (B F C P S O while the panel has focus); opened ones are the pane's views
  // (its header), with + (another) as its one action and Close <surface> /
  // Widen under ⋯. Inline while the conversation keeps its floor, else a right
  // sheet (a phone, a tablet): there the card folds to one line and the key
  // badges and Widen go. Every surface is its own lazy chunk, prefetched on
  // hover, so the panel itself stays light.
  import { tick, untrack } from 'svelte';
  import { runtimeDrafts } from '../../lib/stores/runtimeDrafts.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { addComposerContext, type ComposerContext } from './runtime/composerContext';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import type { IconName } from '../../lib/components/Icon.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { isRuntimeThread } from './runtime/runtimeThreads.svelte';
  import { loadBrowserView, type BrowserAskDraftPayload, type BrowserDraftTarget } from '../../lib/browserPort';
  import { attachBrowserAskToDraft } from './runtime/browserAskDraft';
  import { ws } from '../../lib/stores/workspace.svelte';
  import ThreadDetailsCard from './ThreadDetailsCard.svelte';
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
  const FlowMonitorView = lazyComponent(() => import('./flows/ThreadFlowMonitor.svelte'));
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
  const repoHint = $derived(repoError ? 'Couldn’t verify the checkout' : threadRepos.checked(contextCwd, workspaceId) ? 'Not a git repository' : 'Checking the checkout…');
  // A picked commit, file selection and pending PR belong to one checkout.
  // Replacing the surface also aborts its requests before the next pane loads.
  const checkoutKey = $derived(JSON.stringify([wsKey, contextCwd, repo?.id]));
  const branch = $derived(repo ? (git.statusById[repo.id]?.branch ?? null) : null);
  const pr = $derived(threadPrs.prFor(repo, branch));
  const prNeedsAccount = $derived(!!repo && threadPrs.needsAccount(repo, branch));
  const canSide = $derived(!!focusedSession && !isPlainShellSession(focusedSession));

  const contextThreadId = $derived(focusedSession && isRuntimeThread(focusedSession) ? focusedSession.id : null);
  const browserDraftTarget = $derived<BrowserDraftTarget | null>(
    focusedSession && isRuntimeThread(focusedSession)
      ? { threadId: focusedSession.id, title: focusedSession.title, workspaceId: focusedSession.workspace_id ?? ws.currentId ?? null }
      : null,
  );

  function attachBrowserAskDraft(payload: BrowserAskDraftPayload): boolean {
    const res = attachBrowserAskToDraft(payload, {
      activeWorkspaceId: ws.currentId ?? null,
      isStructuredThread: (id) => Boolean(runtimeThreads.get(id)),
      threadWorkspaceId: (id) => runtimeThreads.get(id)?.workspace_id ?? null,
      getDraft: (id) => runtimeDrafts.for(id),
    });
    if (!res.attached) {
      if (res.reason) toasts.info('Couldn’t attach browser context', res.reason);
      return false;
    }
    // Only close compact sheet or focus composer when the intended target thread
    // is still the active focused thread; switching focus leaves the original
    // thread's draft intact without touching siblings or terminals.
    if (threads.focusedSessionId === res.threadId) {
      if (threads.inspectorCompact) threads.setInspectorOpen(false);
      void tick().then(() => {
        if (threads.focusedSessionId !== res.threadId) return;
        document.querySelector<HTMLTextAreaElement>(`[data-testid="runtime-thread-${CSS.escape(res.threadId)}"] [data-testid="runtime-composer"]`)?.focus();
      });
    }
    return true;
  }

  $effect(() => {
    const task = threadsChrome.subagentTask;
    if (task && task.sessionId !== contextThreadId) untrack(() => {
      threadsChrome.subagentTask = null;
      if (!threadsChrome.subagentId) closeSurface('subagent');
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

  interface Surface {
    id: ThreadsInspectorTab;
    label: string;
    key: string;
    icon: IconName;
    disabled?: string | null;
    prefetch?: () => void;
  }
  const SURFACE_LABEL: Record<ThreadsInspectorTab, string> = {
    files: 'Files',
    changes: 'Changes',
    pr: 'Pull request',
    side: 'Side chat',
    connections: 'Connections',
    browser: 'Browser',
    subagent: 'Subagent',
    flow: 'Flow Monitor',
  };
  const launcher = $derived<Surface[]>([
    { id: 'browser', label: 'Browser', key: 'B', icon: 'globe', prefetch: () => BrowserTab.prefetch() },
    { id: 'files', label: 'Files', key: 'F', icon: 'file', prefetch: () => FilesView.prefetch() },
    { id: 'changes', label: 'Changes', key: 'C', icon: 'branch', disabled: repo || repoError ? null : repoHint, prefetch: () => ChangesView.prefetch() },
    {
      id: 'pr',
      label: 'Pull request',
      key: 'P',
      icon: 'pr',
      disabled: pr || prNeedsAccount ? null : repo ? 'No open pull request for this branch' : repoHint,
      prefetch: () => PrSurfaceView.prefetch(),
    },
    { id: 'side', label: 'Side chat', key: 'S', icon: 'comment', disabled: canSide ? null : 'Open an agent thread first', prefetch: () => SideChatView.prefetch() },
    { id: 'flow', label: 'Flow Monitor', key: 'O', icon: 'split', prefetch: () => FlowMonitorView.prefetch() },
  ]);

  const open = $derived(threadsChrome.surfaces);
  const active = $derived(open.includes(threads.inspectorTab) ? threads.inspectorTab : open[0] ?? null);
  // Restored tabs are labels until selected. Retain visited views for instant
  // return, but never prefetch a different thread's files, changes or browser.
  let visited = $state.raw<ThreadsInspectorTab[]>([]);
  let lastKey = '';
  $effect.pre(() => {
    const scope = wsKey, shown = active, ids = open, visible = threads.inspectorVisible;
    const keep = visible && scope === lastKey ? untrack(() => visited.filter((id) => ids.includes(id))) : [];
    lastKey = scope;
    if (visible && shown && !keep.includes(shown)) keep.push(shown);
    visited = keep;
  });
  const files = $derived(threads.fileState(wsKey));
  const filesCount = $derived(files.tabs.length);
  const onlyFiles = $derived(active === 'files' && open.length === 1);
  const parentFolder = $derived.by(() => {
    const path = relToRoot(files.activeFilePath ?? '', rootPath);
    const slash = path.lastIndexOf('/');
    return slash === 0 ? '/' : slash > 0 ? path.slice(0, slash) : '';
  });
  const changesCount = $derived.by(() => {
    const status = repo && git.statusById[repo.id];
    return status ? changeCount(status) : 0;
  });
  const connCount = $derived(
    focusedSession ? threads.mcpActivities.filter((a) => a.session_id === focusedSession.id).length : 0,
  );
  const tabCount = (id: ThreadsInspectorTab): number =>
    id === 'files' ? filesCount : id === 'changes' ? changesCount : id === 'connections' ? connCount : 0;
  const tabs = $derived(
    open.map((id) => ({
      id,
      label: id === 'subagent' ? (threadsChrome.subagentTask?.title ?? runtimeThreads.get(threadsChrome.subagentId)?.title ?? 'Subagent') : SURFACE_LABEL[id],
      count: tabCount(id) || undefined,
      closeTestid: `threads-tab-close-${id}`,
      testid: `threads-tab-${id}`,
    })),
  );

  // No Terminal surface: the drawer is the toolbar ⋯ › Terminal drawer, the
  // pane's own button and /terminal. Connections shows once the thread has
  // touched a database (or its tab is already open); related threads live in
  // ⋯ › Send to another thread… (subagents sit in the details card).
  const dbActive = $derived(
    open.includes('connections') || threads.mcpActivities.some((a) => a.session_id === focusedSession?.id),
  );

  // One remembered width from the launcher through every tab. A changing
  // task list belongs to the overview, never above the document being read.
  let tasksVisible = $state(false);
  let lastReveal = 0;
  $effect(() => {
    void active;
    void contextThreadId;
    tasksVisible = false;
  });
  $effect(() => {
    const reveal = threads.agentsTasksReveal;
    if (reveal > lastReveal) tasksVisible = true;
    lastReveal = reveal;
  });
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
    const items: MenuItem[] = [];
    if (active && contextThreadId) items.push({
      label: 'Background tasks', icon: 'terminal', checked: tasksVisible, action: () => (tasksVisible = !tasksVisible),
    });
    if (active) items.push({ label: `Close ${SURFACE_LABEL[active]}`, icon: 'x', action: closeActive });
    if (active && open.length > 1) {
      items.push({ label: 'Close other panels', icon: 'x', action: () => closeOtherSurfaces(active) });
    }
    if (open.length > 1) {
      items.push({ label: 'Close all panels', icon: 'x', action: closeAllSurfaces });
    }
    if (!sheet) items.push({ label: threadsChrome.maximized ? 'Restore panel width' : 'Widen panel', icon: threadsChrome.maximized ? 'minimize' : 'maximize', title: 'The conversation stays beside it', action: () => (threadsChrome.maximized = !threadsChrome.maximized) });
    return items;
  }

  function closeOtherSurfaces(keep: ThreadsInspectorTab): void {
    if (keep !== 'subagent') { threadsChrome.subagentId = null; threadsChrome.subagentTask = null; }
    threadsChrome.closeOtherSurfaces(keep);
    threads.setInspectorTab(keep);
  }

  function closeAllSurfaces(): void {
    threadsChrome.subagentId = null;
    threadsChrome.subagentTask = null;
    threadsChrome.closeAllSurfaces();
  }

  function openTabMenu(e: MouseEvent, id: ThreadsInspectorTab): void {
    e.preventDefault();
    ctxMenu.show(e, [
      { label: `Close ${SURFACE_LABEL[id]}`, icon: 'x', action: () => closeSurface(id) },
      ...(open.length > 1
        ? [
            { label: 'Close other panels', icon: 'x' as const, action: () => closeOtherSurfaces(id) },
            { label: 'Close all panels', icon: 'x' as const, action: closeAllSurfaces },
          ]
        : []),
    ]);
  }

  function launch(s: Surface): void {
    if (!s.disabled) threads.setInspectorTab(s.id);
  }

  let addBtnEl = $state<HTMLButtonElement | null>(null);

  function closeSurface(id: ThreadsInspectorTab): void {
    const wasActive = active === id;
    const next = threadsChrome.closeSurface(id);
    if (id === 'subagent') { threadsChrome.subagentId = null; threadsChrome.subagentTask = null; }
    if (wasActive && next) threads.setInspectorTab(next);
    void tick().then(() => {
      const focusId = wasActive ? next : active;
      const target = focusId
        ? document.querySelector<HTMLElement>(`[data-testid="threads-inspector"] [data-testid="threads-tab-${focusId}"]`)
        : addBtnEl;
      target?.focus({ preventScroll: true });
    });
  }

  function closeActive(): void {
    if (active) closeSurface(active);
  }

  function openAddMenu(e: MouseEvent): void {
    const extra: Surface[] = dbActive
      ? [{ id: 'connections', label: 'Connections', key: '', icon: 'plug', prefetch: () => ConnectionsView.prefetch() }]
      : [];
    const items: MenuItem[] = [...launcher, ...extra].map((s) => ({
      label: s.label,
      icon: s.icon,
      hint: s.key || undefined,
      disabled: !!s.disabled,
      title: s.disabled ?? undefined,
      action: () => launch(s),
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items);
  }

  // Single-key surface shortcuts only while the empty launcher is shown
  // (never hijack bare letters while viewing Files, Changes, PR, Browser, etc.).
  function surfaceKeys(node: HTMLElement): { destroy(): void } {
    node.addEventListener('keydown', onKey);
    return { destroy: () => node.removeEventListener('keydown', onKey) };
  }

  function onKey(e: KeyboardEvent): void {
    if (active !== null || e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
    const t = e.target as HTMLElement | null;
    if (t?.closest('input, textarea, select, [contenteditable="true"], .xterm, .cm-editor')) return;
    const s = launcher.find((x) => x.key.toLowerCase() === e.key.toLowerCase());
    if (s && !s.disabled) {
      e.preventDefault();
      launch(s);
    }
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
  menuLabel={active === 'files' ? 'Panel' : undefined}
  ontoggle={() => threads.toggleInspector()}
  range={SURFACE_RANGE}
  minContent={MIN_CONVERSATION_W}
  bind:maximized={threadsChrome.maximized}
  bind:sheet
  menu={active || !sheet ? paneMenu : undefined}
  testid="threads-inspector"
>
  {#snippet views()}
    {#if onlyFiles}
      <div class="ti-file-heading" id="threads-insp-tab-files">
        <span class="ti-title">Files</span>
        {#if parentFolder}
          <Icon name="chevronRight" size={12} />
          <bdi class="ellipsis" dir="ltr" title={files.activeFilePath ?? undefined}>{parentFolder}</bdi>
        {/if}
      </div>
    {:else if active}
      <Tabs {tabs} value={active} label="Open panels" idBase="threads-insp" testid="threads-inspector-tabs"
        onchange={(id) => threads.setInspectorTab(id)} onclose={closeSurface} onmenu={openTabMenu} />
    {:else}
      <span class="ti-title">Thread details</span>
    {/if}
  {/snippet}
  {#snippet action()}
    <button
      bind:this={addBtnEl}
      type="button"
      class="icon-btn"
      aria-haspopup="menu"
      aria-label="Open another panel"
      title="Open another panel"
      data-testid="threads-surface-add"
      onclick={openAddMenu}
    >
      <Icon name="plus" size={14} />
    </button>
  {/snippet}
<div class="ti" use:surfaceKeys>
  <!-- A file keeps its full reading height. Tasks are an explicit request. -->
  {#if (tasksVisible || (active !== 'files' && (!sheet || active !== 'subagent'))) && (contextCwd || contextThreadId)}
    <div class="ti-overview">
      {#if contextCwd}
        <div class="ti-card"><ThreadDetailsCard cwd={contextCwd} threadId={focusedSession?.id ?? null} summary={active !== null} /></div>
      {/if}
      {#if contextThreadId && (!active || tasksVisible)}<LazyMount lazy={ThreadAgentsTasksView} what="background tasks" variant="compact" quiet props={{ sessionId: contextThreadId }} />{/if}
    </div>
  {/if}

  <div class="ti-panel" id="thread-inspector-content">
    {#if open.length > 0}
      {#if visited.includes('files')}
        <div class="ti-surface" hidden={active !== 'files'} role={onlyFiles ? 'region' : 'tabpanel'} id="threads-insp-panel-files" aria-labelledby="threads-insp-tab-files">
          {#key wsKey}
            <LazyMount lazy={FilesView} what="files" variant="panel" props={{ rootPath, wsKey, visible: active === 'files', oncontext: addContext }} />
          {/key}
        </div>
      {/if}
      {#if visited.includes('changes')}
        <div class="ti-surface" hidden={active !== 'changes'} role="tabpanel" id="threads-insp-panel-changes" aria-labelledby="threads-insp-tab-changes">
          {#key checkoutKey}
            <LazyMount lazy={ChangesView} what="changes" variant="panel" props={{ workspaceId, sessionCwd: contextCwd, wsKey, threadId: contextThreadId, oncontext: addContext, visible: active === 'changes' && threads.inspectorVisible }} />
          {/key}
        </div>
      {/if}
      {#if visited.includes('pr')}
        <div class="ti-surface" hidden={active !== 'pr'} role="tabpanel" id="threads-insp-panel-pr" aria-labelledby="threads-insp-tab-pr">
          {#key checkoutKey}
            <LazyMount lazy={PrSurfaceView} what="the pull request" variant="panel" props={{ repo, branch, threadId: contextThreadId, oncontext: addContext }} />
          {/key}
        </div>
      {/if}
      {#if visited.includes('side')}
        <div class="ti-surface" hidden={active !== 'side'} role="tabpanel" id="threads-insp-panel-side" aria-labelledby="threads-insp-tab-side">
          <LazyMount lazy={SideChatView} what="the side chat" variant="panel" props={{ mainId: focusedSession?.id ?? null }} />
        </div>
      {/if}
      {#if visited.includes('connections')}
        <div class="ti-surface" hidden={active !== 'connections'} role="tabpanel" id="threads-insp-panel-connections" aria-labelledby="threads-insp-tab-connections">
          <LazyMount lazy={ConnectionsView} what="connections" variant="panel" props={{ workspaceId, focusedSessionId: threads.focusedSessionId }} />
        </div>
      {/if}
      {#if visited.includes('flow')}
        <div class="ti-surface" hidden={active !== 'flow'} role="tabpanel" id="threads-insp-panel-flow" aria-labelledby="threads-insp-tab-flow">
          <LazyMount lazy={FlowMonitorView} what="the flow monitor" variant="panel" props={{ sessionId: contextThreadId, workspaceId, visible: active === 'flow' && threads.inspectorVisible }} />
        </div>
      {/if}
      {#if visited.includes('subagent') && (threadsChrome.subagentId || threadsChrome.subagentTask)}
        <div class="ti-surface" hidden={active !== 'subagent'} role="tabpanel" id="threads-insp-panel-subagent" aria-labelledby="threads-insp-tab-subagent">
          {#if threadsChrome.subagentId}
            <LazyMount lazy={RuntimeSubagentPaneView} what="subagent" variant="panel" props={{ id: threadsChrome.subagentId }} />
          {:else if threadsChrome.subagentTask}
            <LazyMount lazy={RuntimeSubagentTaskPaneView} what="subagent" variant="panel" props={{ sessionId: threadsChrome.subagentTask.sessionId, itemId: threadsChrome.subagentTask.itemId, title: threadsChrome.subagentTask.title }} />
          {/if}
        </div>
      {/if}
      {#if visited.includes('browser')}
        <div class="ti-surface" hidden={active !== 'browser'} role="tabpanel" id="threads-insp-panel-browser" aria-labelledby="threads-insp-tab-browser">
          <!-- Legacy terminal agent threads submit via targetSessionId; structured
               runtime threads attach source URL + excerpt into the intended thread's
               draft via draftTarget/onattachdraft without auto-sending. -->
          <LazyMount
            lazy={BrowserTab}
            what="the browser"
            variant="panel"
            props={{
              embedded: true,
              targetSessionId: focusedSession && !isRuntimeThread(focusedSession) && focusedSession.kind === 'agent' ? focusedSession.id : null,
              draftTarget: browserDraftTarget,
              onattachdraft: attachBrowserAskDraft,
            }}
          />
        </div>
      {/if}
    {:else}
      <ul class="ti-launcher" data-testid="threads-surface-launcher">
        {#each launcher as s (s.id)}
          <li>
            <button
              type="button"
              class="ti-row"
              disabled={!!s.disabled}
              title={s.disabled ?? `Open ${s.label} (${s.key})`}
              aria-keyshortcuts={s.key}
              data-testid="threads-surface-{s.id}"
              onpointerenter={() => s.prefetch?.()}
              onclick={() => launch(s)}
            >
              <Icon name={s.icon} size={14} />
              <span class="ti-label">{s.label}</span>
              <kbd class="ti-key">{s.key}</kbd>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </div>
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
  /* Bound the overview as a whole so the surface or launcher has room. */
  .ti-overview {
    flex: 0 1 auto;
    min-block-size: 0;
    max-block-size: 45%;
    overflow-y: auto;
  }
  .ti-card {
    padding: 10px 10px 6px;
  }
  .ti-title {
    flex: 1;
    padding-inline-start: 8px;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .ti-file-heading {
    display: flex;
    align-items: center;
    min-inline-size: 0;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ti-file-heading .ti-title, .ti-file-heading :global(svg) { flex: none; }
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
  .ti-launcher {
    min-block-size: 0;
    overflow-y: auto;
    list-style: none;
    margin: 0;
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ti-row {
    inline-size: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    block-size: 40px;
    padding-inline: 10px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .ti-row :global(svg) {
    color: var(--text-dim);
  }
  .ti-row:hover:not(:disabled) {
    background: var(--hover);
  }
  .ti-row:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .ti-label {
    flex: 1;
  }
  .ti-key {
    min-inline-size: 20px;
    padding-inline: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: center;
  }
  /* Touch: no keyboard to press the key with. */
  @media (hover: none) {
    .ti-row { block-size: 44px; }
    .ti-key {
      display: none;
    }
  }
</style>
