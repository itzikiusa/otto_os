<script module lang="ts">
  import { formatNumber, getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const COMPACT_FMT = getNumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 });
  const INT_FMT = getNumberFormat();
  const RESUME_TIME_FMT = getDateTimeFormat([], { hour: '2-digit', minute: '2-digit' });
  const fmtResume = (at: string): string => { const d = new Date(at); return Number.isNaN(d.getTime()) ? '' : `resumes ${RESUME_TIME_FMT.format(d)}`; };
</script>

<script lang="ts">
  // Thread details: ONE place for a thread's facts. In Threads it is the foot
  // of the right panel (ThreadInspector): Folder (Open in ▾), Context and
  // Subagents (threadSubagents.ts: the thread it works under, the ones
  // running, the rest under Previous). The branch and the git action lead the
  // page header; a phone or tablet header has no room, so the foot carries
  // them there, with Changes. Agents' right panel shows the same facts as a
  // card (`agents`). Every row is a door into an existing Otto surface.
  import { backgroundTasks } from './runtime/backgroundTasks';
  import { api, isAbortError } from '../../lib/api/client';
  import type { DiffResp } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailsCard from '../../lib/components/DetailsCard.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { now } from '../../lib/stores/now.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sharedAgentTasks, taskElapsed } from './runtime/agentTasks';
  import { withSwarm } from './runtime/swarmTasks';
  import { loadSwarmRoster, swarmRoster } from './runtime/swarmRoster.svelte';
  import { mainViewKey, openChildThread } from './runtime/childNav';
  import { councilOf, linkedChildren } from './runtime/council';
  import { mapChildThreadSummaries } from './runtime/runtimeComposer';
  import ThreadGitSteps from './ThreadGitSteps.svelte';
  import RuntimeTaskStop from './runtime/RuntimeTaskStop.svelte';
  import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { contextMeter } from './runtime/contextMeter';
  import { toastError } from '../../lib/toastError';
  import { mcpServerRows, mcpSummary } from './runtime/mcpServers';
  import { mcpServersSheet } from './runtime/mcpServersSheet.svelte';
  import { changeCount, changeNoun } from '../../lib/gitNextStep';
  import { changeStats, workingLineTotals } from './threadDetails';
  import { perfCount } from '../../lib/perfCount';
  import { anyThread } from './threadRelay';
  import { subagentSection, subagentTally, type ChildTone, type SubagentRow, type SubagentWord } from './runtime/childThreads';
  import { threadParentId } from './threadOrigins';
  import { delegatedParentId } from './threadsHelpers';
  import { openBranchMenu, openOpenInMenu } from './threadGitMenus';
  import { threadsChrome } from './threadsChrome.svelte';
  import { compactPath } from './threadsHelpers';
  import { threadRepos } from './threadRepos.svelte';
  import { threads } from './threadsStore.svelte';

  interface Props {
    cwd: string;
    /** The thread the card describes; null on the new-thread stage. */
    threadId?: string | null;
    /** One summary row that opens on tap (⋯ › View › Thread details). */
    summary?: boolean;
    /** The panel's overview: the subagents are listed, not only counted. */
    overview?: boolean;
    /** Heading the Agents right panel: facts only (the Git tab's commit card owns
     *  Commit → Push → PR), Changes opens that tab, a subagent opens as a pane
     *  here — never the Threads page's inspector. */
    agents?: boolean;
  }
  let { cwd, threadId = null, summary = false, overview = false, agents = false }: Props = $props();
  // A thread stopped on its provider's usage limit, and when it resumes (RuntimeUsageLimit).
  const limitRow = $derived.by(() => {
    const rt = threadId ? runtimeThreads.get(threadId) : null;
    if (rt?.last_turn_status !== 'failed' || rt.last_error_class !== 'usage_limit') return null;
    const at = (rt.meta as Record<string, unknown> | null | undefined)?.resume_at;
    return typeof at === 'string' ? fmtResume(at) : '';
  });
  const ctxMeter = $derived(contextMeter(threadId ? runtimeViews.projections[threadId]?.thread?.context_usage : null));
  const ctxCompact = $derived(
    threadId
      ? (runtimeViews.projections[threadId]?.commands.find((c) => c.name === 'compact')?.name ?? null)
      : null,
  );
  function openContextMenu(e: MouseEvent): void {
    if (!ctxMeter || !threadId) return;
    const id = threadId;
    const cmd = ctxCompact;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: `Context · ${ctxMeter.text}`, disabled: true },
      ...(cmd
        ? [
            {
              label: 'Compact the conversation',
              icon: 'fold' as const,
              hint: `/${cmd}`,
              title: 'Summarize the conversation so far and free context window',
              action: () => {
                void runtimeThreads.prompt(id, { text: `/${cmd}`, delivery: 'queue' }).catch((err) => toastError('Couldn’t compact conversation', err));
              },
            },
          ]
        : []),
    ]);
  }
  /** "MCP · N servers" (the thread's MCP server list, from its last start). */
  const mcpServers = $derived(threadId ? (runtimeViews.projections[threadId]?.mcpServers ?? null) : null);
  const mcpLine = $derived(mcpServers && mcpServers.length ? mcpSummary(mcpServerRows(mcpServers, [], 'The agent')) : null);

  let openInEl = $state<HTMLButtonElement | null>(null);
  let branchEl = $state<HTMLButtonElement | null>(null);
  let totals = $state<{ added: number; deleted: number } | null>(null);

  const homePath = $derived(ws.scratch?.root_path ?? null);
  const project = $derived(cwd.replace(/\/+$/, ''));
  const workspaceId = $derived(ws.getAnySession(threadId)?.workspace_id ?? runtimeThreads.get(threadId)?.workspace_id ?? ws.currentId);
  const repo = $derived(threadRepos.repoFor(project, workspaceId));
  const repoChecked = $derived(threadRepos.checked(project, workspaceId));
  const status = $derived(repo ? (git.statusById[repo.id] ?? null) : null);
  const revision = $derived(repo ? git.liveRev[repo.id] : undefined);
  const stats = $derived(changeStats(status ? changeCount(status) : undefined, totals, status ? changeNoun(status) : 'file'));
  const branch = $derived(status?.branch || null);
  function openBranches(): void {
    const id = repo?.id;
    if (repo && branchEl) void openBranchMenu(branchEl, repo, () => repo?.id === id);
  }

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
    if (!id || st?.changes.length === 0 || (!checkoutRows && !short)) return;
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
  // The thread's relatives depend on the thread lists, not on its stream:
  // derived apart, so a streamed delta does not rescan every thread.
  const NO_TASKS = { running: [], finished: [] };
  // The thread list changes on every session row update (a stream bumps its
  // own row): the same relatives keep the same object, so nothing below wakes.
  let lastRelatives: { key: string; value: Relatives } | null = null;
  type Relatives = { children: ReturnType<typeof mapChildThreadSummaries>; parent: { id: string; title: string } | null; delegated: { id: string; title: string; provider: string; status: string; startedAt: string | null }[] };
  const relatives = $derived.by((): Relatives | null => {
    if (!threadId) return null;
    const rt = runtimeThreads.get(threadId);
    const all = Object.values(runtimeThreads.byId);
    const parent = anyThread(threadParentId(rt ? asThreadSession(rt) : ws.getSession(threadId)));
    const value: Relatives = {
      children: rt ? mapChildThreadSummaries(linkedChildren(all, threadId)) : [],
      parent: parent ? { id: parent.id, title: parent.title } : null,
      // Delegated terminal threads, and a council's other seats (peers that
      // linkedChildren leaves out of the task list).
      delegated: [
        ...ws.sessions.filter((x) => !x.archived && delegatedParentId(x) === threadId),
        ...all.filter((x) => x.parent_id === threadId && councilOf(x)),
      ].map((x) => ({ id: x.id, title: x.title, provider: x.provider, status: ws.statusMap[x.id] ?? x.status, startedAt: ((x.meta as Record<string, unknown> | null | undefined)?.last_turn_started_at as string | undefined) ?? null, outcome: runtimeThreads.get(x.id)?.last_turn_status ?? null })),
    };
    const key = JSON.stringify(value);
    if (lastRelatives?.key === key) return lastRelatives.value;
    perfCount('detailsRelatives');
    lastRelatives = { key, value };
    return value;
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
  const WORD_TONE: Record<SubagentWord, ChildTone> = { Queued: 'starting', Working: 'working', 'Needs you': 'needs-you', Done: 'done', Quiet: 'stopped', Failed: 'failed', Limited: 'failed', Stopped: 'stopped' };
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
  // A short screen (a phone on its side): one summary row (folder · branch ·
  // changes) that opens on tap, so the view above keeps its height.
  const short = $derived(viewport.isShort || summary);
  /** Branch, git action and Changes: in the page header where it has room. */
  const checkoutRows = $derived(agents || viewport.isPhone || viewport.isTablet || viewport.isShort);
  /** Open or folded by hand; the overview starts open, a reading view folded. */
  let subagentsChoice = $state<boolean | null>(null);
  const subagentsOpen = $derived(agents || (subagentsChoice ?? overview));
  let expanded = $state(false);
  // Revealing a file or diff should leave room for the selected content.
  // Changes to a task's live progress must never collapse the card.
  $effect(() => {
    if (!agents) {
      void threads.inspectorTab;
      void threadId;
      expanded = false;
      subagentsChoice = null;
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
    else {
      expanded = true;
      subagentsChoice = true;
    }
  }

  // Compact past 10k (T3: "1m", not "1000k") so huge diffs keep the row calm.
  const fmt = (n: number): string => (n >= 10_000 ? COMPACT_FMT.format(n) : INT_FMT.format(n));
  const changeSummary = $derived(stats.clean ? 'No changes' : stats.lines ? `+${fmt(stats.lines.added)} −${fmt(stats.lines.deleted)}` : stats.fileLabel);

</script>

<DetailsCard label="Thread details" foot={!agents} testid="thread-details-card">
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
        {#if agents}<Icon name="folder" size={14} />{:else}<span class="dc-key">Folder</span>{/if}
        <span class="dc-label mono" class:dc-val={!agents} dir="ltr">{compactPath(project, homePath)}</span>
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
    </div>
  </div>

  {#if checkoutRows || !repo || limitRow !== null}
  <div class="dc-group">
    {#if repo && checkoutRows}
      <div class="dc-line">
        <button bind:this={branchEl} type="button" class="dc-row dc-grow" aria-haspopup="menu" title="Switch branch: {branch ?? 'detached HEAD'}" data-testid="details-branch" onclick={openBranches}>
          <Icon name="branch" size={14} />
          <span class="dc-label mono" dir="ltr">{branch ?? 'Detached HEAD'}</span>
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
        <!-- The row's own ▾, in one column with Open in ▾ and Commit ▾; the row button is the one the keyboard reaches. -->
        <button type="button" class="icon-btn dc-more" tabindex="-1" aria-hidden="true" aria-label="Switch branch" title="Switch branch" onclick={openBranches}><Icon name="chevronDown" size={12} /></button>
      </div>
      {#if !agents}<ThreadGitSteps {repo} />{/if}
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
    {:else if !repo}
      <p class="dc-note">{!project ? 'Pick a project folder' : threadRepos.ottoFolder(project, workspaceId) ? 'Otto’s own folder for a run' : threadRepos.error(project, workspaceId) ? 'Couldn’t verify the checkout' : repoChecked ? 'Not a git repository' : 'Looking for a git repository…'}</p>
    {/if}
    {#if limitRow !== null}
      <div class="dc-row dc-static" data-testid="details-limit">
        <Icon name="clock" size={14} />
        <span class="dc-label">Limited</span>
        <span class="dc-stat dc-warn">{limitRow}</span>
      </div>
    {/if}
  </div>
  {/if}
  {#if ctxMeter}
  <div class="dc-group">
      <!-- How full the agent's context is (runtime/contextMeter.ts). -->
      <button type="button" class="dc-row" aria-haspopup="menu" title="Context: {ctxMeter.text}{ctxCompact ? ` — click to compact (/${ctxCompact})` : ''}" data-testid="details-context" onclick={openContextMenu}>
        {#if agents}<Icon name="gauge" size={14} /><span class="dc-label">Context</span>{:else}<span class="dc-key">Context</span><span class="dc-label"></span>{/if}
        <span class="dc-stat mono" class:dc-warn={ctxMeter.tone === 'warning'} class:dc-danger={ctxMeter.tone === 'danger'} dir="ltr">{agents ? `${ctxMeter.pct} %` : `${ctxMeter.pct}% used`}</span>
      </button>
  </div>
  {/if}

  {#if agents && mcpLine && threadId}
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
        {#if agents}<p class="dc-cap" data-testid="details-subagents-cap">{subagentsCap(s)}</p>
        {:else}
          <button type="button" class="dc-row" aria-expanded={subagentsOpen} data-testid="details-subagents-cap" onclick={() => (subagentsChoice = !subagentsOpen)}>
            <span class="dc-label">{subagentsCap(s)}</span>
            <Icon name={subagentsOpen ? 'chevronDown' : 'chevronRight'} size={12} />
          </button>
        {/if}
      {/if}
      {#if subagentsOpen}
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
      {/if}
    </div>
  {:else if !agents && threadId}
    <div class="dc-group">
      <div class="dc-row dc-static" data-testid="details-no-subagents"><span class="dc-key">Subagents</span><span class="dc-label dc-val dc-dim">None</span></div>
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


  .dc-key { flex: none; color: var(--text-dim); }
  .dc-val { text-align: end; }
  .dc-copy {
    flex: none;
    opacity: 0.6;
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
