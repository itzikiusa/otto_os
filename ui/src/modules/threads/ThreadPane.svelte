<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';

  // Share component loads across concurrent panes and quick remounts.
  // The structured-runtime conversation loads with the first runtime thread.
  const RuntimeThread = lazyComponent(() => import('./runtime/RuntimeThread.svelte'));
  // A plain shell thread's terminal (and its wrapper) loads with the first one.
  const ShellTerminal = lazyComponent(() => import('../../lib/components/LazyTerminal.svelte'));
  // A thread of a Factory run says which one, with a way there.
  const RunLine = lazyComponent(() => import('./ThreadRunLine.svelte'));
  const LegacyConversation = lazyComponent(() => import('../agents/conversation/ConversationView.svelte')); // ui-guards: allow — experimental threads embeds shared ConversationView
</script>

<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { tick } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import ThreadSubagentsStrip from './ThreadSubagentsStrip.svelte';
  import { factoryRunId } from '../../lib/factoryRuns.ts';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { events } from '../../lib/events.svelte';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { rowMenu } from '../../lib/rowMenu';
  import { resolveSessionThreadConfig, type InteractionMode } from '../../lib/providerModels';
  import { sessionState } from '../../lib/status';
  import { git } from '../../lib/stores/git.svelte';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { buildThreadMenu, relatedThreadsItem, reviveLegacyThread } from './threadMenu';
  import { TerminalDrawerView } from './threadLazy.svelte';
  import { harnessLabel, isPlainShellSession, sessionBranch } from './threadsHelpers';
  import { threadTextPrefix } from './threadTitle';
  import { threadRepos } from './threadRepos.svelte';
  import { projectFolder } from './projectFolder';
  import { threads } from './threadsStore.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { startThreadTerminal } from './runtime/threadTerminalStart';
  import { threadsHostCommands } from './runtime/threadsHost';
  import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { paneSeatLabel } from './runtime/paneSeatLabel';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { formatTokens, threadTokenTotal } from './runtime/turnUsage';
  interface Props {
    paneId: string;
    focused: boolean;
    multiPane: boolean;
    zoomed?: boolean;
    ontogglezoom?: () => void;
    dragOver?: boolean;
    onpanedragstart?: (id: string) => void;
    onpanedragover?: (id: string) => void;
    onpanedrop?: (id: string) => void;
    onpanedragend?: () => void;
    /** Kept for callers: rooms now start from the header's Related threads popover. */
    onstartroom?: (sessionId: string) => void;
  }
  let {
    paneId,
    focused,
    multiPane,
    zoomed = false,
    ontogglezoom,
    dragOver = false,
    onpanedragstart,
    onpanedragover,
    onpanedrop,
    onpanedragend,
  }: Props = $props();

  const runtime = $derived(runtimeThreads.get(paneId));
  const session = $derived(ws.getSession(paneId) ?? (runtime ? asThreadSession(runtime) : ws.archivedSessions.find(s => s.id === paneId) ?? null));
  const runId = $derived(factoryRunId(runtime ? asThreadSession(runtime) : null));
  const archived = $derived(!runtime && !!session?.archived);
  // An explicit native-agent start has a PTY, even if its family has no
  // transcript parser. Keep that terminal in the pane across reloads.
  const terminalThread = $derived(!runtime && session?.meta?.terminal_thread === true);
  let reopening = $state(false);
  async function reopen(): Promise<void> {
    if (!session || !archived || reopening) return;
    reopening = true;
    try { await reviveLegacyThread(session, false); } finally { reopening = false; }
  }
  const rawStatus = $derived(ws.statusMap[paneId] ?? session?.status ?? 'idle');
  const needsYou = $derived(ws.needsYou[paneId] === true);
  const paneState = $derived(sessionState(session, rawStatus, needsYou, { stale: events.state !== 'connected' }));
  // A council seat reads "Seat 2 · Opus · High" (two seats of one agent stay
  // apart); its tokens show once its conversation is loaded (never fetched for this).
  const seat = $derived(runtime ? paneSeatLabel(paneId) : null);
  let lastTurnsForTokens: readonly { turn_token_usage?: unknown }[] | null = null;
  let lastTurnUsages: unknown[] = [];
  let lastTokensText = '';
  const tokens = $derived.by(() => {
    const turns = runtimeViews.projections[paneId]?.turns;
    if (!turns || turns.length === 0) {
      lastTurnsForTokens = null;
      lastTurnUsages = [];
      lastTokensText = '';
      return '';
    }
    if (turns === lastTurnsForTokens) return lastTokensText;
    let sameUsage = turns.length === lastTurnUsages.length;
    if (sameUsage) {
      for (let i = 0; i < turns.length; i++) {
        if (turns[i].turn_token_usage !== lastTurnUsages[i]) {
          sameUsage = false;
          break;
        }
      }
    }
    lastTurnsForTokens = turns;
    if (sameUsage) return lastTokensText;
    lastTurnUsages = turns.map((t) => t.turn_token_usage);
    lastTokensText = formatTokens(threadTokenTotal(turns, runtime?.provider));
    return lastTokensText;
  });
  // A narrow pane (Grid at 1280) keeps its composer: secondary header
  // buttons move into its ⋯.
  let paneW = $state(0);
  const narrow = $derived(paneW > 0 && paneW < 460);
  // Branch for the composer meta row too: metadata / registered repo, else the
  // repo detected behind the thread's folder.
  const detectedRepo = $derived(session ? threadRepos.repoFor(session.cwd, session.workspace_id) : null);
  useRepoStatuses(() => [detectedRepo?.id]);
  const detectedBranch = $derived.by((): string | null => {
    if (!detectedRepo) return null;
    return git.statusById[detectedRepo.id]?.branch || null;
  });
  const branch = $derived(detectedBranch ?? sessionBranch(session, () => detectedRepo, git.statusById));

  let convRef = $state<{ triggerSearch(): void } | null>(null);
  let titleBtn = $state<HTMLButtonElement | null>(null);
  let renaming = $state(false);
  let draftTitle = $state('');
  const statusBadge = $derived(
    paneState.key === 'needs-you'
      ? { text: 'Needs you', tone: 'warn' }
      : paneState.key === 'working' || paneState.key === 'running'
        ? { text: 'Working', tone: 'work' }
        : paneState.key === 'failed'
          ? { text: 'Failed', tone: 'err' }
          : null,
  );
  // The terminal drawer lives in the store so the page's top bar can drive
  // the focused pane (single view has no pane header of its own).
  const showTerminal = $derived(!archived && threads.isTerminalOpen(paneId));
  // A runtime thread has no terminal of its own: its drawer is a plain shell in
  // the thread's folder (`meta.terminal_of`, out of the thread lists like the
  // dock's shells), started on first open — once; a failure toasts.
  const runtimeShell = $derived(runtime ? threads.terminalOf(paneId) : null);
  let shellFailed = $state<Record<string, boolean>>({});
  $effect(() => { if (!showTerminal) delete shellFailed[paneId]; });
  $effect(() => {
    if (!showTerminal || !runtime || runtimeShell || shellFailed[paneId] || !ws.listSettled) return;
    const id = paneId;
    startThreadTerminal(runtime)
      .catch((e: unknown) => { shellFailed[id] = true; toastError('Couldn’t open a terminal', e); });
  });
  const toggleTerminal = (): void => threads.toggleTerminal(paneId);
  // The top bar's "Search conversation" asks the focused pane.
  let lastSearchN = 0;
  $effect(() => {
    const req = threads.searchRequest;
    if (req && req.id === paneId && req.n !== lastSearchN) {
      lastSearchN = req.n;
      convRef?.triggerSearch();
    }
  });

  function beginRename(): void {
    if (!session) return;
    draftTitle = session.title;
    renaming = true;
  }

  async function commitRename(): Promise<void> {
    if (!renaming) return;
    renaming = false;
    const next = draftTitle.trim();
    if (!session || !next || next === session.title) {
      await tick();
      titleBtn?.focus();
      return;
    }
    try {
      if (runtime) await runtimeThreads.rename(paneId, next);
      else await ws.renameSession(paneId, next);
      await tick();
      titleBtn?.focus();
    } catch (e) {
      draftTitle = next;
      renaming = true;
      toastError('Couldn’t rename thread', e);
    }
  }

  function onRenameKey(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e)) {
      e.preventDefault();
      void commitRename();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      renaming = false;
      void tick().then(() => titleBtn?.focus());
    }
  }

  async function spawnFollowupThread(opts: {
    beside: boolean;
    prompt?: string;
    mode?: InteractionMode;
  }): Promise<void> {
    if (!session) return;
    if (!opts.prompt && !opts.beside) {
      threads.startNewThread({ workspaceId: session.workspace_id, cwd: session.cwd });
      return;
    }
    const cwd = await projectFolder(session.cwd);
    if (!cwd) return threads.startNewThread({ workspaceId: session.workspace_id, draft: opts.prompt });
    try {
      const cfg = resolveSessionThreadConfig(session, null);
      const meta: Record<string, unknown> = {
        surface: 'threads',
        interaction_mode: opts.mode ?? cfg.interactionMode,
        ...(cfg.pinnedModel ? { model: cfg.pinnedModel } : {}),
        ...(cfg.effort ? { effort: cfg.effort } : {}),
      };
      const scratchOpts = {
        scratch: session.workspace_id === SCRATCH_WORKSPACE_ID && ws.currentId !== SCRATCH_WORKSPACE_ID,
      };
      const firstMsg = opts.prompt?.trim() ?? '';
      const created = firstMsg
        ? await ws.openSessionWithPrompt(
            {
              provider: session.provider,
              title: threadTextPrefix(firstMsg.replace(/\s+/g, ' '), 56),
              cwd,
              prompt: firstMsg,
              meta,
            },
            scratchOpts,
          )
        : await ws.createSessionQuiet(
            {
              kind: 'agent',
              provider: session.provider,
              title: `${harnessLabel(session.provider)} thread`,
              cwd,
              meta,
            },
            scratchOpts,
          );
      if (firstMsg) {
        transcript.recordOptimisticPrompt(created.id, firstMsg);
      }
      if (opts.beside) threads.openBeside(created.id);
      else threads.selectThread(created.id);
    } catch (e) {
      toastError('Couldn’t start thread', e);
    }
  }

  function openPaneMenu(e: MouseEvent): void {
    e.preventDefault();
    // Related threads (message, rooms) sits in every pane's ⋯ (threadMenu.ts).
    const others = multiPane ? threads.paneIds.filter((id) => id !== paneId) : [];
    const swapItems: MenuItem[] =
      others.length === 1
        ? [{ label: 'Swap panes', icon: 'swap', action: () => threads.swapPanes(paneId, others[0]) }]
        : others.length > 1
          ? [
              {
                label: 'Swap with',
                icon: 'swap',
                children: others.map((oid) => ({
                  label: runtimeThreads.get(oid)?.title ?? ws.getSession(oid)?.title ?? 'Pane',
                  action: () => threads.swapPanes(paneId, oid),
                })),
              },
            ]
          : [];
    const zoomItem: MenuItem[] = ontogglezoom
      ? [{ label: zoomed ? 'Restore split' : 'Zoom pane', icon: zoomed ? 'minimize' : 'maximize', action: ontogglezoom }]
      : [];
    const term: MenuItem[] =
      !archived && narrow && !terminalThread && !isPlainShellSession(session)
        ? [{ label: showTerminal ? 'Hide terminal drawer' : 'Terminal drawer', icon: 'terminal', action: toggleTerminal }]
        : [];
    const prefix = [...zoomItem, ...swapItems, ...term];
    const sep: MenuItem[] = prefix.length ? [{ separator: true }] : [];
    if (runtime) {
      const ev = { preventDefault() {}, stopPropagation() {}, currentTarget: e.currentTarget, type: e.type, detail: e.detail, clientX: e.clientX, clientY: e.clientY } as unknown as MouseEvent;
      e.preventDefault();
      e.stopPropagation();
      void import('./runtime/runtimeMenu').then(({ runtimeThreadMenu }) => {
        ctxMenu.show(ev, [...prefix, ...sep, ...runtimeThreadMenu(paneId), { separator: true }, relatedThreadsItem(paneId)]);
      });
    } else if (session) ctxMenu.show(e, [...prefix, ...sep, ...buildThreadMenu(session)]);
  }
  function paneFocus(node: HTMLElement): { destroy(): void } {
    const mark = (): void => {
      if (!focused) threads.focusPane(paneId);
    };
    node.addEventListener('pointerdown', mark);
    node.addEventListener('focusin', mark);
    return {
      destroy() {
        node.removeEventListener('pointerdown', mark);
        node.removeEventListener('focusin', mark);
      },
    };
  }
</script>

<article
  class="tp-pane"
  class:focused={focused && multiPane}
  class:drag-over={dragOver}
  class:narrow
  aria-label={session ? `Thread ${seat ?? session.title}` : 'Thread pane'}
  aria-current={focused && multiPane ? 'true' : undefined}
  data-testid="thread-pane-{paneId}"
  bind:clientWidth={paneW}
  use:paneFocus
  ondragover={(e) => {
    if (!multiPane || !onpanedragover) return;
    e.preventDefault();
    onpanedragover(paneId);
  }}
  ondrop={(e) => {
    if (!multiPane || !onpanedrop) return;
    e.preventDefault();
    onpanedrop(paneId);
  }}
>
  {#if multiPane}
    <header
      class="tp-head"
      role="toolbar"
      tabindex="-1"
      aria-label="Pane header"
      draggable={!renaming && !!onpanedragstart}
      ondragstart={(e) => {
        if (renaming) return;
        e.dataTransfer?.setData('text/plain', paneId);
        onpanedragstart?.(paneId);
      }}
      ondragend={() => onpanedragend?.()}
      oncontextmenu={openPaneMenu}
      use:rowMenu
    >
      <div class="tp-lead">
        <StatusDot state={paneState} />
        {#if session && hasProviderIcon(session.provider)}
          <ProviderIcon provider={session.provider} size={14} />
        {/if}
        {#if renaming}
          <input
            class="tp-rename-input"
            dir="auto"
            aria-label="Thread title"
            bind:value={draftTitle}
            use:focusOnMount
            onblur={() => void commitRename()}
            onkeydown={onRenameKey}
          />
        {:else}
          <button
            bind:this={titleBtn}
            type="button"
            class="tp-title ellipsis"
            dir="auto"
            title="{session?.title ?? 'Thread'}{branch ? ` · ${branch}` : ''} — double-click to rename (F2)"
            data-testid="pane-title-{paneId}"
            ondblclick={beginRename}
            onkeydown={(e) => {
              if (e.key === 'F2') {
                e.preventDefault();
                beginRename();
              }
            }}
          >
            {seat ?? session?.title ?? 'Loading thread…'}
          </button>
          {#if statusBadge && !narrow}
            <span class="tp-status tp-st-{statusBadge.tone}">{statusBadge.text}</span>
          {/if}
          {#if branch && !narrow}
            <span class="tp-branch ellipsis" dir="ltr" title="Branch: {branch}">
              <Icon name="branch" size={12} />{branch}
            </span>
          {/if}
          {#if tokens && !narrow}<span class="tp-tokens" data-testid="pane-tokens-{paneId}">{tokens}</span>{/if}
        {/if}
      </div>
      <div class="tp-actions">
        {#if !archived && !terminalThread && !isPlainShellSession(session) && !narrow}
          <button
            type="button"
            class="icon-btn"
            class:active={showTerminal}
            aria-pressed={showTerminal}
            aria-label={showTerminal ? 'Hide terminal drawer' : 'Show terminal drawer'}
            title="Terminal drawer"
            data-testid="pane-terminal-btn-{paneId}"
            onclick={toggleTerminal}
          >
            <Icon name="terminal" size={13} />
          </button>
        {/if}
        {#if ontogglezoom}
          <button
            type="button"
            class="icon-btn"
            class:active={zoomed}
            aria-pressed={zoomed}
            aria-label={zoomed ? 'Restore split layout' : 'Zoom pane'}
            title={zoomed ? 'Restore split layout' : 'Zoom pane'}
            data-testid="pane-zoom-{paneId}"
            onclick={ontogglezoom}
          >
            <Icon name={zoomed ? 'minimize' : 'maximize'} size={13} />
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn"
          aria-label="More thread actions"
          title="More actions"
          aria-haspopup="menu"
          onclick={openPaneMenu}
        >
          <Icon name="more" size={13} />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label="Close pane from split"
          title="Close from split (keeps thread running)"
          data-testid="pane-close-{paneId}"
          onclick={() => threads.closePane(paneId)}
        >
          <Icon name="x" size={13} />
        </button>
      </div>
    </header>
  {/if}

  {#if session}{#key paneId}<ThreadSubagentsStrip session={runtime ? asThreadSession(runtime) : session} />{/key}{/if}
  {#if runtime && runId}<LazyMount lazy={RunLine} what="the Factory run" variant="compact" quiet props={{ runId, workspaceId: runtime.workspace_id }} />{/if}
  <div class="tp-body">
    {#if !session}
      <EmptyState
        variant="panel"
        icon="threads"
        title="Thread unavailable"
        body="This session is no longer loaded in the workspace."
      >
        <button type="button" class="btn small" onclick={() => threads.closePane(paneId)}>
          Close pane
        </button>
      </EmptyState>
    {:else if runtime}
      {#key paneId}
        <LazyMount lazy={RuntimeThread} what="conversation" variant="panel" props={{ sessionId: paneId, focused, hostCommands: threadsHostCommands }} />
      {/key}
    {:else if archived && isPlainShellSession(session)}
      <EmptyState variant="panel" icon="terminal" title="Closed terminal" body="Reopen this thread to use the terminal." />
    {:else if isPlainShellSession(session) || (terminalThread && !archived)}
      <div class="tp-shell-wrap otto-force-dark" data-testid={terminalThread ? 'thread-agent-terminal' : undefined}>
        <LazyMount lazy={ShellTerminal} what="the terminal" variant="panel" props={{ sessionId: paneId, forceDark: true, autoFocus: focused, resumeOnOpen: focused }} />
      </div>
    {:else if LegacyConversation.component}
      <LegacyConversation.component
        bind:this={convRef}
        sessionId={paneId}
        workspaceId={session.workspace_id}
        readonly={archived}
        resumeOnOpen={focused && !archived}
        surface="threads"
        ontoggleterminal={toggleTerminal}
        onopeninspector={(tab) => threads.setInspectorTab(tab)}
        onnewthread={(opts) => void spawnFollowupThread(opts)}
        onsidechat={(q) => threads.openSideChat(paneId, q)}
        branchHint={branch}
      />
    {:else}
      <LazyMount lazy={LegacyConversation} what="conversation" variant="panel" />
    {/if}
  </div>

  {#if archived}
    <div class="tp-closed" data-testid="archived-thread">
      <span>Closed · Read only</span>
      {#if ws.myRole !== 'viewer'}
        <button type="button" class="btn small" disabled={reopening} onclick={reopen}>{reopening ? 'Reopening…' : 'Reopen thread'}</button>
      {/if}
    </div>
  {/if}

  {#if showTerminal && runtime && TerminalDrawerView.component}
    {#if runtimeShell}<TerminalDrawerView.component sessionId={runtimeShell.id} title={runtime.title} onclose={toggleTerminal} threadId={runtime.id} />{/if}
  {:else if showTerminal && session && !terminalThread && !isPlainShellSession(session) && TerminalDrawerView.component}
    <TerminalDrawerView.component
      sessionId={paneId}
      title={session.title}
      onclose={toggleTerminal}
    />
  {/if}
</article>

<style>
  .tp-pane {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .tp-pane.drag-over {
    border-color: var(--accent-solid);
    box-shadow: inset 0 0 0 2px var(--accent-soft);
  }
  .tp-pane:not(.focused) .tp-title {
    font-weight: 500;
    color: var(--text-dim);
  }
  .tp-status {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 500;
    padding: 0 6px;
    border-radius: 999px;
    white-space: nowrap;
  }
  .tp-st-warn { color: var(--warning); background: var(--warning-soft); }
  .tp-st-work { color: var(--success); background: var(--success-soft); }
  .tp-st-err { color: var(--danger); background: var(--danger-soft); }
  .tp-branch {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-inline-size: 130px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .tp-tokens {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .tp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    block-size: var(--chrome-row-h);
    padding-inline: 10px;
    background: var(--bg-sidebar);
    border-block-end: 1px solid var(--separator);
    flex-shrink: 0;
  }
  .tp-lead {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    flex: 1;
  }
  .tp-title {
    border: 0;
    padding: 2px 4px;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 600;
    text-align: start;
    cursor: pointer;
    min-width: 0;
    max-width: 320px;
  }
  .tp-title:hover {
    background: var(--hover);
  }
  .tp-rename-input {
    min-width: 120px;
    max-width: 240px;
    padding: 2px 6px;
    border-radius: var(--radius-s);
    border: 1px solid var(--accent-line-strong);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    outline: none;
  }
  .tp-rename-input:focus {
    border-color: var(--accent-line-strong);
    box-shadow: 0 0 0 2px var(--accent-soft);
  }
  .tp-actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }
  .tp-actions :global(.icon-btn.active) {
    background: var(--sel-fill);
    color: var(--text);
  }
  .tp-closed {
    display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: var(--sp-2);
    padding: var(--sp-3); border-block-start: 1px solid var(--separator);
    color: var(--text-dim); font-size: var(--fs-m);
  }
  .tp-body {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .tp-shell-wrap {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
  }
  /* A transcript (PTY) thread reads like a structured one: the reading
     column's gutters, the person's message a calm right-aligned bubble, the
     agent's prose plain, both at --fs-l / 1.6 (ConversationView sets the
     760 px measure for its threads surface; the classic Agents view is untouched). */
  .tp-body :global(.conv[data-surface='threads'] .conv-col) {
    padding-inline: var(--sp-6);
  }
  .tp-body :global(.conv[data-surface='threads'] .bubble) {
    max-width: 82%;
    border-color: transparent;
    background: var(--surface-2);
    box-shadow: none;
    font-size: var(--fs-l);
    line-height: 1.6;
  }
  .tp-body :global(.conv[data-surface='threads'] .md.md-body:not(.small)) {
    font-size: var(--fs-l);
    line-height: 1.6;
  }
</style>
