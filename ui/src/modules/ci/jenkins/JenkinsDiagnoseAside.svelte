<script lang="ts">
  // "Diagnose with an agent" on a failed Jenkins build (design §4 layer 4 +
  // OT-25.26): loads the bounded, redacted diagnosis context from
  // `GET /jenkins/controllers/{id}/diagnose`, pins the Jenkinsfile at the exact
  // build revision from a registered local clone, and hosts `CiInvestigationPane`
  // (read-only first, then approval-gated isolated reproduction + unpublished
  // draft fix).
  import { onDestroy, untrack } from 'svelte';
  import { api, isAbortError } from '../../../lib/api/client';
  import { gitApi } from '../../../lib/api/git';
  import type { JenkinsController, Repo } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { diagnosePrompt, jobLabel, normalizeRemote, type DiagnoseFile } from '../../../lib/jenkins/replayModel';
  import CiInvestigationPane from '../CiInvestigationPane.svelte';
  import {
    packetFromJenkins,
    type CiEvidencePacket,
    type JenkinsDiagnoseContextExt,
  } from '../investigationModel';

  interface Props {
    controller: JenkinsController;
    job: string;
    number: number;
    onclose: () => void;
  }
  let { controller, job, number, onclose }: Props = $props();

  let packet = $state.raw<Readonly<CiEvidencePacket> | null>(null);
  let prompt = $state<string | null>(null);
  let repo = $state.raw<Repo | null>(null);
  let file = $state.raw<DiagnoseFile | null>(null);
  let redacted = $state(0);
  let loading = $state(false);
  let error = $state('');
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
    loading = true;
    error = '';
    prompt = null;
    packet = null;
    try {
      if (!ws.currentId) throw new Error('Pick a workspace first — the diagnosis thread belongs to one.');
      const url = `/jenkins/controllers/${encodeURIComponent(controller.id)}/diagnose?job=${encodeURIComponent(job)}&number=${encodeURIComponent(String(number))}`;
      const ctx = await api.get<JenkinsDiagnoseContextExt>(url, ac.signal);
      if (ac.signal.aborted || seq !== loadSeq) return;
      redacted = ctx.redacted;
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
      packet = packetFromJenkins(ctx, controller.name, file);
      const base = diagnosePrompt(ctx, controller.name, file);
      prompt = `${base}\n\nEvidence packet digest: ${packet.packetDigest} (read-only until explicit approval; never push or publish a PR).`;
    } catch (e) {
      if (ac.signal.aborted || seq !== loadSeq || isAbortError(e)) return;
      error = loadErrorText(e);
    } finally {
      if (loadAbort === ac) loadAbort = null;
      if (seq === loadSeq) loading = false;
    }
  }

  $effect(() => {
    void job;
    void number;
    void ws.currentId;
    untrack(() => void load());
  });

  const consentCopy = $derived(
    `The agent gets the failing stage’s log (its last 400 lines), the stage list, failed tests, the build’s parameters, causes and commit${file ? `, and ${file.path} at the build’s commit from ${repo?.name}` : ''}. Otto redacts secrets in the build’s part${redacted ? ` (${plural(redacted, 'secret')} redacted)` : ''}${file ? `; ${file.path} is sent as committed` : ''}. It starts read-only, answers with a draft for you to review, gets no Jenkins credential, and never pushes or publishes a PR.`,
  );

  const missingFileHint = $derived(
    !file
      ? repo
        ? `Otto found no Jenkinsfile at the root of ${repo.name} at the build’s commit (fetch it?), so it is not included.`
        : 'No local clone of this job’s repository is registered in Otto, so the Jenkinsfile is not included. Add the repository in Git to include it.'
      : undefined,
  );
</script>

<CiInvestigationPane
  {packet}
  {loading}
  loadWhat="the build’s log and stages"
  {error}
  onretry={() => void load()}
  title="Diagnose {jobLabel(job)} #{number}"
  paneLegacyKey="otto.pane.jenkins.diagnose.w"
  testidPrefix="jk-diagnose"
  {workspaceId}
  {repo}
  {missingFileHint}
  threadTitle="Diagnose {job} #{number}"
  startButtonLabel="Start the diagnosis"
  initialPrompt={prompt}
  {consentCopy}
  ideFooterHint={repo
    ? `The proposed Jenkinsfile opens as an unpublished diff to apply in ${repo.name}; then “Try on controller (Replay)…”.`
    : 'Register the repository in Git to open the proposed change in the IDE.'}
  {onclose}
/>
