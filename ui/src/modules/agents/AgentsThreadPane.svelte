<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // A structured thread as an Agents pane (spec A2: terminals and chats tile
  // together). ONE header line, the terminal pane's — title · workspace ·
  // folder or branch · status word · ⋯ · End (· ✕ in a split) — over the Threads conversation and
  // composer, imported through the runtime-thread port (EmbeddedRuntimeThread:
  // approvals and questions are answered in it), never copied. Its own chunk:
  // a canvas of terminals only never loads it. No pop-out (terminals only), no
  // Terminal ⇄ Chat switch (a thread is only a chat).
  import { onMount, tick, untrack } from 'svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { copyWithToast } from '../../lib/clipboard';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadRuntimeThreadView, type RuntimeEmbedStatus } from '../../lib/runtimeThreadPort';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { events } from '../../lib/events.svelte';
  import { router } from '../../lib/router.svelte';
  import { sessionState } from '../../lib/status';
  import { sessionWord } from '../../lib/statusWords';
  import PaneIdentity from './PaneIdentity.svelte';
  import PaneStatus from './PaneStatus.svelte';
  import PaneZoom from './PaneZoom.svelte';
  import PaneEnd from './PaneEnd.svelte';
  import { paneWorkspaceTip } from './PaneWorkspace.svelte';
  import { pendingKinds } from './threadFeeds.svelte';
  import { cwdLabel } from '../../lib/paneHeader';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import PanePhoneRow from './PanePhoneRow.svelte';
  import { asThreadSession, runtimeThreads } from '../threads/runtime/runtimeThreads.svelte'; // ui-guards: allow — the thread's own row (one store with Threads)

  interface Props {
    threadId: string;
    focused: boolean;
    /** In a split: ✕ closes the view (the thread keeps running); ⋯ › Close this view always. */
    showClose: boolean;
    /** In tiled view: maximize / restore zoom button. */
    showZoom?: boolean;
    onfocus: () => void;
    onclose: () => void;
    /** The title is the split / tiled drag handle, as on a terminal pane. */
    showGrip?: boolean;
    dragKey?: string;
    ondragpane?: (phase: 'start' | 'end') => void;
  }
  let { threadId, focused, showClose, showZoom = false, onfocus, onclose, showGrip = false, dragKey, ondragpane }: Props = $props();
  const maximized = $derived(ws.maximizedId === threadId);

  const View = lazyComponent(() => loadRuntimeThreadView());
  const row = $derived(runtimeThreads.get(threadId));
  const s = $derived(row ? asThreadSession(row) : null);
  /** The embed's own reading (a pending approval or question is "needs you" at once). */
  let embed = $state<RuntimeEmbedStatus>('idle');
  const status = $derived(s?.archived ? 'exited' : embed === 'working' ? 'working' : s?.status ?? 'idle');
  const kinds = $derived(pendingKinds(threadId));
  const st = $derived(sessionState(s, status, embed === 'needs-you' || kinds.length > 0, { stale: events.state !== 'connected' }));
  const word = $derived(sessionWord(st, { kinds }));
  const where = $derived.by(() => {
    const m = s?.meta as Record<string, unknown> | undefined;
    const b = [m?.git_branch, m?.branch, m?.worktree_branch].find((v): v is string => typeof v === 'string' && v.trim() !== '');
    return b ?? (s?.cwd ? cwdLabel(s.cwd) : null);
  });
  const current = $derived(focused || ws.activeSessionId === threadId);
  // The side panel's Git / Files follow this pane's folder while it is focused.
  $effect(() => {
    const cwd = s?.cwd;
    const id = threadId;
    if (!cwd) return;
    rightPanel.paneFolders.set(id, cwd);
    return () => void rightPanel.paneFolders.delete(id);
  });
  let paneW = $state(0);
  let compactMarkerWidth = $state(0);
  let headEl = $state<HTMLElement | null>(null);
  let titleBtnEl = $state<HTMLButtonElement | null>(null);
  let renaming = $state(false);
  let draftTitle = $state('');
  const gripOn = $derived(showGrip && dragKey != null && !viewport.isPhone);
  function startRename(): void {
    if (ws.myRole === 'viewer') return;
    draftTitle = s?.title ?? '';
    renaming = true;
  }
  function cancelRename(): void {
    renaming = false;
    void tick().then(() => titleBtnEl?.focus());
  }
  async function commitRename(): Promise<void> {
    if (!renaming) return;
    renaming = false;
    const next = draftTitle.trim();
    if (!next || next === (s?.title ?? '')) {
      void tick().then(() => titleBtnEl?.focus());
      return;
    }
    try {
      await runtimeThreads.rename(threadId, next);
      void tick().then(() => titleBtnEl?.focus());
    } catch (e) {
      toastError('Couldn’t rename thread', e);
      draftTitle = next;
      renaming = true;
    }
  }

  // A thread that is gone (or belongs to another workspace, e.g. persisted in
  // tabs before cross-workspace clicks switched workspaces) leaves the canvas.
  let seen = false;
  $effect(() => {
    if (row) {
      seen = true;
      if (
        ws.layoutReady &&
        ws.currentId &&
        row.workspace_id &&
        row.workspace_id !== ws.currentId &&
        row.workspace_id !== SCRATCH_WORKSPACE_ID
      ) {
        untrack(() => ws.closeTab(threadId));
      }
    } else if (seen) {
      untrack(() => ws.closeTab(threadId));
    }
  });
  onMount(() => {
    if (runtimeThreads.get(threadId)) return;
    runtimeThreads.loadOne(threadId).catch((e: unknown) => {
      if ((e as { status?: unknown } | null)?.status === 404) ws.closeTab(threadId);
    });
  });

  /** The thread's own menu (Threads' runtimeMenu) without what belongs to
   *  the Threads page (its pins, its "beside", its terminal, its
   *  Active / History tidy — Agents' History is End thread's, so "Move to
   *  History" beside it was a near-duplicate that changed nothing here). */
  const THREADS_ONLY = new Set(['Open beside', 'Terminal', 'Pin thread', 'Unpin thread', 'Move to History', 'Move back to Active']);
  const threadMenus = () => import('../threads/runtime/runtimeMenu'); // ui-guards: allow — a thread's own menu
  const narrow = $derived(paneW > 0 && paneW < 240);
  const tight = $derived(paneW > 0 && paneW < 180);
  const showFolder = $derived(!viewport.isPhone && !compactMarkerWidth);
  function openMenu(e: MouseEvent): void {
    e.preventDefault();
    e.stopPropagation();
    const trigger = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
    const isContext = e.type === 'contextmenu' && (e.clientX !== 0 || e.clientY !== 0);
    void threadMenus().then((m) => {
      const own = m.runtimeThreadMenu(threadId).filter((i) => !THREADS_ONLY.has(i.label ?? ''));
      const cwd = s?.cwd;
      const sep = { separator: true } as MenuItem;
      const items: MenuItem[] = [
        { label: 'Open in Threads', icon: 'threads', action: () => router.go(`threads/${threadId}`) },
        ...(!showFolder && cwd ? [{ label: 'Copy folder path', icon: 'copy' as const, action: () => void copyWithToast(cwd, 'folder path') }] : []),
        ...(showZoom ? [{ label: maximized ? 'Restore layout' : 'Zoom in on this thread', icon: (maximized ? 'minimize' : 'maximize') as MenuItem['icon'], action: () => ws.toggleMaximize(threadId) }] : []),
        ...own,
        // Always: a lone chat tab has no strip ✕ (only ⌘W).
        sep,
        { label: 'Close this view', icon: 'x', title: 'The thread keeps running', action: onclose } as MenuItem,
      ];
      if (!isContext && trigger) ctxMenu.showAt(trigger, items);
      else ctxMenu.show(e, items);
    });
  }
  const CLOSE_VIEW = 'Close this view (the thread keeps running)';
  const canEnd = $derived(ws.myRole !== 'viewer' && !!s && !s.archived);
  /** The same question the menu's End thread… asks. */
  async function endThread(): Promise<void> {
    try { await (await threadMenus()).closeThread(threadId); } catch (e) { toastError('Couldn’t end the thread', e); }
  }
  function onDragStart(e: DragEvent): void {
    if (!dragKey) return;
    e.dataTransfer?.setData('text/plain', dragKey);
    e.dataTransfer?.setData('application/x-otto-pane', dragKey);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
    ondragpane?.('start');
  }
</script>

<section
  class="tpane"
  class:focused
  class:current
  class:needs={st.key === 'needs-you'}
  aria-label="Thread {s?.title ?? ''}"
  data-testid="thread-pane-{threadId}"
  bind:clientWidth={paneW}
  onpointerdown={() => { if (!focused) onfocus(); }}
>
  <header class="tpane-head" class:touch={!viewport.isDesktop} class:quiet-head={showZoom && !maximized && viewport.isDesktop} bind:this={headEl}>
    <PanePhoneRow part="lead" />
    <PaneIdentity state={st} {word} {tight} workspaceId={s?.workspace_id}>
      {#if renaming}
        <input
          dir="auto"
          class="tpane-rename"
          aria-label="Thread name"
          bind:value={draftTitle}
          use:focusOnMount
          onblur={() => void commitRename()}
          onkeydown={(e) => {
            if (e.key === 'Enter' && !isImeComposing(e)) void commitRename();
            else if (e.key === 'Escape') { e.preventDefault(); cancelRename(); }
          }}
          onmousedown={(e) => e.stopPropagation()}
        />
      {:else}
        <button
          use:rowMenu
          bind:this={titleBtnEl}
          type="button"
          class="tpane-title"
          class:draggable={gripOn}
          draggable={gripOn ? 'true' : undefined}
          dir="auto"
          title="{s?.title ?? 'Thread'}{paneWorkspaceTip(s?.workspace_id)} — double-click to rename, right-click for options"
          ondblclick={startRename}
          ondragstart={gripOn ? onDragStart : undefined}
          ondragend={gripOn ? () => ondragpane?.('end') : undefined}
          oncontextmenu={(e) => { e.preventDefault(); openMenu(e); }}
          onkeydown={(e) => {
            if (e.key === 'F2') { e.preventDefault(); startRename(); }
          }}
        >{s?.title ?? 'Thread'}</button>
      {/if}
    </PaneIdentity>
    {#if showFolder && where}<button type="button" class="tpane-where mono" dir="ltr" title="Copy {s?.cwd ?? where}" onclick={() => void copyWithToast(s?.cwd ?? where, 'folder path')}>{where}</button>{/if}
    <span class="grow"></span>
    {#if !tight && !viewport.navDrawer}<PaneStatus state={st} {word} />{/if}
    {#if showZoom && !narrow}<PaneZoom id={threadId} noun="thread" />{/if}
    <button type="button" class="icon-btn tpane-more" title="More…" aria-label="More… — {s?.title ?? 'thread'}" aria-haspopup="menu" onclick={openMenu}><Icon name="more" size={13} /></button>
    {#if canEnd && (paneW === 0 || paneW >= 320)}<PaneEnd label="End thread — stops its agent; reopen it from History" onend={() => void endThread()} />{/if}
    {#if showClose && !narrow}<button type="button" class="icon-btn tpane-close" title={CLOSE_VIEW} aria-label={CLOSE_VIEW} onclick={onclose}><Icon name="x" size={12} /></button>{/if}
    <PanePhoneRow part="trail" head={headEl} />
  </header>
  <PanePhoneRow part="below" head={headEl} />
  <div class="tpane-body">
    <!-- Pass the container query result to the embedded conversation's compact prop. -->
    <div class="compact-marker" aria-hidden="true" bind:clientWidth={compactMarkerWidth}></div>
    <LazyMount lazy={View} what="the conversation" variant="panel" props={{ sessionId: threadId, workspaceId: row?.workspace_id ?? '', compact: Boolean(compactMarkerWidth), hideEmbedBarWhenUnlinked: true, onstatus: (x: RuntimeEmbedStatus) => (embed = x) }} />
  </div>
</section>

<style>
  /* The terminal pane's frame and header (SessionView), over the reading surface. */
  .tpane {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--bg);
    transition: border-color var(--dur-fast) ease-out;
  }
  .tpane.focused {
    border-color: var(--border-strong);
  }
  .tpane.needs {
    border-color: var(--warning);
  }
  .tpane-head {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--chrome-row-h);
    padding-inline: 10px 4px;
    background: var(--bg-sidebar);
    border-block-end: 1px solid var(--separator);
    flex-shrink: 0;
    overflow: clip;
  }
  .tpane-head.touch {
    height: var(--mobile-topbar-h);
  }
  /* Phone / tablet: ⋯ is finger-sized (44 px), as on a terminal pane. */
  .tpane-head.touch > .tpane-more {
    inline-size: 44px;
    block-size: 44px;
  }
  .tpane-title {
    flex: 0 1 auto;
    min-width: 0;
    border: 0;
    background: none;
    font: inherit;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    text-align: start;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    border-radius: var(--radius-s);
    padding-inline: 2px;
    cursor: default;
  }
  .tpane-title.draggable {
    cursor: grab;
  }
  .tpane:not(.current) .tpane-title {
    color: color-mix(in srgb, var(--text) 82%, transparent);
  }
  .tpane-rename {
    flex: 0 1 180px;
    min-width: 80px;
    height: 22px;
    padding: 0 6px;
    border: 1px solid var(--accent-line-strong);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
  }
  .tpane-where {
    flex: 0 1000 auto;
    min-width: 0;
    padding: 2px 4px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    cursor: pointer;
  }
  .tpane-where:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tpane-where::before { content: '·'; margin-inline-end: var(--sp-3); }
  .grow {
    flex: 1 1 0;
    min-width: 0;
  }
  .tpane-more,
  .tpane-close {
    flex-shrink: 0;
  }
  .tpane-body {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    container: thread-pane / inline-size;
  }
  .tpane-body > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .compact-marker { position: absolute; visibility: hidden; inline-size: 0; block-size: 0; }
  @container thread-pane (0px < inline-size < 520px) {
    .compact-marker { inline-size: 2px; }
  }
</style>
