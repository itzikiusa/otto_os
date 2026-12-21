<script lang="ts">
  import type { GhaRunAnalysisResp } from '../ciAnalysisModel';
  // A GitHub Actions run (the Jenkins build page's layout, DESIGN §3): the
  // facts row (status, the run picker, the attempt picker, workflow, event,
  // branch @ commit, who, duration; on a phone it folds to status and
  // number), the approval banner for deployments waiting for a review, the
  // jobs graph (GhaJobGraph), then Log · Summary · Artefacts · Changes ·
  // History. The Log tab is the Jenkins page's structured log view
  // (../jenkins/BuildLog.svelte) on the picked job's log; GitHub serves a
  // job's log only once that job has finished, and the page says so.
  import { onDestroy, untrack, type Snippet } from 'svelte';
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { now, rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { api, isAbortError } from '../../../lib/api/client';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaArtifact, GhaConnection, GhaJob, GhaRunSummary, GhaRunView, GhaStep } from '../../../lib/api/types';
  import BuildLog from '../jenkins/BuildLog.svelte';
  import InputBanner from '../jenkins/input/InputBanner.svelte';
  import { logApiAt } from '../jenkins/log/logApi';
  import { attemptLogViewKey } from '../jenkins/log/logViewState.svelte';
  import { durationText } from '../jenkins/jenkinsModel';
  import CiFailureTriageCard from '../CiFailureTriageCard.svelte';
  import CiRunInsightsCard from '../CiRunInsightsCard.svelte';
  import {
    isolateGhaRunFailures,
    type RunRerunAdvisory,
  } from '../ciAnalysisModel';
  import type { AttemptRevisionBinding } from '../p5InsightsModel';
  import { ciInvestigationTracker } from '../investigationTracker.svelte';
  import { ghaStatus, refText, runMs } from './ghaModel';
  import {
    deriveGhaRunStaticInsights,
    deriveGhaRunTimedInsights,
    searchGhaRunLogsAcrossAttempts,
    type ArtifactProvenanceEntry,
    type RunAnnotationEntry,
  } from './ghaRunPageHelpers';
  import type { GhaHistoryFilter, GhaTab } from './ghaViewState';
  import GhaJobGraph from './GhaJobGraph.svelte';

  const Reads = lazyComponent(() => import('./GhaReads.svelte'));
  const History = lazyComponent(() => import('./GhaHistory.svelte'));

  interface Props {
    conn: GhaConnection;
    view: GhaRunView;
    /** The workflow's newest runs (the run picker). */
    runs: GhaRunSummary[];
    /** The job whose log is shown. */
    job: GhaJob | undefined;
    open: ReadonlySet<string>;
    tab: GhaTab;
    tabScroll: Partial<Record<GhaTab, number>>;
    history: GhaHistoryFilter;
    /** A refresh failed while the run is shown. */
    error: string;
    phoneAction?: Snippet;
    onpickrun: (id: number) => void;
    onattempt: (n: number) => void;
    onjob: (id: number) => void;
    ontoggle: (key: string) => void;
    ontab: (t: GhaTab) => void;
    onscroll: (t: GhaTab, top: number) => void;
    onhistory: (f: GhaHistoryFilter) => void;
    onreview: (environmentId?: number) => void;
    onretry: () => void;
    /** Open an evidence-backed read-only investigation on a failed job (OT-25.26). */
    oninvestigate?: (job: GhaJob) => void;
    /** Scoped rerun of one confirmed intermittent flaky job (OT-25.02). */
    onscopedrerun?: (job: GhaJob) => void;
    /** Report the latest rerun advisory up to the console's Re-run action (OT-25.02). */
    onadvisory?: (advisory: RunRerunAdvisory | null) => void;
  }
  let { conn, view, runs, job, open, tab, tabScroll, history, error, phoneAction, onpickrun, onattempt, onjob, ontoggle, ontab, onscroll, onhistory, onreview, onretry, oninvestigate, onscopedrerun, onadvisory }: Props = $props();

  const run = $derived(view.run);
  const attempt = $derived(view.jobs[0]?.run_attempt ?? run.run_attempt);
  const st = $derived(ghaStatus(run));
  const localIsolation = $derived(isolateGhaRunFailures(view.graph, view.jobs));
  let serverAnalysis = $state.raw<GhaRunAnalysisResp | null>(null);
  let runArtifacts = $state.raw<GhaArtifact[]>([]);
  let runAnnotations = $state.raw<RunAnnotationEntry[]>([]);
  let artifactProvenanceById = $state.raw<ReadonlyMap<string, ArtifactProvenanceEntry>>(new Map());
  let analysisAbort: AbortController | null = null;
  let analysisSeq = 0;
  onDestroy(() => {
    analysisAbort?.abort();
    analysisSeq++;
  });
  // Always load `/run/analysis?include_insights=true` for the selected run & attempt so
  // workflow conditions, pipeline diff, reusable inputs, matrix, job environments,
  // runner-image flakes, parameter diff, and PR-blocking checks are populated from real data.
  const analysisKey = $derived(`${conn.id}|${run.repo}|${run.id}|${attempt}|${run.status}`);
  $effect(() => {
    const k = analysisKey;
    untrack(() => {
      analysisAbort?.abort();
      serverAnalysis = null;
      runArtifacts = [];
      runAnnotations = [];
      artifactProvenanceById = new Map();
      onadvisory?.(null);
      if (!k) return;
      const ac = new AbortController();
      analysisAbort = ac;
      const seq = ++analysisSeq;
      const qs = new URLSearchParams({
        repo: run.repo,
        run_id: String(run.id),
        attempt: String(attempt),
        include_insights: 'true',
      }).toString();
      void api
        .get<GhaRunAnalysisResp>(`/gha/connections/${encodeURIComponent(conn.id)}/run/analysis?${qs}`, ac.signal)
        .then((res) => {
          if (ac.signal.aborted || seq !== analysisSeq) return;
          serverAnalysis = res;
          if (res.failure_isolation.actionable_count > 0) onadvisory?.(res.rerun_advisory);
        })
        .catch((e) => {
          if (isAbortError(e) || seq !== analysisSeq) return;
        });

      // Load actual artifacts, provenance, & check-run annotations for completed runs to feed OT-25.06 & OT-25.20.
      if (run.status === 'completed') {
        const provQs = new URLSearchParams({
          repo: run.repo,
          run_id: String(run.id),
          attempt: String(attempt),
        }).toString();
        void Promise.all([
          ghaApi.artifacts(conn.id, run.repo, run.id).catch(() => null),
          ghaApi.annotations(conn.id, run.repo, run.id, attempt).catch(() => null),
          api
            .get<{ artifacts: { artifact_id?: string; run_attempt?: number; source_commit_sha?: string }[] }>(
              `/gha/connections/${encodeURIComponent(conn.id)}/run/provenance?${provQs}`,
              ac.signal,
            )
            .catch(() => null),
        ]).then(([artsRes, notesRes, provRes]) => {
          if (ac.signal.aborted || seq !== analysisSeq) return;
          if (artsRes) runArtifacts = artsRes.artifacts;
          if (notesRes) {
            runAnnotations = notesRes.annotations.map((a) => ({
              job_id: a.job_id,
              title: a.title,
              message: a.message,
            }));
          }
          if (provRes) {
            const m = new Map<string, { run_attempt?: number; source_commit_sha?: string }>();
            for (const p of provRes.artifacts) {
              if (p.artifact_id) {
                m.set(String(p.artifact_id), {
                  run_attempt: p.run_attempt,
                  source_commit_sha: p.source_commit_sha,
                });
              }
            }
            artifactProvenanceById = m;
          }
        });
      }
    });
  });
  const serverInsights = $derived(serverAnalysis?.insights ?? null);
  const effectiveIsolation = $derived(serverAnalysis?.failure_isolation ?? localIsolation);
  const effectiveAdvisory = $derived(serverAnalysis?.rerun_advisory ?? null);
  const failedTarget = $derived(
    job && ghaStatus(job).key === 'failed'
      ? job
      : view.jobs.find((j) => ghaStatus(j).key === 'failed'),
  );
  let factsOpen = $state(false);
  const folded = $derived(viewport.isPhone && !factsOpen);
  // A step picked in the graph: the log shows it (per job: the log is keyed by job).
  let step = $state.raw<{ id: number; name: string } | null>(null);

  const tabs = $derived([
    { id: 'log' as GhaTab, label: 'Log' },
    { id: 'summary' as GhaTab, label: 'Summary' },
    { id: 'artefacts' as GhaTab, label: 'Artefacts' },
    { id: 'changes' as GhaTab, label: 'Changes' },
    { id: 'history' as GhaTab, label: 'History' },
  ]);

  const waiting = $derived(view.pending.map((p) => ({ id: String(p.environment.id), message: `Deploy to ${p.environment.name}`, production: p.production })));

  function pickRun(e: MouseEvent): void {
    const list = runs.some((r) => r.id === run.id) ? runs : [run, ...runs];
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      list.map((r) => ({ label: `#${r.run_number} · ${ghaStatus(r).label}`, hint: `${refText(r)} · ${rel(Date.parse(r.created_at), { compact: true })}`, checked: r.id === run.id, action: () => (r.id !== run.id ? onpickrun(r.id) : undefined) })),
      { filter: list.length > 8, filterPlaceholder: 'Find a run', wide: true },
    );
  }
  function pickAttempt(e: MouseEvent): void {
    const n = Array.from({ length: run.attempts }, (_, i) => run.attempts - i);
    ctxMenu.showAt(e.currentTarget as HTMLElement, n.map((a) => ({ label: `Attempt ${a}${a === run.attempts ? ' (latest)' : ''}`, checked: a === attempt, action: () => onattempt(a) })));
  }

  function pickStep(j: GhaJob, s: GhaStep): void {
    ontab('log');
    onjob(j.id);
    step = { id: s.number, name: s.name };
  }
  const p5Binding = $derived<AttemptRevisionBinding>({
    buildId: String(run.id),
    revision: run.head_sha,
    attempt,
    provider: 'github_actions',
  });

  // OT-25.19: Cross-attempt log search across attempts of the same run & exact revision,
  // preserving original job IDs and 1-based line numbers so jumping opens that exact job & line.
  let pendingAttemptJump = $state.raw<{
    attempt: number;
    jobId?: number;
    lineNumber: number;
    stageId?: number;
    blockId?: number;
    seq: number;
  } | null>(null);
  let jumpSeq = 0;

  $effect(() => {
    const jump = pendingAttemptJump;
    if (!jump || attempt !== jump.attempt) return;
    if (jump.jobId !== undefined && job?.id !== jump.jobId) {
      const targetJob = view.jobs.find((j) => j.id === jump.jobId);
      if (targetJob) {
        untrack(() => {
          ontab('log');
          step = null;
          onjob(targetJob.id);
        });
      }
    }
  });

  async function crossAttemptSearch(
    query: string,
    matchCase: boolean,
    signal: AbortSignal,
  ) {
    return searchGhaRunLogsAcrossAttempts({
      connId: conn.id,
      view,
      attempt,
      jobName: job?.name,
      query,
      matchCase,
      signal,
    });
  }

  const source = $derived(
    job && {
      key: attemptLogViewKey('github_actions', conn.id, run.repo, run.id, attempt, job.id, run.head_sha),
      api: logApiAt(ghaApi.logBase(conn.id), { job: run.repo, number: job.id }),
      stem: `${run.name}-${run.run_number}-a${attempt}-${job.name}`,
      open: { label: 'Open in GitHub', url: job.html_url },
      remote: `https://github.com/${run.repo}`,
      part: 'step',
      binding: {
        buildId: String(run.id),
        revision: run.head_sha,
        attempt: job.run_attempt,
        provider: 'github_actions' as const,
      },
      initialLine:
        pendingAttemptJump &&
        pendingAttemptJump.attempt === attempt &&
        (pendingAttemptJump.jobId === undefined || pendingAttemptJump.jobId === job.id)
          ? {
              line: pendingAttemptJump.lineNumber,
              stage: pendingAttemptJump.stageId,
              block: pendingAttemptJump.blockId,
              seq: pendingAttemptJump.seq,
            }
          : null,
      crossAttemptSearch: run.attempts > 1 ? crossAttemptSearch : undefined,
      onSelectAttemptHit: (
        att: number,
        lineNumber: number,
        hitJobId?: string | number,
        stageId?: number,
        blockId?: number,
      ) => {
        const numericJobId =
          typeof hitJobId === 'number'
            ? hitJobId
            : typeof hitJobId === 'string' && /^\d+$/.test(hitJobId)
              ? Number(hitJobId)
              : undefined;
        pendingAttemptJump = {
          attempt: att,
          jobId: numericJobId,
          lineNumber,
          stageId,
          blockId,
          seq: ++jumpSeq,
        };
        ontab('log');
        step = null;
        onattempt(att);
      },
    },
  );

  const dependentNodeKeys = $derived(
    new Set(view.graph.nodes.filter((n) => n.needs.length > 0).map((n) => n.key)),
  );
  const p5Static = $derived(
    deriveGhaRunStaticInsights({
      view,
      binding: p5Binding,
      effectiveIsolation,
      serverInsights,
      runArtifacts,
      runAnnotations,
    }),
  );
  const p5Timed = $derived(
    deriveGhaRunTimedInsights({
      view,
      binding: p5Binding,
      attempt,
      nowMs: now(),
      dependentNodeKeys,
      serverInsights,
      trackedInvestigations: ciInvestigationTracker.forRun('github_actions', run.repo, String(run.id), {
        attempt,
        revision: run.head_sha,
      }),
      runArtifacts,
      artifactProvenanceById,
    }),
  );
</script>

<div class="run" data-testid="gha-run" data-run={run.run_number} data-status={st.key}>
  <div class="head">
    <StatusBadge status={st} testid="gha-run-status" />
    <button type="button" class="btn small ghost num" aria-haspopup="menu" aria-label="Run #{run.run_number}: pick another run" title="Pick a run" onclick={pickRun} data-testid="gha-run-pick">#{run.run_number}<Icon name="chevronDown" size={12} /></button>
    {#if run.attempts > 1}
      <button type="button" class="btn small ghost" aria-haspopup="menu" title="Pick an attempt" onclick={pickAttempt} data-testid="gha-attempt">Attempt {attempt} of {run.attempts}<Icon name="chevronDown" size={12} /></button>
    {/if}
    <span class="title" dir="auto" title={run.display_title}>{run.display_title}</span>
    {#if viewport.isPhone}
      <button type="button" class="icon-btn" aria-expanded={factsOpen} aria-label={factsOpen ? 'Fewer details' : 'More details'} title={factsOpen ? 'Fewer details' : 'More details'} onclick={() => (factsOpen = !factsOpen)}><Icon name="info" size={14} /></button>
    {/if}
    {#if !folded}
      <span class="meta" title="Workflow {run.path}"><Icon name="play" size={12} /> {run.name}</span>
      <Badge variant="outline" label={run.event} />
      <span class="meta mono" title={run.head_sha}>
        <Icon name="branch" size={12} /> <span dir="ltr">{refText(run)}</span>
        <button type="button" class="icon-btn" onclick={() => void copyWithToast(run.head_sha, 'commit SHA')} aria-label="Copy commit SHA" title="Copy commit SHA {run.head_sha}"><Icon name="copy" size={12} /></button>
      </span>
      {#if run.actor}<span class="meta"><Icon name="user" size={12} /> {run.actor.login}</span>{/if}
      <span class="meta" title="Duration">{durationText(runMs(run, now()))}</span>
    {/if}
    {#if oninvestigate && failedTarget}
      <button
        type="button"
        class="btn small diag"
        onclick={() => oninvestigate(failedTarget)}
        title="Open a read-only investigation pinned to {run.head_sha.slice(0, 8)}"
        data-testid="gha-diagnose-btn"
      >
        <Icon name="assistant" size={12} />Investigate failure…
      </button>
    {/if}
  </div>

  {#if waiting.length}<InputBanner inputs={waiting} primary={viewport.navDrawer} title="Waiting for approval" onreview={(id) => onreview(Number(id) || undefined)} />{/if}
  {#if error}<div class="part"><LoadState variant="compact" what="the run" {error} {onretry} empty={false} /></div>{/if}

  <GhaJobGraph graph={view.graph} jobs={view.jobs} job={job?.id ?? null} {open} {ontoggle} onjob={(j) => { ontab('log'); step = null; onjob(j.id); }} onstep={pickStep} />

  {#if effectiveIsolation.actionable_count > 0}
    <CiFailureTriageCard
      isolation={effectiveIsolation}
      advisory={effectiveAdvisory}
      onselectjob={(id) => {
        const target = view.jobs.find((j) => String(j.id) === id);
        if (target) {
          ontab('log');
          step = null;
          onjob(target.id);
        }
      }}
      oninvestigate={oninvestigate
        ? (id) => {
            const target = view.jobs.find((j) => String(j.id) === id) ?? failedTarget;
            if (target) oninvestigate(target);
          }
        : undefined}
      onscopedrerun={onscopedrerun
        ? (id) => {
            const target = view.jobs.find((j) => String(j.id) === id);
            if (target) onscopedrerun(target);
          }
        : undefined}
    />
  {/if}

  <CiRunInsightsCard
    binding={p5Binding}
    queueWait={p5Timed.queueWait}
    missingTests={p5Static.missingTests}
    flakyByImage={p5Static.flakyByImage}
    testDurationDelta={p5Timed.testDurationDelta}
    siblingBreakdown={p5Static.siblingBreakdown}
    skippedJobs={p5Static.skippedJobs}
    pipelineDiff={p5Static.pipelineDiff}
    paramComparison={p5Static.paramComparison}
    inheritedInputs={p5Static.inheritedInputs}
    currentMatrix={p5Static.matrixInfo?.spec ?? null}
    observedVariantDurationMs={p5Static.matrixInfo?.observedVariantDurationMs ?? 60_000}
    waitingBlockers={p5Static.waitingBlockers}
    expiryReminders={p5Timed.expiryReminders}
    onresolveinvestigation={(id) => ciInvestigationTracker.markResolved(id, true)}
    prWatch={p5Static.prWatch}
    prWatchNote={p5Static.prWatchNote}
    {onreview}
  />

  <div class="tabs-row">
    <Tabs label="Run details" {tabs} value={tab} onchange={ontab} idBase="gha-run" />
  </div>

  <div class="panel" role="tabpanel" id="gha-run-panel-{tab}" aria-labelledby="gha-run-tab-{tab}">
    {#if tab === 'log'}
      {#if !job}
        <p class="none">This run has no jobs yet.</p>
      {:else if job.log === 'pending'}
        <div class="pending" data-testid="gha-log-pending">
          <Icon name="clock" size={14} />
          <p>
            <strong>{job.name}</strong> {job.status === 'queued' || job.status === 'waiting' ? 'has not started yet' : 'is running'}. GitHub releases a job’s log when the job ends; its steps above update live meanwhile, and the log shows here on its own.
          </p>
          {#if phoneAction && viewport.isPhone}<span class="action">{@render phoneAction()}</span>{/if}
        </div>
      {:else if source}
        {#key source.key}
          <BuildLog {source} stage={step} {phoneAction} />
        {/key}
      {/if}
    {:else if tab === 'history'}
      {#if History.component}
        <History.component connection={conn.id} repo={run.repo} workflow={run.workflow_id} filter={history} onfilter={onhistory} scroll={tabScroll.history ?? 0} onscroll={(top: number) => onscroll('history', top)} current={run.id} onpick={onpickrun} />
      {:else}
        <div class="part"><LoadState variant="compact" what="the history" loading={!History.error} error={History.error ?? ''} onretry={History.retry} empty /></div>
      {/if}
    {:else if Reads.component}
      <Reads.component {tab} connection={conn.id} {run} {attempt} jobs={view.jobs} scroll={tabScroll[tab] ?? 0} onscroll={(top: number) => onscroll(tab, top)} onjob={(id: number) => { ontab('log'); onjob(id); }} />
    {:else}
      <div class="part"><LoadState variant="compact" what="this tab" loading={!Reads.error} error={Reads.error ?? ''} onretry={Reads.retry} empty /></div>
    {/if}
  </div>
</div>

<style>
  .run {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 10px 16px 4px;
  }
  .diag {
    margin-inline-start: auto;
  }
  .num {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .title {
    min-inline-size: 0;
    max-inline-size: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .meta {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    min-inline-size: 0;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .part {
    padding: 4px 16px;
  }
  .tabs-row {
    padding-inline: 16px;
    border-block-end: 1px solid var(--separator);
  }
  .panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
  }
  .none {
    margin: 0;
    padding: 8px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pending {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 8px;
    padding: 12px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pending p {
    flex: 1;
    min-inline-size: 0;
    margin: 0;
    line-height: 1.5;
  }
  .action {
    flex-basis: 100%;
    display: flex;
  }
  .action :global(.btn) {
    flex: 1;
    min-block-size: 44px;
  }
  @media (pointer: coarse) {
    .head :global(.btn),
    .head :global(.icon-btn) {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
</style>
