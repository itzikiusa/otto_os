<script lang="ts">
  // A GitHub Actions run (the Jenkins build page's layout, DESIGN §3): the
  // facts row (status, the run picker, the attempt picker, workflow, event,
  // branch @ commit, who, duration; on a phone it folds to status and
  // number), the approval banner for deployments waiting for a review, the
  // jobs graph (GhaJobGraph), then Log · Summary · Artefacts · Changes ·
  // History. The Log tab is the Jenkins page's structured log view
  // (../jenkins/BuildLog.svelte) on the picked job's log; GitHub serves a
  // job's log only once that job has finished, and the page says so.
  import type { Snippet } from 'svelte';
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
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaConnection, GhaJob, GhaRunSummary, GhaRunView, GhaStep } from '../../../lib/api/types';
  import BuildLog from '../jenkins/BuildLog.svelte';
  import InputBanner from '../jenkins/input/InputBanner.svelte';
  import { logApiAt } from '../jenkins/log/logApi';
  import { durationText } from '../jenkins/jenkinsModel';
  import { ghaStatus, refText, runMs } from './ghaModel';
  import type { GhaHistoryFilter, GhaTab } from './ghaViewState';
  import GhaJobGraph from './GhaJobGraph.svelte';

  const Reads = lazyComponent(() => import('./GhaReads.svelte'));
  const History = lazyComponent(() => import('./GhaHistory.svelte'));

  interface Props {
    conn: GhaConnection;
    view: GhaRunView;
    /** The workflow's newest runs (the run picker). */
    runs: GhaRunSummary[];
    /** Changes when one of the workflow's runs starts, moves or ends. */
    seen: string;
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
    onreview: () => void;
    onretry: () => void;
  }
  let { conn, view, runs, seen, job, open, tab, tabScroll, history, error, phoneAction, onpickrun, onattempt, onjob, ontoggle, ontab, onscroll, onhistory, onreview, onretry }: Props = $props();

  const run = $derived(view.run);
  const attempt = $derived(view.jobs[0]?.run_attempt ?? run.run_attempt);
  const st = $derived(ghaStatus(run));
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
  const source = $derived(
    job && {
      key: `gha|${conn.id}|${run.repo}|${job.id}`,
      api: logApiAt(ghaApi.logBase(conn.id), { job: run.repo, number: job.id }),
      stem: `${run.name}-${run.run_number}-${job.name}`,
      open: { label: 'Open in GitHub', url: job.html_url },
      remote: `https://github.com/${run.repo}`,
      part: 'step',
    },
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
  </div>

  {#if waiting.length}<InputBanner inputs={waiting} primary={viewport.navDrawer} title="Waiting for approval" onreview={onreview} />{/if}
  {#if error}<div class="part"><LoadState variant="compact" what="the run" {error} {onretry} empty={false} /></div>{/if}

  <GhaJobGraph graph={view.graph} jobs={view.jobs} job={job?.id ?? null} {open} {ontoggle} onjob={(j) => { ontab('log'); step = null; onjob(j.id); }} onstep={pickStep} />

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
        <History.component connection={conn.id} repo={run.repo} workflow={run.workflow_id} {seen} filter={history} onfilter={onhistory} scroll={tabScroll.history ?? 0} onscroll={(top: number) => onscroll('history', top)} current={run.id} onpick={onpickrun} />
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
