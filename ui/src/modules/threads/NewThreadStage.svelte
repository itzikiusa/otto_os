<script lang="ts">
  // The calm start state (T3 Code's draft hero): one heading that names the
  // project, ONE composer (RuntimeStartComposer — the same one every embed's
  // draft state uses) and `NewThreadMetaRow` beneath it. This host owns the
  // project / workspace choice and what a start does in Threads.
  import { onMount, untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { Repo, RuntimeAccessMode, Session } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { checkFolder } from '../../lib/folderCheck';
  import { auth } from '../../lib/stores/auth.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { accessCaution, canonicalPath, defaultStageFolder, folderLabel, stageAccess, threadsInCheckout } from './newThreadDefaults';
  import { buildFolderMenuItems, buildWorkspaceMenuItems } from './newThreadMenus';
  import NewThreadMetaRow from './NewThreadMetaRow.svelte';
  import { council } from './runtime/councilStage.svelte';
  import { isRuntimeProvider, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import RuntimeStartComposer from './RuntimeStartComposer.svelte';
  import type { StartLaunch } from './startComposer';
  import { placeholderTitle } from './threadTitle';
  import { FolderPickerModal } from './threadLazy.svelte';
  import { threadAccessDefault } from './threadAccessDefault.svelte';
  import { BRANCH_NAME_OK, createWorktree, runWorktreeSetup, takenBranches, worktreeBase } from './threadGitMenus';
  import { preparedNote, setupFailure } from './worktreeReady';
  import { toasts } from '../../lib/toast.svelte';
  import { worktreeBranch } from './worktreeBranch';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { FlowBarHandle } from './flows/flowModel';
  import type { ComposerSlashCommand } from '../../lib/slashActions';
  import { saveTransientComposerDraft } from '../../lib/stores/runtimeDraftCursor';
  import { threadRepos } from './threadRepos.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { harnessLabel, isThreadSession } from './threadsHelpers';
  import { threads } from './threadsStore.svelte';

  // Null until the person picks: the folder then follows the workspace as it
  // loads (newThreadDefaults.ts), so a late workspace never leaves the stage
  // silently in the home folder.
  let pickedCwd = $state<string | null>(null);
  let pickedAccess = $state<RuntimeAccessMode | null>(null);
  let useScratch = $state(false);
  let cwdError = $state('');
  let folderPicker = $state(false);
  let openInBeside = $state(false);
  let worktree = $state<{ path: string; branch: string | null; repo: Repo } | null>(null);
  let projectEl = $state<HTMLButtonElement | null>(null);
  // "New worktree": only the intent until the first message is sent — then
  // the branch is named from it (worktreeBranch.ts) and the worktree made,
  // with progress here and, on failure, the draft kept and Retry beside the error.
  let newWt = $state<{ repo: Repo; base: string | null; branch: string | null } | null>(null);
  let wtProgress = $state<string | null>(null);
  let wtError = $state<string | null>(null);
  let liveDraft = $state('');
  let composer = $state<{ retry(): Promise<void>; draftText(): string; setDraft(text: string): void } | null>(null);
  // Thread Flows: the preset strip (lazy). While a preset is picked, send starts the flow.
  const FlowBar = lazyComponent(() => import('./flows/FlowPresetBar.svelte'));
  let flowBar: FlowBarHandle | null = null;
  let flowSlash = $state.raw<ComposerSlashCommand[]>([]);
  let flowSelected = $state(false);
  /** A send is under way (worktree, folder check, the start): the flow strip's Launch shows it. */
  let launching = $state(false);

  const PROMPT_TEMPLATES = [
    { label: 'Review changes', text: 'Review the uncommitted changes and point out bugs, regressions, or missing tests.' },
    { label: 'Explain codebase', text: 'Give a concise architecture overview of this project and where the main entry points live.' },
    { label: 'Fix failing tests', text: 'Run the test suite, diagnose any failures, and propose a minimal fix.' },
  ] as const;

  const homePath = $derived(ws.scratch?.root_path ?? '~');
  const scratchActive = $derived(useScratch || ws.current === null);
  const targetWs = $derived(scratchActive ? SCRATCH_WORKSPACE_ID : (ws.currentId ?? SCRATCH_WORKSPACE_ID));
  const wsRepos = $derived(scratchActive ? [] : git.repos.filter((r) => r.workspace_id === ws.currentId));
  const recentCwds = $derived(
    [
      ...Object.values(runtimeThreads.byId).filter((r) => r.workspace_id === targetWs),
      ...ws.sessions.filter((s) => isThreadSession(s) && s.workspace_id === targetWs),
    ]
      .sort((a, b) => b.last_active_at.localeCompare(a.last_active_at))
      .map((s) => s.cwd ?? '')
      .filter(Boolean),
  );
  const fallback = $derived(
    defaultStageFolder({
      workspace: scratchActive ? null : ws.current,
      repos: wsRepos,
      recentCwds,
      lastProject: threadsChrome.lastProjectByWs[targetWs] ?? null,
      homePath,
    }),
  );
  const cwd = $derived(pickedCwd ?? fallback.path);
  const cleanCwd = $derived(cwd.trim().replace(/\/+$/, ''));
  const stageDraftKey = $derived(`threads-stage:${targetWs}:${cleanCwd}`);
  const onWorktree = $derived(worktree !== null && worktree.path.replace(/\/+$/, '') === cleanCwd);
  const repo = $derived(onWorktree ? worktree!.repo : threadRepos.repoFor(cleanCwd, targetWs));
  const branch = $derived(onWorktree ? worktree!.branch : repo ? (git.statusById[repo.id]?.branch ?? null) : null);
  const isHome = $derived(!cleanCwd || cleanCwd === '~' || canonicalPath(cleanCwd) === canonicalPath(homePath));
  const folderName = $derived(folderLabel(cleanCwd, { homePath, repos: [...wsRepos, ...(repo ? [repo] : [])], workspaces: ws.workspaces }));
  const projectName = $derived(isHome ? null : folderName);
  // What the first turn runs with, shown on the chip and sent with the start.
  const accessMode = $derived(stageAccess(pickedAccess, threadAccessDefault.skipPermissions));
  const caution = $derived(accessCaution(accessMode, { home: isHome, repo: repo ? true : threadRepos.checked(cleanCwd, targetWs) ? false : null }));
  // Another live, writable thread in this checkout (T2-17).
  const checkoutRoot = $derived(onWorktree ? worktree!.path : (repo?.path ?? cleanCwd));
  const busyHere = $derived(isHome ? [] : threadsInCheckout(runtimeThreads.live(), checkoutRoot));
  const threadsHere = (path: string): number => threadsInCheckout(runtimeThreads.live(), path).length;
  const wtPreviewBranch = $derived(
    newWt
      ? (newWt.branch ??
          (liveDraft.trim()
            ? worktreeBranch({ prompt: liveDraft, branches: [], defaultBranch: newWt.base, now: new Date() })
            : null))
      : null,
  );
  const resolvedTargetLabel = $derived.by(() => {
    const wsLabel = scratchActive ? 'No workspace' : (ws.current?.name ?? '');
    if (newWt) {
      const br = wtPreviewBranch ?? newWt.base ?? 'new branch';
      return `${newWt.repo.name} · new worktree (${br})`;
    }
    const base = onWorktree
      ? `${folderName}${worktree?.branch ? ` · ${worktree.branch}` : ''} (worktree)`
      : `${folderName}${branch ? ` · ${branch}` : ''}`;
    return wsLabel && wsLabel !== folderName ? `${wsLabel} · ${base}` : base;
  });
  const resolvedTargetTitle = $derived(cleanCwd || homePath);
  const recentProjectChips = $derived.by(() => {
    const seen = new Set<string>([canonicalPath(cleanCwd), canonicalPath(homePath)]);
    const out: { path: string; label: string }[] = [];
    for (const raw of recentCwds) {
      const p = raw.trim().replace(/\/+$/, '');
      const key = canonicalPath(p);
      if (!p || seen.has(key)) continue;
      seen.add(key);
      out.push({ path: p, label: folderLabel(p, { homePath, repos: wsRepos, workspaces: ws.workspaces }) });
      if (out.length >= 3) break;
    }
    return out;
  });

  onMount(() => threadAccessDefault.ensure());

  /** Clear all project-scoped worktree and folder launch state atomically when
   *  switching workspace or scratch scope so stale worktree choices never leak. */
  function resetProjectTarget(nextCwd: string | null): void {
    pickedCwd = nextCwd;
    worktree = null;
    newWt = null;
    pendingSetup = null;
    wtError = null;
    wtProgress = null;
    cwdError = '';
  }

  $effect(() => {
    const seeded = threads.draftCwd;
    const seedWs = threads.draftWorkspaceId;
    if (!seeded) return;
    if (seedWs === SCRATCH_WORKSPACE_ID) {
      useScratch = true;
      resetProjectTarget(seeded);
    } else if (!seedWs || seedWs === ws.currentId) {
      useScratch = false;
      resetProjectTarget(seeded);
    }
  });

  // Another workspace opened (the shell's switcher): clear project-scoped
  // worktree options atomically and drop any seed that belonged to the prior workspace.
  let seenWs: string | null = null;
  $effect(() => {
    const id = ws.currentId;
    if (seenWs !== null && id !== seenWs) {
      untrack(() => {
        const keepSeed = threads.draftCwd && threads.draftWorkspaceId === id ? threads.draftCwd : null;
        if (!keepSeed) {
          threads.draftCwd = null;
          threads.draftWorkspaceId = null;
        }
        resetProjectTarget(keepSeed);
      });
    }
    seenWs = id;
  });

  $effect(() => {
    threads.stageCwd = cleanCwd || null;
  });

  $effect(() => {
    if (repo && !onWorktree) git.ensureStatus(repo.id);
  });

  function setCwd(path: string): void {
    const norm = path.trim().replace(/\/+$/, '');
    if (worktree && worktree.path.replace(/\/+$/, '') !== norm) worktree = null;
    pickedCwd = path;
    cwdError = '';
    newWt = null;
    pendingSetup = null;
    wtError = null;
    wtProgress = null;
  }

  function chooseNewWorktree(r: Repo, base: string | null): void {
    newWt = { repo: r, base, branch: null };
    wtError = null;
  }

  async function nameBranch(): Promise<void> {
    const wt = newWt;
    if (!wt) return;
    let initial = wt.branch;
    if (!initial) {
      const taken = await takenBranches(wt.repo).catch(() => ({ branches: [] as string[], base: null }));
      initial = worktreeBranch({ prompt: composer?.draftText() ?? '', branches: taken.branches, defaultBranch: taken.base ?? wt.base, now: new Date() });
    }
    const name = await confirmer.promptText(`The new worktree’s branch${wt.base ? `, from ${wt.base}` : ''}. It is made when you send.`, {
      title: 'Name the branch',
      confirmLabel: 'Use this name',
      initial,
      validate: BRANCH_NAME_OK,
    });
    if (name && newWt === wt) newWt = { ...wt, branch: name.trim() };
  }

  /** A worktree made whose setup command has not succeeded yet: Retry runs
   *  only the setup ("Start without setup" skips it); the message stays. */
  let pendingSetup = $state<{ of: NonNullable<typeof newWt>; path: string; branch: string | null; name: string; skip?: boolean } | null>(null);

  /** Make the chosen new worktree (and run the repo's setup in it); its path,
   *  or null (the error is shown). */
  async function makeWorktree(req: StartLaunch, launchWs: string): Promise<string | null> {
    const wt = newWt!;
    wtError = null;
    try {
      if (pendingSetup?.of !== wt) {
        wtProgress = 'Naming the branch…';
        const taken = await takenBranches(wt.repo);
        const name = wt.branch ?? worktreeBranch({ prompt: req.withPrompt ? req.titleSeed : '', branches: taken.branches, defaultBranch: taken.base ?? wt.base, now: new Date() });
        wtProgress = `Creating worktree ${name}${wt.base ? ` from ${wt.base}` : ''}…`;
        const w = await createWorktree(wt.repo, name, wt.base);
        const note = preparedNote(w.prepared);
        if (note) toasts.info('Worktree made', note);
        pendingSetup = { of: wt, path: w.path, branch: w.branch, name: w.prepared?.setup ?? '' };
      }
      const ps = pendingSetup!;
      if (ps.name && !ps.skip) {
        wtProgress = `Setting up: ${ps.name}…`;
        const r = await runWorktreeSetup(wt.repo, ps.path, (line) => (wtProgress = `Setting up: ${ps.name} · ${line}`));
        if (!r.ok) throw new Error(setupFailure(r));
      }
      pendingSetup = null;
      if (targetWs === launchWs) pickWorktree(ps.path, ps.branch, wt.repo);
      return ps.path;
    } catch (e) {
      wtError = loadErrorText(e);
      return null;
    } finally {
      wtProgress = null;
    }
  }

  function pickWorktree(path: string, br: string | null, r: Repo): void {
    worktree = { path, branch: br, repo: r };
    setCwd(path);
  }

  function openProjectMenu(anchor: HTMLElement): void {
    const items = buildFolderMenuItems({
      scratchActive,
      currentWorkspace: ws.current,
      repos: wsRepos,
      sessions: ws.sessions,
      cwd,
      homePath,
      recentCwds,
      onPickPath: setCwd,
      onBrowse: () => (folderPicker = true),
    });
    items.push(
      { separator: true },
      {
        label: 'Switch workspace…',
        icon: 'layers',
        hint: scratchActive ? 'Scratch' : (ws.current?.name ?? undefined),
        action: () => queueMicrotask(() => openWorkspaceMenu(anchor)),
      },
    );
    ctxMenu.showAt(anchor, items);
  }

  function openWorkspaceMenu(anchor: HTMLElement): void {
    ctxMenu.showAt(
      anchor,
      buildWorkspaceMenuItems({
        workspaces: ws.workspaces,
        currentId: ws.currentId,
        scratchActive,
        homePath,
        // The chosen workspace's default (its last project or repo) applies,
        // and any project-scoped worktree launch options clear atomically.
        onSelectWorkspace: (w) => {
          threads.draftCwd = null;
          threads.draftWorkspaceId = null;
          useScratch = false;
          resetProjectTarget(null);
          void ws.select(w.id);
        },
        onSelectScratch: () => {
          threads.draftCwd = null;
          threads.draftWorkspaceId = null;
          useScratch = true;
          resetProjectTarget(null);
        },
      }),
    );
  }

  async function launch(req: StartLaunch): Promise<boolean> {
    const { provider } = req;
    // Capture destination workspace, folder, and draft key BEFORE any await so
    // switching workspaces during worktree creation or folder check cannot retarget
    // the launch or wipe another workspace's draft.
    const launchWs = targetWs;
    const launchScratch = scratchActive;
    const submittedDraftKey = stageDraftKey;
    const submittedSeats = req.council ? council.seats : undefined;
    // A picked flow preset takes this send (composer Enter and its own Launch alike).
    // Capture its workspace, preset, and quick overrides BEFORE any await so
    // switching workspaces during worktree/folder checks cannot retarget the flow.
    const flow = flowBar?.active() && req.withPrompt ? flowBar : null;
    const runFlow = flow ? (flow.prepare ? flow.prepare(req.message, launchWs, req.attachments) : flow.check(req.message) ? (d: string) => flow.launch(req.message, d, req.attachments) : null) : null;
    if (flow && !runFlow) return false;
    // A made worktree moves the stage onto it (its own draft: an empty box),
    // so a start that fails after that puts the prompt back — never lost.
    const text = composer?.draftText() ?? '';
    const keep = (): false => {
      if (text && targetWs === launchWs && composer && !composer.draftText().trim()) {
        composer.setDraft(text);
        if (stageDraftKey !== submittedDraftKey) saveTransientComposerDraft(submittedDraftKey, '');
      }
      return false;
    };
    let dir = cwd.trim();
    if (homePath !== '~' && (dir === '~' || dir.startsWith('~/'))) dir = homePath + dir.slice(1);
    // Every provider starts after this: the worktree comes first.
    if (newWt) {
      const made = await makeWorktree(req, launchWs);
      if (!made) return false;
      dir = made;
    }
    if (dir !== '') {
      cwdError = '';
      const check = await checkFolder(dir, (url) => api.get(url));
      if (!check.ok) {
        if (targetWs === launchWs) cwdError = check.message;
        return keep();
      }
    }
    if (runFlow) {
      if (!(await runFlow(dir))) return keep();
      started(launchWs, launchScratch, dir);
      return true;
    }
    // A foreground council may already have unmounted the stage by the
    // time the request settles. Read its derived draft key while still here.
    const draftMoved = stageDraftKey !== submittedDraftKey;
    const firstMsg = req.message;
    try {
      const meta: Record<string, unknown> = {
        surface: 'threads',
        interaction_mode: req.interactionMode,
        ...(req.model ? { model: req.model } : {}),
        ...(req.effort ? { effort: req.effort } : {}),
        ...(req.accountId ? { account_id: req.accountId } : {}),
      };
      const title = placeholderTitle(req.titleSeed, `${harnessLabel(provider)} thread`);
      const opts = { scratch: launchScratch };
      const created = req.council
        ? (await council.start(launchWs, { prompt: firstMsg, title, cwd: dir || null }, req.background ? 'background' : 'panes', submittedSeats))[0]
        : req.runtime && isRuntimeProvider(provider, auth.meta)
          ? await runtimeThreads.start(launchWs, {
              provider,
              title,
              titleAuto: !!req.titleSeed,
              cwd: dir || null,
              model: req.model,
              accountId: req.accountId,
              effort: req.effort ?? undefined,
              plan: req.plan,
              accessMode: req.accessMode ?? undefined,
              prompt: firstMsg,
              attachments: req.attachments,
            })
          : !launchScratch && ws.currentId !== launchWs
            ? firstMsg
              ? (await api.post<{ session: Session }>(`/workspaces/${launchWs}/sessions/open`, { provider, title, cwd: dir || null, prompt: firstMsg, meta: { ...meta, work: { origin: 'manual' } } })).session
              : await api.post<Session>(`/workspaces/${launchWs}/sessions`, { kind: 'agent', provider, title, cwd: dir || null, meta })
            : firstMsg
              ? await ws.openSessionWithPrompt({ provider, title, cwd: dir || null, prompt: firstMsg, meta }, opts)
              : await ws.createSessionQuiet({ kind: 'agent', provider, title, cwd: dir || null, meta }, opts);
      if (firstMsg && !req.runtime && !req.council) transcript.recordOptimisticPrompt(created.id, firstMsg);
      started(launchWs, launchScratch, dir);
      if (openInBeside && threads.paneIds.length > 0 && !req.council) threads.openBeside(created.id);
      else if (!req.council) threads.selectThread(created.id);
      if (draftMoved && !req.raw) saveTransientComposerDraft(submittedDraftKey, '', text);
      return true;
    } catch (e) {
      toastError('Couldn’t start thread', e);
      return keep();
    }
  }

  /** A thread or flow started from `dir`: the seeded folder is used up and the project remembered. */
  function started(launchWs: string, launchScratch: boolean, dir: string): void {
    if (!threads.draftWorkspaceId || threads.draftWorkspaceId === launchWs) {
      threads.draftCwd = null;
      threads.draftWorkspaceId = null;
    }
    if (!launchScratch) threads.rememberProject(dir || null);
    threadsChrome.rememberProject(launchWs, dir || null);
  }

  /** `launch`, with the flow strip's Launch showing it busy meanwhile. */
  async function send(req: StartLaunch): Promise<boolean> {
    launching = true;
    try {
      return await launch(req);
    } finally {
      launching = false;
    }
  }

  /** Back to the thread the stage opened over, on its own route: a phone
   *  came here from the bare list (`#/threads`), so only leaving draft mode
   *  would land on the list, not the thread. */
  function backToThread(): void {
    const id = threads.focusedSessionId;
    if (id && threads.paneIds.includes(id)) threads.focusPane(id);
    else threads.newDraftMode = false;
  }

  function escape(): boolean {
    if (threads.paneIds.length === 0) return false;
    backToThread();
    return true;
  }
</script>

<div class="nt-stage" data-testid="new-thread-stage">
  {#if threads.paneIds.length > 0}
    <button
      type="button"
      class="btn small ghost nt-back"
      title="Return to your open thread (Esc)"
      data-testid="new-thread-back"
      onclick={backToThread}
    >
      <Icon name="chevronLeft" size={13} />Back to thread
    </button>
  {/if}
  <div class="nt-inner">
    <h1 class="nt-title">
      {#if projectName}
        What should we build in <button
          bind:this={projectEl}
          type="button"
          class="nt-project"
          aria-haspopup="menu"
          title="Switch folder or workspace ({cleanCwd})"
          data-testid="new-thread-project"
          onclick={() => projectEl && openProjectMenu(projectEl)}><span class="nt-project-name">{projectName}</span><Icon name="chevronDown" size={14} /></button>?
      {:else}
        What should we work on?
      {/if}
    </h1>

    <RuntimeStartComposer
      bind:this={composer}
      cwd={cleanCwd}
      pickerStart={homePath}
      draftKey={stageDraftKey}
      targetLabel={resolvedTargetLabel}
      targetTitle={resolvedTargetTitle}
      ontargetclick={openProjectMenu}
      hideCalmAccess
      rememberScope="threads:{targetWs}"
      error={cwdError}
      {accessMode}
      onaccess={(m) => (pickedAccess = m)}
      onlaunch={send}
      onescape={escape}
      prefill={threads.draftText}
      onprefilled={() => (threads.draftText = null)}
      onpromptchange={(t) => (liveDraft = t)}
      {flowSlash}
      flowActive={flowSelected}
    >
      {#snippet below(m)}
        <NewThreadMetaRow
          {repo}
          {cleanCwd}
          {onWorktree}
          {folderName}
          {isHome}
          {threadsHere}
          {openInBeside}
          {branch}
          modeSupported={m.modeSupported}
          planSupported={m.planSupported}
          interactionMode={m.interactionMode}
          onPickWorktree={pickWorktree}
          newWorktree={newWt ? { base: newWt.base, branch: wtPreviewBranch } : null}
          onNewWorktree={(base) => repo && chooseNewWorktree(repo, base)}
          onNameBranch={() => void nameBranch()}
          onOpenProjectMenu={openProjectMenu}
          onToggleBeside={() => (openInBeside = !openInBeside)}
          onOpenModeMenu={(anchor) => m.openModeMenu(anchor)}
          onTogglePlan={() => m.setMode(m.interactionMode === 'plan' ? 'full' : 'plan')}
        />
        {#if caution && m.accessShown}
          <p class="nt-note" data-testid="new-thread-access-caution">{caution}</p>
        {/if}
        {#if wtProgress}
          <p class="nt-note nt-progress" use:announceShown={wtProgress.split(' · ')[0]} data-testid="new-thread-worktree-progress"><span class="spinner" aria-hidden="true"></span><span class="ellipsis" dir="auto" title={wtProgress}>{wtProgress}</span></p>
        {:else if wtError}
          <div data-testid="new-thread-worktree-failed">
            <LoadState what="the worktree" errorTitle={pendingSetup ? 'The worktree’s setup failed — your message is still here' : 'Couldn’t create the worktree — your message is still here'} variant="compact" error={wtError} empty onretry={() => void composer?.retry()} />
            {#if pendingSetup}<button type="button" class="btn small ghost" data-testid="new-thread-skip-setup" onclick={() => { pendingSetup!.skip = true; void composer?.retry(); }}>Start without setup</button>{/if}
          </div>
        {/if}
        {#if busyHere.length > 0 && !newWt}
          <p class="nt-note" data-testid="new-thread-same-checkout">
            {busyHere.length === 1 ? 'Another thread is' : `${busyHere.length} threads are`} working in this {repo ? 'checkout' : 'folder'}{#if repo}{' · '}<button type="button" class="nt-link" onclick={() => { const r = repo; if (r) void worktreeBase(r).then((b) => chooseNewWorktree(r, b)); }}>Use a new worktree</button>{/if}
          </p>
        {/if}
      {/snippet}
    </RuntimeStartComposer>
    <LazyMount
      lazy={FlowBar}
      what="flow presets"
      quiet
      props={{ draft: liveDraft, workspaceId: targetWs, draftKey: stageDraftKey, launching, onready: (h: FlowBarHandle | null) => (flowBar = h), onslash: (c: ComposerSlashCommand[]) => (flowSlash = c), onsubmit: () => composer?.retry(), onselected: (active: boolean) => (flowSelected = active) }}
    />
    {#if !liveDraft.trim() && !flowSelected}
      <div class="nt-starters" data-testid="new-thread-starters">
        {#each PROMPT_TEMPLATES as tpl (tpl.label)}
          <button type="button" class="nt-chip" onclick={() => composer?.setDraft(tpl.text)}>
            <Icon name="sparkle" size={12} />{tpl.label}
          </button>
        {/each}
        {#each recentProjectChips as proj (proj.path)}
          <button type="button" class="nt-chip nt-chip-proj" title="Switch folder to {proj.path}" onclick={() => setCwd(proj.path)}>
            <Icon name="folder" size={12} /><span class="ellipsis">{proj.label}</span>
          </button>
        {/each}
      </div>
    {/if}
  </div>
</div>

{#if folderPicker}
  <LazyMount lazy={FolderPickerModal} what="the folder picker" quiet onerror={() => (folderPicker = false)}
    props={{
      title: 'Choose project folder', start: cleanCwd || homePath || '',
      onpick: (picked: string) => { setCwd(picked); folderPicker = false; },
      onclose: () => (folderPicker = false),
    }} />
{/if}

<style>
  .nt-stage {
    position: relative;
    flex: 1;
    min-inline-size: 0;
    min-block-size: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 24px 16px;
    background: var(--bg);
  }
  .nt-back {
    position: absolute;
    inset-block-start: 12px;
    inset-inline-start: 12px;
  }
  .nt-starters {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 6px;
  }
  .nt-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-inline-size: 200px;
    block-size: 26px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .nt-chip:hover {
    background: var(--hover);
    color: var(--text);
    border-color: var(--border-strong);
  }
  .nt-chip-proj {
    border-style: dashed;
  }
  .nt-inner {
    inline-size: 100%;
    max-inline-size: var(--read-col);
    margin-block: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .nt-title {
    margin-block: 0 6px;
    overflow-wrap: anywhere;
    font-size: var(--fs-hero);
    font-weight: 400;
    letter-spacing: -0.01em;
    line-height: 1.25;
    color: var(--text);
    text-align: center;
  }
  .nt-project {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    vertical-align: baseline;
    max-inline-size: 100%;
    padding-block: 1px;
    padding-inline: 8px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-weight: 500;
    line-height: 1.2;
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, border-color var(--dur-fast) ease-out;
  }
  .nt-project:hover {
    background: var(--hover);
    border-color: var(--border-strong);
  }
  .nt-project :global(svg) {
    color: var(--text-dim);
  }
  .nt-project:hover :global(svg) {
    color: var(--text);
  }
  .nt-project-name {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .nt-note {
    margin: -8px 0 0;
    padding-inline: 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .nt-progress {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .nt-link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .nt-link:hover {
    text-decoration: underline;
  }
  @media (max-width: 640px), (max-height: 540px) {
    .nt-stage {
      padding: 12px;
    }
    .nt-back {
      /* Stay a containing block (`relative`, never `static`): app.css grows
         `.btn.small::after` with `position: absolute; inset: -6px` on coarse
         pointers, which otherwise escapes to `.nt-stage` and covers the stage. */
      position: relative;
      inset: auto;
      align-self: flex-start;
      margin-block-end: 8px;
    }
    .nt-inner {
      margin-block: 0;
      gap: 10px;
    }
    .nt-title {
      font-size: var(--fs-xl);
      text-align: start;
      margin-block: 0 2px;
    }
    .nt-starters {
      justify-content: flex-start;
    }
  }
</style>
