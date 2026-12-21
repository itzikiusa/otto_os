<script module lang="ts">
  import { formatNumber, getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const COMPACT_FMT = getNumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 });
  const INT_FMT = getNumberFormat();
  const RESUME_TIME_FMT = getDateTimeFormat([], { hour: '2-digit', minute: '2-digit' });
  const fmtResume = (at: string): string => { const d = new Date(at); return Number.isNaN(d.getTime()) ? '' : `resumes ${RESUME_TIME_FMT.format(d)}`; };
</script>

<script lang="ts">
  // Thread details: ONE card for a thread's facts (T3 Code's details card) —
  // the folder (Open in ▾), the branch ▾, the one git action the checkout is
  // ready for (Commit → Push → Create PR → "PR #N", threadDetails.ts), Changes
  // +N −M, then its subagents (threadSubagents.ts): the thread it works
  // under, the ones running, the rest under Previous. It floats top-right of the conversation when there is room and
  // heads the right panel otherwise (ThreadsPage / ThreadInspector). Every
  // row is a door into an existing Otto surface (git store, the Git page's
  // commit composer, the Create-PR sheet and push flow — both confirm where
  // things go first —, the Changes and Pull request surfaces, the subagent's
  // own thread).
  import { backgroundTasks } from './runtime/backgroundTasks';
  import { api, isAbortError } from '../../lib/api/client';
  import type { DiffResp, Repo } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailsCard from '../../lib/components/DetailsCard.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { now } from '../../lib/stores/now.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { sharedAgentTasks, taskElapsed } from './runtime/agentTasks';
  import { withSwarm } from './runtime/swarmTasks';
  import { loadSwarmRoster, swarmRoster } from './runtime/swarmRoster.svelte';
  import { mainViewKey, openChildThread } from './runtime/childNav';
  import { councilOf } from './runtime/council';
  import { createThreadRelativesMemo, type ThreadRelatives } from './threadRelatives';
  import RuntimeTaskStop from './runtime/RuntimeTaskStop.svelte';
  import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { compactCommand, showThreadContextMenu } from './threadContextMenu';
  import { contextMeter } from './runtime/contextMeter';
  import { toastError } from '../../lib/toastError';
  import { mcpServerRows, mcpSummary } from './runtime/mcpServers';
  import { mcpServersSheet } from './runtime/mcpServersSheet.svelte';
  import { changeCount, changeNoun } from '../../lib/gitNextStep';
  import { changeStats, gitAction, workingLineTotals } from './threadDetails';
  import { perfCount } from '../../lib/perfCount';
  import { anyThread } from './threadRelay';
  import { subagentSection, subagentTally, type ChildTone, type SubagentRow, type SubagentWord } from './runtime/childThreads';
  import { threadParentId } from './threadOrigins';
  import { delegatedParentId } from './threadsHelpers';
  import { openBranchMenu, openOpenInMenu } from './threadGitMenus';
  import { threadsChrome } from './threadsChrome.svelte';
  import { branchPrs as threadPrs } from '../../lib/stores/branchPrs.svelte';
  import { compactPath, forgeLabel } from './threadsHelpers';
  import { threadRepos } from './threadRepos.svelte';
  import { threads } from './threadsStore.svelte';
  import { analyzeChangesOwnership } from './changesOwnership';
  import { collectAgentEditSources } from './threadAgentEdits';
  import { summarizeDirectiveCounts } from './descendantDirectives';
  import { descendantDirectives } from './descendantDirectives.svelte';
  import ThreadPrScopeModal from './ThreadPrScopeModal.svelte';
  import {
    clearPendingPrScopeSelection,
    validatePrScopeTransition,
    type PrScopeSelection,
  } from './prScopePreview';

  // The Create-PR sheet (outward confirm lives there) loads on first open, not with the page.
  const CreatePrLazy = lazyComponent(() => import('../git/CreatePr.svelte')); // ui-guards: allow — Threads reuses the one Create-PR sheet
  const DirectivePanelLazy = lazyComponent(() => import('./DescendantDirectivePanel.svelte'));

  interface Props {
    cwd: string;
    /** The thread the card describes; null on the new-thread stage. */
    threadId?: string | null;
    /** Floating beside the conversation (shadowed, dismissible) vs. flat heading the right panel. */
    floating?: boolean;
    /** Hides the floating card (remembered; ⋯ › View › Thread details brings it back). */
    ondismiss?: () => void;
    /** One summary row that opens on tap (a surface is open below it). */
    summary?: boolean;
    /** Heading the Agents right panel: facts only (the Git tab's commit card owns
     *  Commit → Push → PR), Changes opens that tab, a subagent opens as a pane
     *  here — never the Threads page's inspector. */
    agents?: boolean;
  }
  let { cwd, threadId = null, floating = false, ondismiss, summary = false, agents = false }: Props = $props();
  // A thread stopped on its provider's usage limit, and when it resumes (RuntimeUsageLimit).
  const limitRow = $derived.by(() => {
    const rt = threadId ? runtimeThreads.get(threadId) : null;
    if (rt?.last_turn_status !== 'failed' || rt.last_error_class !== 'usage_limit') return null;
    const at = (rt.meta as Record<string, unknown> | null | undefined)?.resume_at;
    return typeof at === 'string' ? fmtResume(at) : '';
  });
  const ctxMeter = $derived(contextMeter(threadId ? runtimeViews.projections[threadId]?.thread?.context_usage : null));
  const ctxCompact = $derived(compactCommand(threadId));
  /** "MCP · N servers" (the thread's MCP server list, from its last start). */
  const mcpServers = $derived(threadId ? (runtimeViews.projections[threadId]?.mcpServers ?? null) : null);
  const mcpLine = $derived(mcpServers && mcpServers.length ? mcpSummary(mcpServerRows(mcpServers, [], 'The agent')) : null);

  let openInEl = $state<HTMLButtonElement | null>(null);
  let branchEl = $state<HTMLButtonElement | null>(null);
  let gitMenuEl = $state<HTMLButtonElement | null>(null);
  let prOpen = $state(false);
  let prScopeOpen = $state(false);
  let pendingPrScope = $state<PrScopeSelection | null>(null);
  let directivesOpen = $state(false);
  let totals = $state<{ added: number; deleted: number } | null>(null);
  const latestDirective = $derived(descendantDirectives.latestFor(threadId));
  const directiveCounts = $derived(summarizeDirectiveCounts(latestDirective));

  const homePath = $derived(ws.scratch?.root_path ?? null);
  const project = $derived(cwd.replace(/\/+$/, ''));
  const workspaceId = $derived(ws.getAnySession(threadId)?.workspace_id ?? runtimeThreads.get(threadId)?.workspace_id ?? ws.currentId);
  const repo = $derived(threadRepos.repoFor(project, workspaceId));
  const repoChecked = $derived(threadRepos.checked(project, workspaceId));
  const status = $derived(repo ? (git.statusById[repo.id] ?? null) : null);
  const revision = $derived(repo ? git.liveRev[repo.id] : undefined);
  const stats = $derived(changeStats(status ? changeCount(status) : undefined, totals, status ? changeNoun(status) : 'file'));
  const branch = $derived(status?.branch || null);
  const forge = $derived(forgeLabel(repo));
  const pr = $derived(threadPrs.prFor(repo, branch));
  const action = $derived(
    gitAction({
      changes: status?.changes.length ?? 0,
      branch,
      upstream: status?.upstream ?? null,
      ahead: status?.ahead ?? 0,
      remote: !!repo?.remote_url,
      forge: !!forge,
      prNumber: pr?.number ?? null,
    }),
  );

  $effect(() => {
    void git.loadAllRepos();
  });
  $effect(() => {
    if (!repo) return;
    git.ensureStatus(repo.id);
    return git.subscribeRepo(repo.id);
  });

  // Editing a file already marked modified bumps liveRev even though the
  // status object stays identical. Debounce both signals into one summary.
  $effect(() => {
    const id = repo?.id ?? null;
    const st = status;
    // Never show a previous checkout's totals while this read is pending.
    totals = null;
    if (!id || st?.changes.length === 0) return;
    void revision;
    const ctl = new AbortController();
    const timer = setTimeout(() => {
      void api
        .get<DiffResp>(`/repos/${encodeURIComponent(id)}/diff?target=working&summary=true`, ctl.signal)
        .then((r) => {
          if (ctl.signal.aborted) return;
          totals = workingLineTotals(r);
        })
        .catch((e) => {
          if (!ctl.signal.aborted && !isAbortError(e)) totals = null;
        });
    }, 500);
    return () => {
      clearTimeout(timer);
      ctl.abort();
    };
  });

  // Everything working under this thread (runtime/childThreads.ts): a runtime
  // thread's subagents and the threads opened from it, a terminal thread's
  // delegated threads, and the thread it works under itself.
  // The thread's relatives use O(1) indexed children + keyed memoization:
  // unrelated thread updates neither scan `byId` nor recompute child summaries.
  const NO_TASKS = { running: [], finished: [] };
  const relativesMemo = createThreadRelativesMemo();
  let lastRelativesRef: ThreadRelatives | null = null;
  const relatives = $derived.by((): ThreadRelatives | null => {
    if (!threadId) {
      lastRelativesRef = null;
      return relativesMemo.compute({
        threadId: null,
        isRuntime: false,
        indexedChildren: [],
        parent: null,
        terminalSessions: ws.sessions,
        statusMap: ws.statusMap,
        delegatedParentOf: delegatedParentId,
      });
    }
    const rt = runtimeThreads.get(threadId);
    const parent = anyThread(threadParentId(rt ? asThreadSession(rt) : ws.getSession(threadId)));
    const next = relativesMemo.compute({
      threadId,
      isRuntime: !!rt,
      indexedChildren: runtimeThreads.allChildrenOf(threadId),
      parent: parent ? { id: parent.id, title: parent.title } : null,
      terminalSessions: ws.sessions,
      statusMap: ws.statusMap,
      delegatedParentOf: delegatedParentId,
    });
    if (next !== lastRelativesRef) {
      if (next) perfCount('detailsRelatives');
      lastRelativesRef = next;
    }
    return next;
  });
  // The same object the conversation reads (sharedAgentTasks), kept while a
  // streamed chunk changes no task: the section below then does not rerun.
  const taskSession = $derived(runtimeThreads.get(threadId));
  const taskProjection = $derived(threadId ? runtimeViews.projections[threadId] : undefined);
  $effect(() => {
    void loadSwarmRoster(taskSession, taskProjection?.turns.at(-1)?.id);
  });
  const tasks = $derived.by(() => {
    const rt = taskSession;
    if (!rt || !relatives) return NO_TASKS;
    const p = taskProjection;
    const items = p?.items ?? [];
    const tasks = sharedAgentTasks(rt.id, items, backgroundTasks(p, rt), { output: p?.output, childThreads: relatives.children });
    return rt.provider === 'agy' ? withSwarm(tasks, swarmRoster(rt.id), items) : tasks;
  });
  // Recomputed only when the tasks or the relatives are new objects (a
  // streamed chunk that changes neither keeps the same section).
  let lastSection: { tasks: unknown; rel: unknown; value: ReturnType<typeof subagentSection> | null } | null = null;
  const subagents = $derived.by(() => {
    const rel = relatives;
    if (!rel) return null;
    if (lastSection && lastSection.tasks === tasks && lastSection.rel === rel) return lastSection.value;
    const s = subagentSection(tasks, {
      parent: rel.parent,
      delegated: rel.delegated,
      providerOf: (id) => runtimeThreads.get(id)?.provider ?? null,
    });
    const value = s.parent || s.running.length || s.previous.length ? s : null;
    lastSection = { tasks, rel, value };
    return value;
  });
  /** The header tallies like the timeline row, most urgent first ("1 needs you · 1 working"). */
  const WORD_TONE: Record<SubagentWord, ChildTone> = { Queued: 'starting', Working: 'working', 'Needs you': 'needs-you', Done: 'done', Failed: 'failed', Limited: 'failed', Stopped: 'stopped' };
  /** "Subagents · 1 needs you · 1 working"; compared threads are counted as
   *  models, not subagents ("Compared with 2 models"). */
  function subagentsCap(s: { running: SubagentRow[]; previous: SubagentRow[] }): string {
    const isCompared = (r: SubagentRow): boolean => !!r.threadId && !!councilOf(runtimeThreads.get(r.threadId));
    const all = [...s.running, ...s.previous];
    const models = all.filter(isCompared).length;
    const working = s.running.filter((r) => !isCompared(r));
    if (models && models === all.length) return `Compared with ${models} ${models === 1 ? 'model' : 'models'}`;
    const head = `Subagents${working.length ? ` · ${subagentTally(working.map((r) => WORD_TONE[r.word])).text}` : ''}`;
    return models ? `${head} · compared with ${models} ${models === 1 ? 'model' : 'models'}` : head;
  }
  let previousOpen = $state(false);
  // A short screen (a phone on its side): heading the panel, the card is one
  // summary row (folder · branch · changes) that opens on tap, so the
  // surface below (Changes, a diff) keeps its height.
  const short = $derived(!floating && (viewport.isShort || summary));
  let expanded = $state(false);
  // Revealing a file or diff should leave room for the selected content.
  // Changes to a task's live progress must never collapse the card.
  $effect(() => {
    if (!agents && !floating) {
      void threads.inspectorTab;
      void threadId;
      expanded = false;
    }
  });
  const nowMs = $derived(subagents?.running.length ? now() : Date.now());

  /** Opens a thread from the card; on a phone the details drawer gives way to it. */
  function openThread(id: string, inMain = false): void {
    if (agents) {
      if (runtimeThreads.get(id)) ws.openSession(id, 'thread');
      ws.navigateToSession(id);
      return;
    }
    if (threads.inspectorCompact) threads.setInspectorOpen(false);
    openChildThread(id, inMain);
  }

  /** A subagent with its own thread opens it; a provider's own subagent
   *  opens its live activity & result pane in the right panel's Subagent tab. */
  const canOpenSubagent = (r: SubagentRow): boolean => !!(r.threadId || (r.task && threadId && !agents));

  function openSubagent(r: SubagentRow, e: MouseEvent): void {
    if (r.threadId) {
      openThread(r.threadId, mainViewKey(e));
      return;
    }
    if (r.task && threadId && !agents) {
      threadsChrome.selectSubagentTask(threadId, r.task.itemId ?? r.task.id, r.title);
      threads.setInspectorTab('subagent');
    }
  }

  const runningCount = $derived(subagents?.running.length ?? 0);
  const runningSubagent = $derived(subagents?.running.find(canOpenSubagent));
  function showRunning(e: MouseEvent): void {
    if (runningCount === 1 && runningSubagent) openSubagent(runningSubagent, e);
    else expanded = true;
  }

  // Compact past 10k (T3: "1m", not "1000k") so huge diffs keep the row calm.
  const fmt = (n: number): string => (n >= 10_000 ? COMPACT_FMT.format(n) : INT_FMT.format(n));
  const changeSummary = $derived(stats.clean ? 'No changes' : stats.lines ? `+${fmt(stats.lines.added)} −${fmt(stats.lines.deleted)}` : stats.fileLabel);

  // A sheet that failed to load says so instead of silently not opening.
  $effect(() => {
    if (prOpen && CreatePrLazy.error) {
      toasts.error('Couldn’t open Create PR', CreatePrLazy.error);
      prOpen = false;
      CreatePrLazy.retry();
    }
  });

  // The commit sheet (Git's changes panel over the thread) loads on first open.
  const CommitSheetLazy = lazyComponent(() => import('./ThreadCommitSheet.svelte'));
  let commitOpen = $state(false);
  $effect(() => {
    if (commitOpen && CommitSheetLazy.error) {
      toasts.error('Couldn’t open the commit sheet', CommitSheetLazy.error);
      commitOpen = false;
      CommitSheetLazy.retry();
    }
  });
  function commit(_r: Repo): void {
    commitOpen = true;
  }

  const prOwnership = $derived(
    repo && status && status.changes.length > 0
      ? analyzeChangesOwnership({
          changes: status.changes,
          repoPath: repo.path,
          agentSources: collectAgentEditSources(repo, threadId),
        })
      : null,
  );

  function openCreatePr(): void {
    if (status && status.changes.length > 0) prScopeOpen = true;
    else prOpen = true;
  }

  function runAction(): void {
    if (!repo) return;
    if (action.kind === 'commit') commit(repo);
    else if (action.kind === 'push' || action.kind === 'publish') void pushBranch(repo);
    else if (action.kind === 'create-pr') openCreatePr();
    else if (action.kind === 'pr') threads.setInspectorTab('pr');
  }

  // The action's chevron: every git step, whatever the state; rows that can't
  // apply are disabled and say why.
  function openGitMenu(): void {
    if (!gitMenuEl || !repo) return;
    const r = repo;
    const dirty = (status?.changes.length ?? 0) > 0;
    const canPush = !!branch && !!r.remote_url && (!status?.upstream || (status?.ahead ?? 0) > 0);
    const items: MenuItem[] = [
      { label: 'Commit…', icon: 'commit', disabled: !dirty, title: dirty ? 'Review the changes and commit' : 'Nothing to commit', action: () => commit(r) },
      {
        label: status?.upstream ? 'Push…' : 'Publish branch…',
        icon: 'arrowUp',
        hint: status?.upstream && status.ahead ? `↑${status.ahead}` : undefined,
        disabled: !canPush,
        title: canPush ? undefined : !r.remote_url ? 'This repo has no remote' : branch ? 'Nothing to push' : 'Check out a branch first',
        action: () => void pushBranch(r),
      },
      pr
        ? { label: `View PR #${pr.number}`, icon: 'pr', action: () => threads.setInspectorTab('pr') }
        : { label: 'Create PR…', icon: 'pr', disabled: !forge, title: forge ? undefined : 'This repo has no supported remote', action: () => openCreatePr() },
    ];
    ctxMenu.showAt(gitMenuEl, items, { align: 'end' });
  }

  async function pushBranch(r: Repo): Promise<void> {
    const st = git.statusById[r.id];
    if (!st?.branch) return;
    const dest = st.upstream ?? `origin/${st.branch}`;
    const n = st.ahead ?? 0;
    const ok = await confirmer.ask(
      st.upstream
        ? `Push ${n === 1 ? '1 commit' : `${n} commits`} on ${st.branch} to ${dest}${forge ? ` (${forge})` : ''}? Everyone with access to the remote can see them.`
        : `Publish ${st.branch} to ${dest}${forge ? ` (${forge})` : ''}? Everyone with access to the remote can see it.`,
      { title: st.upstream ? 'Push to remote' : 'Publish branch', confirmLabel: st.upstream ? 'Push' : 'Publish', danger: false },
    );
    if (!ok) return;
    const { runPush } = await import('../git/pushFlow'); // ui-guards: allow — the Git page's one push flow (rejected-push handling)
    await runPush(r.id, st, () => {});
  }

  const ACTION_ICON = { commit: 'commit', push: 'arrowUp', publish: 'arrowUp', 'create-pr': 'pr', pr: 'pr', none: 'pr' } as const;
</script>

<DetailsCard label="Thread details" {floating} testid="thread-details-card">
  {#if short}
    <div class="dc-line">
    <button type="button" class="dc-row dc-grow dc-summary" aria-expanded={expanded} title={expanded ? 'Fold the thread details' : 'Show the thread details'} data-testid="details-summary" onclick={() => (expanded = !expanded)}>
      <Icon name="folder" size={14} />
      <span class="dc-label" dir="auto">{[project.split('/').pop(), branch, changeSummary].filter(Boolean).join(' · ')}</span>
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
    </button>
      {#if summary && runningCount > 0}
        <button type="button" class="dc-running" title="Show running subagents" onclick={showRunning}>
          <Icon name="assistant" size={12} />{runningCount} working
        </button>
      {/if}
    </div>
  {/if}
  {#if !short || expanded}
  <div class="dc-group">
    <div class="dc-line">
      <div class="dc-row dc-grow dc-static" title={project} data-testid="details-folder">
        <Icon name="folder" size={14} />
        <span class="dc-label mono" dir="ltr">{compactPath(project, homePath)}</span>
      </div>
      {#if project}
        <button
          type="button"
          class="icon-btn dc-copy"
          aria-label="Copy folder path"
          title="Copy folder path"
          onclick={() => void copyWithToast(project, 'Copied folder path')}
        >
          <Icon name="copy" size={12} />
        </button>
      {/if}
      <button
        bind:this={openInEl}
        type="button"
        class="dc-end-btn"
        aria-haspopup="menu"
        title="Open the folder in Files, Git or a terminal; project scripts"
        data-testid="details-open-in"
        onclick={() => openInEl && openOpenInMenu(openInEl, { cwd: project, repo, files: agents ? () => ui.openRight('files') : undefined })}
      >Open in<Icon name="chevronDown" size={12} /></button>
      {#if ondismiss}
        <button type="button" class="icon-btn dc-x" aria-label="Hide thread details" title="Hide thread details (⋯ › View brings them back)" data-testid="details-dismiss" onclick={ondismiss}>
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
  </div>

  <div class="dc-group">
    {#if repo}
      <div class="dc-line">
        <button bind:this={branchEl} type="button" class="dc-row dc-grow" aria-haspopup="menu" title="Switch branch" data-testid="details-branch" onclick={() => { const id = repo.id; if (branchEl) void openBranchMenu(branchEl, repo, () => repo?.id === id); }}>
          <Icon name="branch" size={14} />
          <span class="dc-label mono" dir="ltr">{branch ?? 'Detached HEAD'}</span>
          <Icon name="chevronDown" size={12} />
        </button>
        {#if branch}
          <button
            type="button"
            class="icon-btn dc-copy"
            aria-label="Copy branch name"
            title="Copy branch name"
            onclick={() => void copyWithToast(branch, 'Copied branch name')}
          >
            <Icon name="copy" size={12} />
          </button>
        {/if}
      </div>
      {#if action.kind !== 'none' && !agents}
      <div class="dc-line">
        <button
          type="button"
          class="dc-row dc-grow"
          title={action.kind === 'create-pr' ? `Open a pull request on ${forge} — you review it before it is sent` : action.kind === 'push' || action.kind === 'publish' ? 'Asks where it goes first' : action.kind === 'commit' ? 'Open the commit composer in Git' : undefined}
          data-testid="details-git-action"
          data-kind={action.kind}
          onpointerenter={() => action.kind === 'create-pr' && CreatePrLazy.prefetch()}
          onclick={runAction}
        >
          <Icon name={ACTION_ICON[action.kind]} size={14} />
          <span class="dc-label">{action.label}</span>
        </button>
        <button bind:this={gitMenuEl} type="button" class="icon-btn dc-more" aria-haspopup="menu" aria-label="Commit, push or open a pull request" title="Commit · Push · Pull request" data-testid="details-git-menu" onclick={openGitMenu}>
          <Icon name="chevronDown" size={12} />
        </button>
      </div>
      {/if}
      <button type="button" class="dc-row" title="Review the working-tree changes" data-testid="details-changes" onclick={() => (agents ? ui.openRight('git') : threads.setInspectorTab('changes'))}>
        <Icon name="file" size={14} />
        <span class="dc-label">{stats.clean ? 'No changes' : 'Changes'}</span>
        {#if stats.fileLabel}
          <span class="dc-stat" data-testid="details-changes-files">{stats.fileLabel}</span>
        {:else if stats.lines}
          <span class="dc-stat mono" dir="ltr" title="{formatNumber(stats.lines.added)} added, {formatNumber(stats.lines.deleted)} deleted">
            <span class="dc-add">+{fmt(stats.lines.added)}</span>
            <span class="dc-del">−{fmt(stats.lines.deleted)}</span>
          </span>
        {/if}
      </button>
    {:else}
      <p class="dc-note">{!project ? 'Pick a project folder' : threadRepos.error(project, workspaceId) ? 'Couldn’t verify the checkout' : repoChecked ? 'Not a git repository' : 'Looking for a git repository…'}</p>
    {/if}
    {#if limitRow !== null}
      <div class="dc-row dc-static" data-testid="details-limit">
        <Icon name="clock" size={14} />
        <span class="dc-label">Limited</span>
        <span class="dc-stat dc-warn">{limitRow}</span>
      </div>
    {/if}
    {#if ctxMeter}
      <!-- How full the agent's context is (runtime/contextMeter.ts). -->
      <button type="button" class="dc-row" aria-haspopup="menu" title="Context: {ctxMeter.text}{ctxCompact ? ` — click to compact (/${ctxCompact})` : ''}" data-testid="details-context" onclick={(event) => showThreadContextMenu(event, threadId, ctxMeter, ctxCompact)}>
        <Icon name="gauge" size={14} />
        <span class="dc-label">Context</span>
        <span class="dc-stat mono" class:dc-warn={ctxMeter.tone === 'warning'} class:dc-danger={ctxMeter.tone === 'danger'} dir="ltr">{ctxMeter.pct} %</span>
      </button>
    {/if}
  </div>

  {#if mcpLine && threadId}
    {@const id = threadId}
    <div class="dc-group">
      <button type="button" class="dc-row" title="What this thread’s agent can use over MCP, and why a server is missing" data-testid="details-mcp" onclick={() => mcpServersSheet.open(id)}>
        <Icon name="plug" size={14} />
        <span class="dc-label">{mcpLine}</span>
      </button>
    </div>
  {/if}

  {#if subagents}
    {@const s = subagents}
    <div class="dc-group" data-testid="details-subagents">
      {#if s.parent}
        {@const parentId = s.parent.id}
        <button type="button" class="dc-row" title="The thread this one works under" data-testid="details-parent" onclick={() => openThread(parentId)}>
          <Icon name="arrowUp" size={14} />
          <span class="dc-label" dir="auto">{s.parent.title}</span>
        </button>
      {/if}
      {#if s.running.length || s.previous.length}
        <div class="dc-cap-row">
          <p class="dc-cap" data-testid="details-subagents-cap">{subagentsCap(s)}</p>
          {#if threadId && !agents}
            <button
              type="button"
              class="dc-dir-btn"
              class:held={directiveCounts.heldForReview > 0}
              data-testid="details-directives-btn"
              title="Apply a corrected requirement to selected descendants and review held results"
              onpointerenter={() => DirectivePanelLazy.prefetch()}
              onclick={() => (directivesOpen = true)}
            >
              {directiveCounts.heldForReview > 0
                ? `${directiveCounts.heldForReview} held`
                : latestDirective
                  ? `rev ${latestDirective.revision}`
                  : 'Update…'}
            </button>
          {/if}
        </div>
      {/if}
      {#each s.running as r (r.id)}
        {@render subagent(r)}
      {/each}
      {#if s.previous.length}
        <button type="button" class="dc-row dc-dim" aria-expanded={previousOpen} data-testid="details-previous" onclick={() => (previousOpen = !previousOpen)}>
          <Icon name={previousOpen ? 'chevronDown' : 'chevronRight'} size={12} />
          <span class="dc-label">Previous · {s.previous.length}</span>
        </button>
        {#if previousOpen}
          {#each s.previous as r (r.id)}
            {@render subagent(r)}
          {/each}
        {/if}
      {/if}
    </div>
  {/if}
  {/if}
</DetailsCard>

{#snippet subagentLabel(r: SubagentRow)}
      {@const elapsed = (r.word === 'Working' || r.word === 'Needs you') ? taskElapsed(r, nowMs) : null}
      {@const step = (r.word === 'Working' || r.word === 'Needs you') ? r.task?.stepSummary : null}
      {#if r.provider && hasProviderIcon(r.provider)}
        <ProviderIcon provider={r.provider} size={14} />
      {:else}
        <Icon name="assistant" size={14} />
      {/if}
      <span class="dc-sub-stack">
        <span class="dc-label" dir="auto" title={r.title}>{r.title}</span>
        <span class="dc-sub-meta">
          <span class="dc-word" data-word={r.word}>{r.word}</span>
          {#if elapsed}<span class="dc-sub-sep" aria-hidden="true">·</span><span class="mono">{elapsed}</span>{/if}
          {#if step}<span class="dc-sub-sep" aria-hidden="true">·</span><span class="dc-step ellipsis" dir="auto" title={step}>{step}</span>{/if}
        </span>
      </span>
{/snippet}

{#snippet subagent(r: SubagentRow)}
  <div class="dc-sub-wrap" data-testid="details-subagent" data-word={r.word}>
    <div class="dc-line dc-sub-line">
      {#if canOpenSubagent(r)}
        <button type="button" class="dc-row dc-grow dc-sub-row" title={`Open ${r.title}`} onclick={(e) => openSubagent(r, e)}>
          {@render subagentLabel(r)}
          <Icon name="chevronRight" size={12} />
        </button>
      {:else}
        <div class="dc-row dc-grow dc-static dc-sub-row" title={r.title}>{@render subagentLabel(r)}</div>
      {/if}
      {#if r.task && threadId && runtimeThreads.get(threadId)}<RuntimeTaskStop part="button" sessionId={threadId} task={r.task} />{/if}
    </div>
    {#if r.task && threadId && runtimeThreads.get(threadId)}<RuntimeTaskStop part="note" sessionId={threadId} task={r.task} />{/if}
  </div>
{/snippet}

{#if directivesOpen && threadId && DirectivePanelLazy.component}
  {@const DirectivePanel = DirectivePanelLazy.component}
  <DirectivePanel parentThreadId={threadId} onclose={() => (directivesOpen = false)} />
{/if}

{#if commitOpen && repo && CommitSheetLazy.component}
  {@const CommitSheet = CommitSheetLazy.component}
  <CommitSheet {repo} {threadId} onclose={() => (commitOpen = false)} />
{/if}

{#if prScopeOpen && repo && status && prOwnership}
  <ThreadPrScopeModal
    {repo}
    {status}
    analysis={prOwnership}
    baseBranch={pendingPrScope?.baseBranch ?? null}
    intent="pr"
    onclose={() => (prScopeOpen = false)}
    oncommit={() => { prScopeOpen = false; commitOpen = true; }}
    onreviewchanges={() => { prScopeOpen = false; threads.setInspectorTab('changes'); }}
    oncreatepr={(scope) => {
      const check = validatePrScopeTransition(scope, {
        sourceBranch: branch,
        targetBase: scope.baseBranch,
        liveHeadSha: scope.pinnedHead,
      });
      if (!check.valid) {
        toasts.warn('PR scope changed', check.reason ?? 'Review the updated comparison first.');
        return;
      }
      pendingPrScope = scope;
      prScopeOpen = false;
      prOpen = true;
    }}
  />
{/if}

{#if prOpen && repo && CreatePrLazy.component}
  {@const CreatePr = CreatePrLazy.component}
  <CreatePr
    repoId={repo.id}
    initialSource={pendingPrScope?.sourceBranch || (branch ?? undefined)}
    initialTarget={pendingPrScope?.baseBranch}
    pinnedHead={pendingPrScope?.pinnedHead}
    onclose={() => {
      clearPendingPrScopeSelection(repo.id);
      pendingPrScope = null;
      prOpen = false;
    }}
    oncreated={(created) => {
      clearPendingPrScopeSelection(repo.id);
      pendingPrScope = null;
      prOpen = false;
      threadPrs.forget(repo, branch);
      router.go(`git/${encodeURIComponent(repo.id)}/pr/${created.number}`);
    }}
  />
{/if}

<style>
  .dc-running {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 4px 8px;
    border: 0;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  @media (pointer: coarse) {
    .dc-running { min-block-size: var(--hit-min); }
  }


  .dc-copy {
    flex: none;
    opacity: 0.6;
  }
  .dc-cap-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding-inline-end: var(--sp-4);
  }
  .dc-dir-btn {
    flex: none;
    padding-block: var(--sp-1);
    padding-inline: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .dc-dir-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .dc-dir-btn.held {
    border-color: var(--warning);
    background: var(--warning-soft);
    color: var(--warning);
    font-weight: 600;
  }
  .dc-copy:hover {
    opacity: 1;
  }
  .dc-add {
    color: var(--success);
  }
  .dc-del {
    color: var(--danger);
  }
  .dc-sub-wrap {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
  }
  .dc-sub-line {
    gap: 4px;
    padding-inline-end: 8px;
  }
  .dc-sub-row {
    padding-block: 6px;
  }
  .dc-sub-stack {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .dc-sub-meta {
    display: flex;
    align-items: center;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .dc-sub-sep {
    flex: none;
    opacity: 0.6;
  }
  .dc-step {
    flex: 1 1 auto;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .dc-word {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .dc-word[data-word='Needs you'] {
    color: var(--warning);
    font-weight: 600;
  }
  .dc-word[data-word='Limited'] {
    color: var(--warning);
  }
  .dc-word[data-word='Failed'] {
    color: var(--danger);
  }
  .dc-word[data-word='Done'] {
    color: var(--success);
  }
</style>
