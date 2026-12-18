<script lang="ts">
  // "Diagnose with an agent" on a failed build (design §4 layer 4): the
  // console's Detail pane with the embedded Threads composer — the same
  // agent-assist path as the Connections "Diagnose with an agent" and the
  // IDE agent dock (lib/runtimeThreadPort; no runner of its own). The daemon
  // bounds and redacts the context (GET …/diagnose); the Jenkinsfile at the
  // build's commit comes from a registered local clone of the job's remote.
  // The person sees the exact first message, picks the agent and starts it
  // (approval-required: every command waits for them). The answer is the
  // agent's draft in the thread; "Open in IDE" docks that thread beside the
  // repository, where its proposed Jenkinsfile is a diff to Apply — then
  // "Try on controller (Replay)…". The agent gets text, never a Jenkins
  // credential, and its own session credential cannot build or replay.
  import { onDestroy, untrack } from 'svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { loadRuntimeThreadView, openInThreads, type RuntimeEmbedDraft, type RuntimeEmbedStatus } from '../../../lib/runtimeThreadPort';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { api, isAbortError } from '../../../lib/api/client';
  import { gitApi } from '../../../lib/api/git';
  import type { JenkinsController, JenkinsDiagnoseContext, Repo, RuntimeAccessMode } from '../../../lib/api/types';
  import { openIdeThread } from '../../../lib/ideOpenThread';
  import { plural } from '../../../lib/plural';
  import { diagnosePrompt, jobLabel, normalizeRemote, type DiagnoseFile } from '../../../lib/jenkins/replayModel';

  interface Props {
    controller: JenkinsController;
    job: string;
    number: number;
    onclose: () => void;
  }
  let { controller, job, number, onclose }: Props = $props();

  const ThreadView = lazyComponent(loadRuntimeThreadView);
  let prompt = $state<string | null>(null);
  let repo = $state.raw<Repo | null>(null);
  let file = $state.raw<DiagnoseFile | null>(null);
  let redacted = $state(0);
  let error = $state('');
  let sessionId = $state<string | null>(null);
  let phase = $state<'ready' | 'running' | 'finished'>('ready');
  let maximized = $state(false);
  let sawWork = false;
  const workspaceId = $derived(ws.currentId ?? '');

  let loadAbort: AbortController | null = null;
  let loadSeq = 0;
  let reposLoadedOnce = false;
  onDestroy(() => {
    loadAbort?.abort();
    loadSeq++;
  });

  async function load(): Promise<void> {
    loadAbort?.abort();
    const ac = new AbortController();
    loadAbort = ac;
    const seq = ++loadSeq;
    error = '';
    prompt = null;
    try {
      if (!ws.currentId) throw new Error('Pick a workspace first — the diagnosis thread belongs to one.');
      const url = `/jenkins/controllers/${encodeURIComponent(controller.id)}/diagnose?job=${encodeURIComponent(job)}&number=${encodeURIComponent(String(number))}`;
      const ctx = await api.get<JenkinsDiagnoseContext>(url, ac.signal);
      if (ac.signal.aborted || seq !== loadSeq) return;
      redacted = ctx.redacted;
      // The Jenkinsfile at the build's commit, from a registered clone of the job's remote.
      if (!reposLoadedOnce && git.allRepos.length === 0) {
        reposLoadedOnce = true;
        await git.loadAllRepos().catch(() => {});
        if (ac.signal.aborted || seq !== loadSeq) return;
      }
      const keys = new Set(ctx.remotes.map(normalizeRemote));
      repo = git.allRepos.find((r) => r.remote_url && keys.has(normalizeRemote(r.remote_url))) ?? null;
      file = null;
      if (repo && ctx.revision) {
        const f = await gitApi.fileAtRev(repo.id, 'Jenkinsfile', ctx.revision).catch(() => null);
        if (ac.signal.aborted || seq !== loadSeq) return;
        if (f?.exists && !f.binary && f.content) file = { path: 'Jenkinsfile', text: f.content };
      }
      prompt = diagnosePrompt(ctx, controller.name, file);
    } catch (e) {
      if (ac.signal.aborted || seq !== loadSeq || isAbortError(e)) return;
      error = loadErrorText(e);
    } finally {
      if (loadAbort === ac) loadAbort = null;
    }
  }
  // A new build (or workspace) reloads; a controller switch does not: the console
  // closes this pane then, and a reload would ask the next controller first.
  $effect(() => {
    void job;
    void number;
    void ws.currentId;
    sessionId = null;
    phase = 'ready';
    untrack(() => void load());
  });

  function status(st: RuntimeEmbedStatus): void {
    if (st === 'working' || st === 'needs-you') {
      sawWork = true;
      phase = 'running';
    } else if (phase === 'running' && sawWork) phase = 'finished';
  }

  function confirmAccess(m: RuntimeAccessMode): Promise<boolean> {
    return m === 'full-access'
      ? Promise.resolve(true)
      : confirmer.ask('The agent may then change files in the repository without asking you first. It still asks before other commands.', { title: 'Let the agent change files?', confirmLabel: 'Allow edits' });
  }

  const draft = $derived.by((): RuntimeEmbedDraft | undefined => {
    if (sessionId || !prompt || !workspaceId) return undefined;
    const p = prompt;
    return {
      workspaceId,
      cwd: repo?.path ?? null,
      title: `Diagnose ${job} #${number}`,
      defaultAccess: 'approval-required',
      confirmAccess,
      suggestions: [{ label: 'Start the diagnosis', prompt: () => p }],
      placeholder: 'Or add what you know about it…',
      lead: consentLead,
      transformFirstPrompt: (text) => `${p}\n\nWhat I know: ${text}`,
      onstarted: (s) => {
        sawWork = false;
        sessionId = s.id;
        phase = 'running';
      },
    };
  });

  function openInIde(): void {
    if (repo && sessionId) openIdeThread(repo.path, sessionId);
  }
</script>

{#snippet consentLead()}
  <div class="consent" data-testid="jk-diagnose-consent">
    <p>
      The agent gets the failing stage’s log (its last 400 lines), the stage list, failed tests, the build’s parameters, causes and commit{file ? `, and ${file.path} at the build’s commit from ${repo?.name}` : ''}.
      Otto redacts secrets in the build’s part{redacted ? ` (${plural(redacted, 'secret')} redacted)` : ''}{file ? `; ${file.path} is sent as committed` : ''}.
      It answers with a draft for you to apply. It gets no Jenkins credential, and its Otto session cannot start, replay or abort builds.
    </p>
    {#if !file}
      <p class="hint" data-testid="jk-diagnose-nofile"><Icon name="info" size={12} /> {repo ? 'Otto found no Jenkinsfile at the root of ' + repo.name + ' at the build’s commit (fetch it?), so it is not included.' : 'No local clone of this job’s repository is registered in Otto, so the Jenkinsfile is not included. Add the repository in Git to include it.'}</p>
    {/if}
    <details>
      <summary>Show what the agent receives</summary>
      <pre class="mono prompt" data-testid="jk-diagnose-prompt">{prompt}</pre>
    </details>
  </div>
{/snippet}

{#snippet foot()}
  <div class="foot">
    {#if repo}
      <button type="button" class="btn small primary" onclick={openInIde} data-testid="jk-diagnose-ide"><Icon name="code" size={12} />Open in IDE</button>
      <span class="hint">The proposed Jenkinsfile opens as a diff to apply in {repo.name}; then “Try on controller (Replay)…”.</span>
    {:else}
      <span class="hint">Register the repository in Git to open the proposed change in the IDE.</span>
    {/if}
  </div>
{/snippet}

<DetailPane
  module="ci"
  legacy={{ w: 'otto.pane.jenkins.diagnose.w' }}
  pane="diagnose"
  title="Diagnose {jobLabel(job)} #{number}"
  open
  {onclose}
  {maximized}
  footer={sessionId ? foot : undefined}
  testid="jk-diagnose"
>
  {#snippet action()}
    {#if sessionId}<span class="phase {phase}">{phase === 'running' ? 'Running' : phase === 'finished' ? 'Finished' : ''}</span>{/if}
  {/snippet}
  <div class="body">
    {#if error}
      <LoadState what="the diagnosis" errorTitle="Couldn’t prepare the diagnosis" {error} empty onretry={() => void load()} variant="panel" />
    {:else if !prompt}
      <LoadState what="the build’s log and stages" loading empty variant="panel" />
    {:else if ThreadView.error}
      <LoadState what="the thread" error={ThreadView.error} empty onretry={() => ThreadView.retry()} variant="panel" />
    {:else if ThreadView.component}
      <ThreadView.component
        {sessionId}
        {workspaceId}
        {draft}
        compact
        onstatus={status}
        onmaximize={() => (maximized = !maximized)}
        ondetach={(id) => { onclose(); openInThreads(id); }}
      />
    {:else}
      <LoadState what="the thread" loading empty variant="panel" />
    {/if}
  </div>
</DetailPane>

<style>
  .consent p {
    margin: 0 0 8px;
    line-height: 1.5;
  }
  .consent summary {
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .prompt {
    margin: 6px 0 0;
    max-height: 40vh;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-xs);
    padding: 6px 8px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
  }
  .hint {
    display: flex;
    align-items: flex-start;
    gap: 4px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .body > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding-block: 6px;
    min-width: 0;
  }
  .phase {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .phase.finished {
    color: var(--success);
  }
</style>
