<script lang="ts">
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import { downloadText } from '../../../lib/components/exporters';
  import { reportMarkdown } from '../../../lib/components/run/runFormat';
  import { plural } from '../../../lib/plural';
  import { toastError } from '../../../lib/toastError';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { inventory, integratedEvidence, speedGoal } from './factoryModel';
  import { checkMeta, compactNumber, durationLabel, findingMeta, plainReason, runMeta, type MonitorTab } from './flowModel';
  import { flowReportHtml } from './flowReport';

  let { snap, monitor, timeline }: { snap: FlowRunSnapshot; monitor: (tab: MonitorTab) => void; timeline: () => void } = $props();
  const run = $derived(snap.run);
  const info = $derived(inventory(snap));
  const speed = $derived(speedGoal(snap));
  const pending = $derived((snap.checks ?? []).filter((c) => c.status === 'pending'));
  const unverified = $derived(snap.findings.filter((f) => f.status === 'unverified'));
  const short = $derived(Math.max(0, info.count - info.candidates.length));
  const gap = $derived(Math.max(0, info.count - info.supported.length));
  const remaining = $derived(run.config.read_only ? [] : info.awaitingFixProof);
  const examples = $derived([
    info.awaitingFixProof[0],
    info.reverified[0],
    info.refuted[0],
    unverified[0],
  ].filter(Boolean));
  let saving = $state(false);
  async function save() {
    saving = true;
    try {
      await downloadText(flowReportHtml(snap), 'otto-flow-' + run.id + '.html', 'text/html;charset=utf-8');
    } catch (e) {
      toastError('Couldn’t export the run', e);
    } finally {
      saving = false;
    }
  }
</script>

<div class="report" data-testid="factory-result">
  <div class="head">
    <h3>{runMeta(run.status).label} · {run.preset_name}</h3>
    <button type="button" class="btn small" disabled={saving} onclick={save} data-testid="factory-export">Save HTML</button>
  </div>
  <p dir="auto">{run.goal || run.prompt}</p>
  {#if run.error_message}<p class="warn" dir="auto">{plainReason(run.error_message)}</p>{/if}
  {#if speed || info.count}
    <div class="goals" data-testid="factory-outcome">
      {#if speed}
        <strong class:good={speed.met} class:warn={!speed.met && speed.actual !== null}>
          {speed.actual != null ? speed.actual + '× measured · ' : ''}{speed.target}× target · {speed.label}
        </strong>
      {/if}
      {#if info.count}
        <div class:warn={short > 0 && run.status === 'completed'}>{plural(info.candidates.length, 'distinct candidate')} · {info.count} sought{short ? ' · ' + short + ' short' : ''}</div>
        <progress max={info.count} value={Math.min(info.count, info.supported.length)} aria-label="Confirmed performance findings"></progress>
        <div data-testid="factory-confirmed">{info.supported.length} confirmed in discovery · {info.refuted.length} refuted{gap ? ' · ' + plural(gap, 'more confirmation') + ' needed' : ' · Target met'}</div>
      {/if}
      {#if !info.count || info.confirmed.length !== info.supported.length}
        <div>{info.confirmed.length} confirmed across the run · {unverified.length} awaiting verification</div>
      {/if}
    </div>
  {/if}
  <div class="grid">
    <button type="button" onclick={() => monitor('tasks')}>
      <strong>Work</strong>
      <span>{info.done.length} done · {info.queued.length} queued · {info.skipped.length} skipped</span>
    </button>
    <button type="button" onclick={() => monitor('checklist')}>
      <strong>Verification</strong>
      <span>{info.passed.length} passed · {info.failed.length} unresolved · {pending.length} pending</span>
    </button>
    <button type="button" onclick={() => monitor('review')}>
      <strong>Findings</strong>
      <span>{info.confirmed.length} confirmed · {unverified.length} unverified</span>
      {#if info.confirmed.length && !run.config.read_only}
        <span data-testid="factory-fixes">{info.reverified.length} of {info.confirmed.length} fixes verified</span>
      {/if}
    </button>
    <button type="button" onclick={() => monitor('questions')}>
      <strong>Questions</strong>
      <span>{info.ai.length} answered by AI · {info.questions.length} for you</span>
    </button>
  </div>
  {#if examples.length}
    <details class="examples" data-testid="factory-examples">
      <summary>Examples from this run</summary>
      {#each examples as finding (finding.id)}
        <div class="finding">
          <strong dir="auto">{findingMeta(finding.status).label} · {finding.title}</strong>
          {#if finding.file_path}<code dir="ltr">{finding.file_path}{finding.line_start ? ':' + finding.line_start : ''}</code>{/if}
          <p dir="auto">{finding.claim}</p>
          {#if finding.evidence}<p dir="auto">{finding.evidence}</p>{/if}
          {#if finding.verifier_note}<p dir="auto">Reviewer · {finding.verifier_note}</p>{/if}
        </div>
      {/each}
      <button type="button" class="btn small" onclick={() => monitor('review')}>All findings</button>
    </details>
  {/if}
  {#if info.failed.length || info.questions.length || info.queued.length || remaining.length}
    <h4>Outstanding</h4>
    {#each info.questions as q (q.id)}<p dir="auto">{q.question}</p>{/each}
    {#each info.failed as c (c.id)}
      <details><summary>{checkMeta(c.status).label} · {c.title}</summary>
        <p dir="auto">{c.triage?.to_fix || c.evidence.at(-1)?.summary || c.expect}</p>
      </details>
    {/each}
    {#if info.queued.length}
      <details><summary>{plural(info.queued.length, 'queued task')}</summary>
        {#each info.queued as t (t.id)}<p dir="auto">{t.title}</p>{/each}
      </details>
    {/if}
    {#if remaining.length}
      <details>
        <summary>{plural(remaining.length, 'confirmed finding')} without a verified fix</summary>
        {#each remaining.slice(0, 5) as f (f.id)}
          <p dir="auto">{findingMeta(f.status).label} · {f.title} · {f.file_path}{f.line_start ? ':' + f.line_start : ''}</p>
        {/each}
        <button type="button" class="btn small" onclick={() => monitor('review')}>Open findings</button>
      </details>
    {/if}
  {/if}
  {#if info.metrics.length}
    <h4>Integrated measurements</h4>
    {#each info.metrics as c (c.id)}
      {@const latest = integratedEvidence(c)}
      <details>
        <summary>{c.title} · {latest?.value != null ? latest.value + ' ' + c.metric?.unit : 'Awaiting measurement'}</summary>
        <p>Baseline {c.metric?.baseline ?? 'unavailable'} · Target {c.metric?.target} {c.metric?.unit} · {checkMeta(c.status).label}</p>
        {#if latest}<p dir="auto">{latest.summary}</p>{/if}
      </details>
    {/each}
  {/if}
  {#if run.directions?.length}
    <h4>Directions</h4>
    {#each run.directions as d (d.id)}
      <p dir="auto"><strong>{d.rethink ? 'Rethink' : 'Guidance'} · </strong>{d.message}</p>
      {#if d.plan}<p dir="auto">Planner · {d.plan}</p>{/if}
    {/each}
  {/if}
  <h4>Time and usage</h4>
  <p>{durationLabel(info.elapsed)} elapsed · {durationLabel(run.metrics?.active_secs)} worker time · {durationLabel(info.waited)} cumulative shared wait · {compactNumber((run.metrics?.tokens_in ?? 0) + (run.metrics?.tokens_out ?? 0))} tokens</p>
  {#if snap.agents.length}<button class="btn small" type="button" onclick={timeline} data-testid="factory-report-timeline">View timeline</button>{/if}
  {#if run.summary_markdown}
    <h4>Agent summary</h4>
    <div class="summary" dir="auto"><Markdown md={reportMarkdown(run.summary_markdown)} small emoji={false} /></div>
  {:else if run.status === 'completed'}
    <p>The run ended without a written summary. Each stage’s output is available in History.</p>
  {:else if run.status !== 'cancelled' && run.status !== 'failed'}
    <p>Each section updates as evidence arrives. No final summary yet.</p>
  {/if}
  <button type="button" class="btn small" onclick={() => monitor('summary')}>Full summary and machine health</button>
</div>

<style>
  .report { font-size: var(--fs-s); overflow-wrap: anywhere; }
  .head { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  h3, h4 { margin: 0; font-weight: 600; }
  h3 { font-size: var(--fs-l); }
  h4 { margin-block-start: 16px; font-size: var(--fs-m); }
  p { margin-block: 8px; line-height: 1.5; color: var(--text-dim); }
  .goals { display: grid; gap: 8px; padding: 12px; background: var(--surface-2); border-radius: var(--radius-m); margin-block: 12px; }
  .goals strong { font-size: var(--fs-l); font-weight: 600; }
  .examples { margin-block-start: 8px; }
  .finding { padding-block: 10px; border-block-start: 1px solid var(--separator); }
  .finding code { display: block; margin-block-start: 4px; font-size: var(--fs-xs); }
  .finding p { white-space: pre-wrap; }
  .summary { min-inline-size: 0; max-inline-size: 100%; overflow-x: auto; }
  progress { inline-size: 100%; accent-color: var(--accent-solid); }
  .warn { color: var(--warning); }
  .good { color: var(--success); }
  .grid { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; }
  @container factory (max-width: 760px) { .grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  @container factory (max-width: 300px) { .grid { grid-template-columns: minmax(0, 1fr); } }
  .grid button { display: grid; gap: 6px; cursor: pointer; font: inherit; text-align: start; color: var(--text); border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); padding: 10px; }
  .grid button:hover { background: var(--hover); }
  .grid span { color: var(--text-dim); }
  summary { padding-block: 8px; cursor: pointer; }
</style>
