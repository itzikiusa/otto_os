<script lang="ts">
  // Evidence-backed investigation aside for a failed GitHub Actions job
  // (OT-25.26). Fetches the bounded, redacted evidence packet from
  // `GET /gha/connections/{id}/diagnose`, resolves the registered local clone
  // matching `repo`, and hosts `CiInvestigationPane` (read-only pinned to exact
  // `head_sha`, then approval-gated isolated repro + unpublished draft fix).
  import { onDestroy, untrack } from 'svelte';
  import { api, isAbortError } from '../../../lib/api/client';
  import { gitApi } from '../../../lib/api/git';
  import type { GhaConnection, Repo } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { normalizeRemote, type DiagnoseFile } from '../../../lib/jenkins/replayModel';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import CiInvestigationPane from '../CiInvestigationPane.svelte';
  import {
    packetFromGha,
    type CiEvidencePacket,
    type GhaDiagnoseContext,
  } from '../investigationModel';

  interface Props {
    conn: GhaConnection;
    repo: string;
    runId: number;
    runNumber: number;
    attempt: number;
    jobId: number;
    jobName: string;
    onclose: () => void;
  }

  let { conn, repo: repoSlug, runId, runNumber, attempt, jobId, jobName, onclose }: Props = $props();

  let packet = $state.raw<Readonly<CiEvidencePacket> | null>(null);
  let localRepo = $state.raw<Repo | null>(null);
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
    packet = null;
    try {
      if (!ws.currentId) {
        throw new Error('Pick a workspace first — the investigation thread belongs to one.');
      }
      const q = new URLSearchParams({
        repo: repoSlug,
        run_id: String(runId),
        job_id: String(jobId),
        attempt: String(attempt),
      }).toString();
      const url = `/gha/connections/${encodeURIComponent(conn.id)}/diagnose?${q}`;
      const ctx = await api.get<GhaDiagnoseContext>(url, ac.signal);
      if (ac.signal.aborted || seq !== loadSeq) return;

      if (!reposLoadedOnce && git.allRepos.length === 0) {
        reposLoadedOnce = true;
        await git.loadAllRepos().catch(() => {});
        if (ac.signal.aborted || seq !== loadSeq) return;
      }

      const remoteKey = normalizeRemote(ctx.remote || `https://github.com/${ctx.repo}`);
      localRepo =
        git.allRepos.find((r) => r.remote_url && normalizeRemote(r.remote_url) === remoteKey) ??
        null;

      let localWorkflow: DiagnoseFile | null = null;
      if (!ctx.workflow_excerpt && localRepo && ctx.workflow_path && ctx.head_sha) {
        const f = await gitApi.fileAtRev(localRepo.id, ctx.workflow_path, ctx.head_sha).catch(() => null);
        if (ac.signal.aborted || seq !== loadSeq) return;
        if (f?.exists && !f.binary && f.content) {
          localWorkflow = { path: ctx.workflow_path, text: f.content };
        }
      }

      packet = packetFromGha(ctx, conn.name, { localWorkflow });
    } catch (e) {
      if (ac.signal.aborted || seq !== loadSeq || isAbortError(e)) return;
      error = loadErrorText(e);
    } finally {
      if (loadAbort === ac) loadAbort = null;
      if (seq === loadSeq) loading = false;
    }
  }

  $effect(() => {
    void conn.id;
    void repoSlug;
    void runId;
    void attempt;
    void jobId;
    void ws.currentId;
    untrack(() => void load());
  });

  const missingFileHint = $derived.by(() => {
    if (!packet) return undefined;
    if (!localRepo) {
      return 'No local clone of this repository is registered in Otto. Register it in Git to enable isolated worktree reproduction and IDE diff review.';
    }
    if (!packet.workflowFileIncluded && packet.workflowPath) {
      return `Otto couldn’t read ${packet.workflowPath} at ${packet.revision?.slice(0, 12) ?? 'this commit'}, so it is omitted.`;
    }
    return undefined;
  });
</script>

<CiInvestigationPane
  {packet}
  {loading}
  loadWhat="the job’s log, annotations and workflow"
  {error}
  onretry={() => void load()}
  title="Investigate {jobName} #{runNumber}"
  paneLegacyKey="otto.pane.gha.diagnose.w"
  testidPrefix="gha-diagnose"
  {workspaceId}
  repo={localRepo}
  {missingFileHint}
  threadTitle="Investigate {repoSlug} #{runNumber} · {jobName}"
  ideFooterHint={localRepo ? `Open the unpublished draft thread beside ${localRepo.name} in the IDE.` : undefined}
  {onclose}
/>
