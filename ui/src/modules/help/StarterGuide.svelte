<script lang="ts">
  import { onDestroy } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { sidePane } from '../../lib/stores/sidePane.svelte';
  import { api } from '../../lib/api/client';
  import { gitApi } from '../../lib/api/git';
  import type { FsStat, Repo, RepoDirectory, RepoDirectoryEntry, RepoStatusResp } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { ssGet, ssRemove, ssSet } from '../../lib/storage';
  import { isEmbedded } from '../../lib/desktop';
  import { agentProviders, providerReadiness, defaultAgentProvider, isRuntimeProvider } from '../../lib/providers';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { builtinEnabled } from '../../lib/sidebar';
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import FirstGoal from '../../lib/firstRun/FirstGoal.svelte';
  import ControlHelp from '../../lib/firstRun/ControlHelp.svelte';
  import ExitCounts from '../../lib/firstRun/ExitCounts.svelte';
  import Rehearsal from '../../lib/firstRun/Rehearsal.svelte';
  import { describeStatus, duplicateRepo, goals, readDraft, SETUP_GOAL_KEY, stageStarter, takeStarter, type Goal, type StarterTarget } from '../../lib/firstRun/starter';

  // The parent keys this guide by both signed-in person and workspace.
  const owner = auth.me?.id;
  const workspace = ws.current;
  const key = 'otto.setup.request:' + owner + ':' + workspace?.id;
  const priorGoal = ssGet(SETUP_GOAL_KEY);
  const initial = readDraft(ssGet(key), priorGoal);
  let goal = $state<Goal>(initial.goal);
  let request = $state(initial.request);
  let changed = $state(!!priorGoal);
  let checked = $state.raw<RepoStatusResp | null>(null);
  let selected = $state<RepoDirectoryEntry | null>(null);
  let knownRepos = $state.raw<RepoDirectoryEntry[]>([]);
  let project = $state('');
  const cwd = $derived(knownRepos.find(r => r.id === project)?.path ?? workspace?.root_path ?? '');
  let pendingPath = $state('');
  let pending = $state(false);
  let error = $state('');
  let duplicate = $state('');
  let account = $state('');
  let signedIn = $state<boolean | null>(null);
  let preferred = $state('');
  let alive = true;
  onDestroy(() => { alive = false; });
  const active = () => alive && auth.me?.id === owner && ws.currentId === workspace?.id && router.module === 'walkthroughs';
  const editor = $derived(ws.myRole !== 'viewer');
  const canRepeat = $derived(editor && auth.can('scheduled_tasks', 'edit') && builtinEnabled('scheduled-tasks'));
  const canThread = $derived(editor && auth.can('agents', 'edit') && builtinEnabled('threads'));
  const canFlow = $derived(editor && auth.can('workflows', 'edit') && builtinEnabled('workflows'));
  const target = $derived<StarterTarget>(goal === 'repeat' ? 'scheduled-tasks' : goal === 'workflow' ? 'workflows' : 'threads');
  const installed = $derived(agentProviders().filter(p => providerReadiness(p).available && (target !== 'threads' || isRuntimeProvider(p, auth.meta))));
  const provider = $derived(installed.includes(preferred) ? preferred : installed.includes(defaultAgentProvider()) ? defaultAgentProvider() : installed[0] ?? '');
  // Local status always reads the selected checkout. Wording only changes
  // the preview, never which actions are reachable or whether a CLI runs.
  const local = $derived(goal === 'question' && auth.can('git', 'view'));
  const editedQuestion = $derived(goal === 'question' && request.trim() !== goals.question.example);
  let agentOptions = $state(false);
  let checkingRepo = $state(false);
  const allowed = $derived(target === 'threads' ? canThread : target === 'workflows' ? canFlow : canRepeat);
  const canReview = $derived(allowed && !!request.trim() && !!provider && (!account || signedIn === true));

  // Rechecking the installed tools may move the selection to another CLI.
  $effect.pre(() => {
    void provider;
    account = '';
    signedIn = null;
  });

  $effect(() => {
    if (workspace && owner) ssRemove(SETUP_GOAL_KEY);
    if (owner && workspace && changed) ssSet(key, JSON.stringify({ goal, request }));
  });

  function choose(next: Goal | '', carry = false) {
    if (pending || !next || next === goal) return;
    if (!carry && (!request || request === goals[goal].example)) request = goals[next].example;
    agentOptions = false;
    if (!workspace) ssSet(SETUP_GOAL_KEY, next);
    goal = next;
    changed = true;
    error = '';
    account = '';
    signedIn = null;
  }
  async function checkRepo(register = false) {
    if (pending || !workspace || !auth.can('git', 'view')) return;
    pending = true;
    checkingRepo = true;
    error = duplicate = '';
    checked = null;
    try {
      if (!selected) {
        const directory = await api.get<RepoDirectory>('/git/repos/directory?prefer_workspace_id=' + encodeURIComponent(workspace.id));
        if (!active()) return;
        knownRepos = directory.repos.filter(r => r.workspace_id === workspace.id && r.path !== workspace.root_path);
        if (project && !knownRepos.some(r => r.id === project)) {
          error = 'The selected repository is no longer available. Choose the workspace folder or another repository.';
          return;
        }
        const registered = duplicateRepo(cwd, directory.repos);
        if (!registered && !auth.can('agents', 'edit')) {
          error = 'This folder is not registered. Ask a workspace editor to add it in Git.';
          return;
        }
        const root = registered ? { path: registered.path, is_git_repo: true }
          : await api.get<FsStat>('/fs/stat?path=' + encodeURIComponent(cwd));
        if (!active()) return;
        if (!root.is_git_repo) {
          error = knownRepos.length ? 'Choose a registered project above and check again.' : 'This workspace folder is not a Git checkout. Use Git to add a repository or choose its workspace.';
          return;
        }
        const localRepo = duplicateRepo(root.path, directory.repos.filter(r => r.workspace_id === workspace.id));
        const existing = localRepo ?? duplicateRepo(root.path, directory.repos);
        if (existing) {
          duplicate = 'Already added in ' + existing.workspace_name + '.';
          if (!localRepo) {
            error = 'Switch to that workspace to use the existing checkout.';
            return;
          }
          selected = existing;
        } else if (register && root.path === pendingPath && editor && auth.can('git', 'edit')) {
          const repo = await api.post<Repo>('/workspaces/' + encodeURIComponent(workspace.id) + '/repos/detect', { path: root.path });
          if (!active()) return;
          selected = { ...repo, workspace_name: workspace.name, current: true };
        } else {
          pendingPath = root.path;
          announce('Register this local repository to read its status.');
          return;
        }
      }
      pendingPath = '';
      const result = await gitApi.status(selected.id, { fresh: true });
      if (!active()) return;
      if (result.status_error) error = 'Git couldn’t read this checkout. Check that it still exists and try again.';
      else {
        checked = result;
        announce(describeStatus(result));
      }
    } catch (e) {
      if (active()) error = loadErrorText(e);
    } finally {
      pending = false;
    }
  }

  async function openDraft() {
    if (!workspace || !owner || !canReview || pending) return;
    checkingRepo = false;
    if ((sidePane.key === target && sidePane.active) || isEmbedded) {
      error = 'Open Getting started in the main pane and close the destination side pane to transfer this draft.';
      return;
    }
    const currentTarget = target;
    pending = true;
    error = '';
    changed = true;
    stageStarter({
      target, user: owner, workspace: workspace.id, cwd,
      provider, account, prompt: request.trim(),
    });
    try {
      if (!await router.goChecked(currentTarget)) takeStarter(currentTarget, owner, workspace.id);
    } finally {
      pending = false;
    }
  }

  async function recheck() {
    checkingRepo = false;
    pending = true;
    error = '';
    if (!await auth.refreshMeta()) error = 'Couldn’t reach the background service. Check your connection and retry.';
    pending = false;
  }
</script>

<div class="starter">
  <FirstGoal {goal} onchange={choose} localCheck={local} customQuestion={!local || (editedQuestion && canThread)} />
  {#if !workspace}
    <p>Choose a workspace or create one for your project. You can practice below without one.</p>
    <button class="btn small" onclick={() => (ui.newWorkspaceOpen = 'continue-setup')}>New workspace…</button>
  {:else}
    <p class="where">{workspace.name} · {workspace.my_role} · <bdi dir="ltr">{cwd}</bdi></p>
    {#if knownRepos.length && goal !== 'workflow'}
      <label for="starter-project">Project</label>
      <select class="input" id="starter-project" disabled={pending} value={project} onchange={e => {
        project = e.currentTarget.value;
        selected = null;
        checked = null;
        duplicate = pendingPath = error = '';
      }}>
        <option value="">Workspace folder</option>
        {#each knownRepos as repo (repo.id)}<option value={repo.id}>{repo.name} · {repo.path}</option>{/each}
      </select>
    {/if}
    <label for="starter-prompt">Request</label>
    <textarea class="input" dir="auto" id="starter-prompt" rows="3" bind:value={request} disabled={pending}
      oninput={() => { changed = true; error = ''; }}></textarea>
    <div class="line">
      <span>Edits stay in this tab for this workspace.</span>
      {#if request !== goals[goal].example}
        <button class="btn small ghost" disabled={pending} onclick={() => { request = goals[goal].example; changed = true; }}>Use example</button>
      {/if}
      <button class="btn small ghost" disabled={pending} onclick={() => { changed = false; request = ''; ssRemove(key); document.getElementById('starter-prompt')?.focus(); }}>Clear draft</button>
    </div>
    {#if local}
      <p><strong>Local Git · read-only</strong> shows changed files and branch tracking. It never sends your request to an agent.</p>
      <button id="check-repo" class="btn small" class:primary={!checked && !pendingPath && !agentOptions} disabled={pending} onclick={() => checkRepo()}>{pending && checkingRepo ? 'Checking…' : checked ? 'Refresh answer' : 'Check local changes'}</button>
      {#if duplicate}<p>{duplicate}</p>{/if}
      {#if pendingPath && !selected}
        <p>This adds the checkout to the workspace repository list, visible to members with access. No clone or push.</p>
        {#if editor && auth.can('git', 'edit')}
          <button class="btn small" class:primary={!agentOptions} disabled={pending} onclick={() => checkRepo(true)}>Add repository and check</button>
        {:else}
          <p>Ask a Git editor to register this folder.</p>
        {/if}
      {/if}
      {#if checked}
        <div class="answer">
          <strong>Git status</strong>
          <p dir="auto">{describeStatus(checked)}</p>
          {#if checked.changes.length}
            <details><summary>Inspect files</summary>
              <ul>{#each checked.changes as file, i (i)}<li><bdi dir="ltr">{file.path}</bdi> · {file.kind}{file.staged ? ' · staged' : ''}{file.unstaged ? ' · unstaged' : ''}</li>{/each}</ul>
            </details>
          {/if}
        </div>
        {#if canRepeat}
          <button class="btn small" disabled={pending || !request.trim()} onclick={() => choose('repeat', true)}>Schedule this request…</button>
        {/if}
      {/if}
      {#if canThread}
        <button class="btn small ghost" disabled={pending} aria-expanded={agentOptions}
          onclick={() => { agentOptions = !agentOptions; if (!checkingRepo) error = ''; }}>
          {agentOptions ? 'Hide agent options' : 'Ask an agent instead…'}
        </button>
      {/if}
    {/if}
    {#if !local && !allowed}
      <p>You need editor access to this workspace and the selected feature. Choose another task or try the sample.</p>
    {:else if allowed && (!local || agentOptions)}
      {#if goal === 'question'}
        <p>Open a Threads draft for a tailored answer. An agent can request changes. Review permissions before sending.</p>
      {:else if goal === 'repeat'}
        <p>Use a schedule for one prompt at fixed times. Use a workflow if another step must check the result. The draft starts paused and uses the provider’s default login.</p>
      {/if}
      {#if installed.length}
        <label for="starter-provider">Agent</label>
        <select id="starter-provider" class="input" value={provider} onchange={e => (preferred = e.currentTarget.value)}>
          {#each installed as name (name)}<option value={name}>{name}</option>{/each}
        </select>
        {#if !providerReadiness(provider).checked}<p>{providerReadiness(provider).message}</p>{/if}
        {#if target === 'threads'}
          {#if provider === 'codex' || provider === 'claude'}
            {#key provider}
              <AccountPicker inlineLogin {provider} value={account} workspaceId={workspace.id}
                onchange={v => { account = v; signedIn = null; }}
                onchecked={(id, ok) => { if (account === id) signedIn = ok; }} />
            {/key}
            {#if account && !signedIn}
              <p>Finish signing in here, then choose Check sign-in. Your request stays above.</p>
            {/if}
          {/if}
          <p>This draft uses the selected agent and login. Check the folder and Supervised access before sending.</p>
        {/if}
      {:else}
        <p>No compatible coding agent is available. Install a CLI on the Mac running Otto and sign in there. Return here and recheck.</p>
      {/if}
      <div class="line">
        <button class="btn small primary" disabled={!canReview || pending} onclick={openDraft}>
          {target === 'threads' ? 'Open thread draft' : target === 'workflows' ? 'Review goal in Workflows' : 'Review schedule'}
        </button>
        <button class="btn small ghost" disabled={pending} onclick={recheck}>Recheck tools</button>
        <button class="btn small ghost" onclick={() => router.go('settings/agent-accounts')}>Agent accounts…</button>
      </div>
    {/if}
    {#if error}
      <p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>
      <ControlHelp label={checkingRepo ? 'the checkout' : 'the request'} control={checkingRepo ? 'check-repo' : 'starter-prompt'} text={checkingRepo ? 'The project folder must contain a Git checkout. In Git, use Add repository → Local folder. Return and check again.' : 'Check the selected workspace, provider account and access, then reopen the draft.'} />
      {#if checkingRepo && local}<button class="btn small" onclick={() => router.go('git')}>Open Git</button>{/if}
    {/if}
  {/if}
  <details>
    <summary>Schedule or workflow?</summary>
    <p>Choose a schedule for one prompt on a timer, such as a daily change summary. Use a workflow when another step has to verify the result or make a decision.</p>
    {#if canRepeat}<button class="btn small" disabled={pending} onclick={() => choose('repeat')}>Prepare a schedule</button>{/if}
    {#if canFlow}<button class="btn small" disabled={pending} onclick={() => choose('workflow')}>Prepare a workflow</button>{/if}
  </details>
  <details>
    <summary>Thread or terminal?</summary>
    <p>For “Which files changed?”, a thread gives you an agent’s explanation with inline approvals. In a shell session, run <code>git status --short</code> to read the list directly.</p>
    {#if canThread}<button class="btn small" onclick={() => router.go('threads')}>Open Threads</button>{/if}
    {#if auth.can('agents', 'view') && builtinEnabled('agents')}<button class="btn small" onclick={() => router.go('agents')}>Open Agents</button>{/if}
  </details>
  <details>
    <summary>Practice approvals, stopping and undo</summary>
    <Rehearsal />
  </details>
  <ExitCounts />
</div>

<style>
  .starter { margin-block: 16px; padding: 14px; border: 1px solid var(--border); border-radius: var(--radius-m); font-size: var(--fs-s); line-height: 1.5; overflow-wrap: anywhere; }
  .starter :is(select, textarea) { display: block; width: 100%; min-width: 0; margin-block: 6px; }
  .starter textarea { resize: vertical; }
  p { margin-block: 8px; }
  .where, .line span { color: var(--text-dim); }
  .line { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; }
  .error { color: var(--danger); }
  .answer { margin-block: 10px; padding-inline-start: 12px; border-inline-start: 2px solid var(--border); }
  .answer p { white-space: pre-line; }
  details { margin-block: 12px; }
  summary { cursor: pointer; }
  ul { max-height: 180px; overflow: auto; padding-inline-start: 20px; }
</style>
