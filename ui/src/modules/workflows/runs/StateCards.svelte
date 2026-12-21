<script module lang="ts">
  import type { AttentionRef, Criterion, WorkflowGraph, WorkflowRun, RunState } from '../../../lib/api/types';

  /** Which card the run shows (ux.md §4.3): exactly one or none. */
  export type CardKind = 'error' | 'approval' | 'question' | 'limit' | 'verify' | 'hold' | 'delivered' | 'goal' | null;

  /** The oldest person-wait of the run (the overview's, else a step's own). */
  export function oldestWait(run: WorkflowRun): AttentionRef | null {
    const a = run.overview?.attention?.[0];
    if (a) return a;
    for (const n of run.nodes) if (n.status === 'running' && n.attention) return { ...n.attention, node_id: n.node_id, name: n.node_id };
    return null;
  }

  export function cardKind(run: WorkflowRun, runState: RunState): CardKind {
    if (runState === 'failed') return 'error';
    if (runState === 'blocked' || runState === 'exhausted') return 'hold';
    if (runState === 'needs_you') {
      const kind = oldestWait(run)?.kind;
      if (kind === 'question') return 'question';
      if (kind === 'usage_limit') return 'limit';
      if (kind === 'verify') return 'verify';
      return 'approval';
    }
    if (runState === 'succeeded' && run.overview?.deliverables?.length) return 'delivered';
    if (run.overview?.goal) return 'goal';
    return null;
  }
</script>

<script lang="ts">
  // The run's one runState card between the facts line and the steps (ux.md
  // §4.3): the failing step's OWN error, the approval / question / usage
  // limit / verify card with its buttons (so the header has no primary for
  // the same action), the hold card, what the run delivered, or a goal run's
  // criteria. Engine approval gates keep RunSync's preview-then-approve flow.
  import { auth } from '../../../lib/stores/auth.svelte';
  import { now as clockNow } from '../../../lib/stores/now.svelte';
  import { formatDateTime } from '../../../lib/intlCache';
  import { approvalBlock } from '../approvalPolicy';
  import ApprovalActions from '../../../lib/components/ApprovalActions.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { elapsed } from '../../../lib/statusWords';
  import type { RunSync } from '../runSync.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { extensionChange } from '../goal/goalEvidence';
  import { extendProblem, extendProposal } from '../goal/goalExtend';
  import { criterionRows, checksByStep, type ScopedCriterion } from '../goal/goalCheck';
  import { answerRequest, resumeRun, steerRun, verifyCriterion } from './runActions';
  import { isHttpUrl } from '../../../lib/browserDeepLink';
  import { clockTime, deliverablesInOrder, deliverableWord, errorParts } from './runWords';
  import ExtensionCost from '../goal/ExtensionCost.svelte';
  import GoalEvidence from '../goal/GoalEvidence.svelte';
  import GoalCard from './GoalCard.svelte';

  interface Props {
    graph?: WorkflowGraph;
    run: WorkflowRun;
    runState: RunState;
    sync: RunSync;
    nodeName: (id: string) => string;
    /** Open a step in the pane, on a tab. */
    onopenstep: (nodeId: string, tab?: string) => void;
    criteria?: readonly (Criterion | ScopedCriterion)[];
  }
  let { graph, run, runState, sync, nodeName, onopenstep, criteria = [] }: Props = $props();

  const rows = $derived(criterionRows(criteria, checksByStep(run.nodes, sync.checkpoints, criteria), run.overview?.goal?.awaiting, run.overview?.goal, sync.checkpoints));
  const kind = $derived(cardKind(run, runState));
  const wait = $derived(oldestWait(run));
  const extraWaits = $derived(Math.max(0, (run.overview?.attention?.length ?? 0) - 1));
  const waitName = $derived(wait ? (wait.name && wait.name !== wait.node_id ? wait.name : nodeName(wait.node_id)) : '');
  let busy = $state<'approve' | 'deny' | null>(null);

  function failureEndedIso(startedAt: string | null | undefined, durationMs: number | null | undefined, fallback: string | null | undefined): string | null | undefined {
    const endedMs = startedAt && durationMs != null ? Date.parse(startedAt) + durationMs : NaN;
    const endedDt = Number.isFinite(endedMs) ? new Date(endedMs) : null;
    return endedDt && !Number.isNaN(endedDt.getTime()) ? endedDt.toISOString() : fallback;
  }

  const failure = $derived.by(() => {
    const fs = run.overview?.failed_step;
    const node = run.nodes.find((n) => n.node_id === fs?.node_id) ?? run.nodes.find((n) => n.status === 'error');
    const error = fs?.error ?? node?.error ?? run.error ?? 'The run failed.';
    const child = node?.children?.find((c) => c.status === 'error');
    const ended = failureEndedIso(node?.started_at, node?.duration_ms, run.finished_at);
    const meta = [node ? nodeName(node.node_id) : fs?.name, child?.label, child ? null : node?.thread?.provider, ended ? `failed at ${clockTime(ended)}` : null];
    return { ...errorParts(error), rawError: error, nodeId: node?.node_id ?? fs?.node_id ?? null, meta: meta.filter(Boolean).join(' · ') };
  });

  const holdSummary = $derived.by(() => {
    const g = run.overview?.goal;
    if (!g) return '';
    const parts = [
      g.criteria_total ? `Criteria ${g.criteria_met ?? 0} of ${g.criteria_total} met` : '',
      `Iteration ${g.iteration} of ${g.max_iterations}`,
      `${elapsed(g.active_ms)}${g.max_active_ms ? ` of ${elapsed(g.max_active_ms)}` : ''} active`,
    ];
    return parts.filter(Boolean).join(' · ');
  });

  // Provider prompts use their own thread identity. A new engine request
  // must also dismiss any still-open denial sheet from the previous gate.
  const request = $derived(!wait?.request_id && run.waiting_approval ? sync.approvalRequest : null);
  const blocked = $derived(approvalBlock(request, auth.me?.id, clockNow()));

  async function decide(approve: boolean, note?: string | null): Promise<void> {
    if (!wait?.thread_id || !wait.request_id) {
      // An engine approval gate (human_approval / a publish gate).
      if (approvalBlock(request, auth.me?.id, Date.now())) return;
      await sync.approveRun(approve, note);
      return;
    }
    busy = approve ? 'approve' : 'deny';
    await answerRequest(wait, approve, note);
    busy = null;
  }

  // Where the gate's action lands and who sees it: a publish gate's own
  // target (from its preview, shown once loaded), else the run's subject.
  const dest = $derived.by((): { where: string; who: string } | null => {
    const p = sync.approvalNeedsPreview ? sync.approvalPreview : null;
    if (p?.kind === 'rfc') return { where: `Confluence space ${p.request.space_key}`, who: `people with access to space ${p.request.space_key}` };
    if (p?.kind === 'jira') return { where: `Jira project ${p.request.project_key} (${p.request.issue_type})`, who: `people with access to project ${p.request.project_key}` };
    if (sync.approvalNeedsPreview && !sync.approvalPreviewReady) return null;
    const s = run.overview?.subject;
    const where = s?.pr ? `${s.pr.repo} · PR #${s.pr.number}` : (s?.ticket?.key ?? s?.repo ?? null);
    return where ? { where, who: 'people with access to it' } : null;
  });

  // Hold: Extend and resume… (caps +50 %, never at or below what is used).
  let extending = $state(false);
  let actionBusy = $state<'extend' | 'resume' | 'verify' | null>(null);
  let iterations = $state(0);
  let minutes = $state(0);
  const extendBlocked = $derived(extendProblem(run.overview?.goal, iterations, minutes));
  function openExtend(): void {
    ({ iterations, minutes } = extendProposal(run.overview?.goal));
    extending = true;
  }
  async function extend(): Promise<void> {
    if (extendBlocked || actionBusy) return;
    actionBusy = 'extend';
    try {
      if (await resumeRun(run.id, { iterations, active_s: minutes * 60 })) extending = false;
    } finally {
      actionBusy = null;
    }
  }
  async function resumeHeld(): Promise<void> {
    if (actionBusy) return;
    actionBusy = 'resume';
    try {
      await resumeRun(run.id);
    } finally {
      actionBusy = null;
    }
  }

  // Verify: record what you checked; "Not met…" asks for a note.
  let evidence = $state('');
  async function record(met: boolean): Promise<void> {
    if (!wait?.criterion_id || actionBusy) return;
    // The criterion asked about, fixed before the prompt: another client may answer it meanwhile.
    const runId = run.id, nodeId = wait.node_id, criterionId = wait.criterion_id;
    const note = evidence.trim() || (met ? '' : ((await confirmer.promptText('The next iteration reads your note as the reason.', { title: 'Not met', confirmLabel: 'Record as not met', placeholder: 'What is still wrong' })) ?? '').trim());
    if (!note || actionBusy) return;
    if (run.id !== runId || wait?.criterion_id !== criterionId || wait.node_id !== nodeId) {
      toasts.info('Not recorded', 'That check was already answered.');
      return;
    }
    actionBusy = 'verify';
    try {
      if (await verifyCriterion(runId, nodeId, criterionId, met, note)) evidence = '';
    } finally {
      actionBusy = null;
    }
  }
</script>

{#if kind}
  <section class="scard {kind}" data-testid="wf-run-card" data-kind={kind} aria-label="Run status">
    {#if kind === 'error'}
      <h3 class="title danger"><Icon name="x" size={13} /><span dir="auto">{failure.title}</span></h3>
      {#if failure.body}<p class="body" dir="auto">{failure.body}</p>{/if}
      {#if failure.meta}<p class="meta">{failure.meta}</p>{/if}
      <div class="actions">
        <button type="button" class="btn small" onclick={() => void copyWithToast(failure.rawError, 'Error')}>
          <Icon name="copy" size={12} />Copy error
        </button>
        {#if failure.nodeId}
          {@const failId = failure.nodeId}
          <button type="button" class="btn small" onclick={() => onopenstep(failId, 'conversation')}>
            <Icon name="chevronRight" size={12} />Jump to failed step
          </button>
        {/if}
      </div>
    {:else if kind === 'approval'}
      <h3 class="title">
        <Icon name="shield" size={13} />
        <span dir="auto">{waitName || nodeName(run.approval_node_id ?? '')} asks to go ahead</span>
        {#if extraWaits > 0}<Badge label="+{extraWaits} more waiting" tone="warn" />{/if}
      </h3>
      {#if dest}<p class="meta">Where: <strong dir="auto">{dest.where}</strong> · Who sees it: {dest.who}</p>{/if}
      {#if wait?.text}<p class="body" dir="auto">{wait.text}</p>{/if}
      {#if request}
        <p class="meta" data-testid="wf-approval-owner">
          Owner <strong dir="auto">{request.owner_id === auth.me?.id ? 'You' : request.owner_name || request.owner_id || 'Any workspace editor'}</strong>
          · Expires {formatDateTime(request.deadline_ms)}
        </p>
        {#if blocked}<p class="meta warn" use:announceShown={{ text: blocked }}>{blocked}</p>{/if}
      {/if}
      {#if !wait?.request_id && sync.approvalNeedsPreview}
        {#if sync.approvalPreviewLoading || sync.approvalPreviewError}
          <LoadState what="the approval request" variant="compact" loading={sync.approvalPreviewLoading} error={sync.approvalPreviewError} empty onretry={() => sync.retryApprovalPreview()} />
        {:else if sync.approvalPreview}
          <p class="body" dir="auto"><strong>{sync.approvalPreview.request.reviewed_content.title}</strong> — publish via {sync.approvalPreview.account_label}.</p>
        {/if}
      {/if}
      {#if wait}<button type="button" class="link" onclick={() => onopenstep(wait.node_id, 'preview')}>Inspect full preview</button>{/if}
      <div class="actions">
        {#key request?.id ?? wait?.request_id ?? run.approval_node_id}
          <ApprovalActions
            busy={busy ?? (sync.approving ? sync.approvingKind : null)}
            disabled={!!blocked || (!wait?.request_id && sync.approvalBlocked)}
            disabledReason={blocked || 'Load and review the request before approving.'}
            denyTarget="the run at {waitName || 'this step'}"
            denyHint={request?.route_rejection ? 'Denying follows only the configured denial connections.' : 'Denying stops this action.'}
            onapprove={() => decide(true)}
            ondeny={(reason) => decide(false, reason)}
          />
        {/key}
      </div>
    {:else if kind === 'question' && wait}
      <h3 class="title">
        <Icon name="comment" size={13} />
        <span dir="auto">{waitName} asks:</span>
        {#if extraWaits > 0}<Badge label="+{extraWaits} more waiting" tone="warn" />{/if}
      </h3>
      <p class="body" dir="auto">{wait.text.split('\n')[0]}</p>
      <div class="actions"><button type="button" class="btn primary" onclick={() => onopenstep(wait.node_id, 'conversation')}>Answer in the conversation</button></div>
    {:else if kind === 'limit' && wait}
      <h3 class="title">
        <Icon name="clock" size={13} />
        <span dir="auto">{wait.text || `The usage limit stopped ${waitName}.`}</span>
        {#if extraWaits > 0}<Badge label="+{extraWaits} more waiting" tone="warn" />{/if}
      </h3>
      {#if wait.resets_at}<p class="body">Otto continues it at {clockTime(wait.resets_at)}, when the limit resets.</p>{/if}
    {:else if kind === 'verify' && wait}
      <h3 class="title">
        <Icon name="userCheck" size={13} />
        <span dir="auto">Check that {wait.text} — record what you verified</span>
        {#if extraWaits > 0}<Badge label="+{extraWaits} more waiting" tone="warn" />{/if}
      </h3>
      <GoalEvidence {run} {rows} checkpoints={sync.checkpoints} />
      <textarea class="input" rows="3" dir="auto" aria-label="What you verified" placeholder="What you checked and what you saw" disabled={actionBusy === 'verify'} bind:value={evidence}></textarea>
      <div class="actions">
        <button type="button" class="btn" data-testid="wf-verify-not-met" disabled={actionBusy !== null} onclick={() => void record(false)}>Not met…</button>
        <button type="button" class="btn primary" data-testid="wf-verify-record" disabled={actionBusy !== null || !evidence.trim()} onclick={() => void record(true)}>{actionBusy === 'verify' ? 'Recording…' : 'Record'}</button>
      </div>
    {:else if kind === 'hold'}
      <h3 class="title"><Icon name="pause" size={13} /><span dir="auto">{run.overview?.hold?.reason ?? run.hold?.reason ?? 'The run is held.'}</span></h3>
      {#if holdSummary}<p class="meta">{holdSummary}</p>{/if}
      {#if rows.length}<GoalEvidence {run} {rows} checkpoints={sync.checkpoints} />{/if}
      <div class="actions">
        {#if runState !== 'exhausted' && run.overview?.goal}
          <button type="button" class="btn small" disabled={actionBusy !== null} onclick={openExtend}>Change budget…</button>
        {/if}
        {#if runState === 'exhausted'}
          <button type="button" class="btn primary" data-testid="wf-hold-extend" disabled={actionBusy !== null} onclick={openExtend}>Extend and resume…</button>
        {:else}
          <button type="button" class="link" data-testid="wf-hold-note" disabled={actionBusy !== null} onclick={() => steerRun(run.id, rows.filter((r) => !r.advisory && r.state !== 'met').map((r) => r.text))}>Add a note first</button>
          <button type="button" class="btn primary" data-testid="wf-hold-resume" disabled={actionBusy !== null} onclick={() => void resumeHeld()}>{actionBusy === 'resume' ? 'Resuming…' : 'Resume'}</button>
        {/if}
      </div>
    {:else if kind === 'delivered'}
      <h3 class="title">Delivered</h3>
      <ul class="deliv">
        {#each deliverablesInOrder(run.overview?.deliverables ?? []) as d, i (i)}
          {@const w = deliverableWord(d)}
          <li class={w.tone}>
            <Icon name={d.state === 'done' ? 'check' : d.state === 'failed' ? 'x' : 'clock'} size={13} />
            <span class="dl" dir="auto">{d.label}</span>
            {#if d.url && isHttpUrl(d.url)}<a href={d.url} target="_blank" rel="noreferrer noopener">{w.word}</a>{:else}<span class="dw">{w.word}</span>{/if}
          </li>
        {/each}
      </ul>
    {:else if kind === 'goal' && run.overview?.goal}
      <GoalCard goal={run.overview.goal} {run} {criteria} checkpoints={sync.checkpoints} />
    {/if}
  </section>
{/if}

{#if extending}
  <Modal title="Extend and resume" dismissable={actionBusy !== 'extend'} onclose={() => { if (actionBusy !== 'extend') extending = false; }} bottom>
    <label class="field">Iterations<input class="input" type="number" min={(run.overview?.goal?.iteration ?? 0) + 1} max="50" bind:value={iterations} /></label>
    <label class="field">Active time (minutes)<input class="input" type="number" min="15" max="480" bind:value={minutes} /></label>
    <p class="meta">New totals for the loop that ran out{run.overview?.goal ? `: it used ${run.overview.goal.iteration} iterations and ${elapsed(run.overview.goal.active_ms)}` : ''}.</p>
    {#if run.overview?.goal && !extendBlocked}
      <p class="meta">Budget change · {extensionChange(run.overview.goal, iterations, minutes)}.</p>
      <ExtensionCost {graph} extra={iterations - run.overview.goal.max_iterations} />
    {/if}
    {#if extendBlocked}<p class="meta warn" use:announceShown={{ text: extendBlocked, assertive: true }}>{extendBlocked}</p>{/if}
    {#snippet footer()}
      <button type="button" class="btn" disabled={actionBusy === 'extend'} onclick={() => (extending = false)}>Cancel</button>
      <button type="button" class="btn primary" disabled={!!extendBlocked || actionBusy === 'extend'} onclick={() => void extend()}>{actionBusy === 'extend' ? 'Resuming…' : 'Extend and resume'}</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .scard {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-5) var(--sp-6);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .scard.error {
    overflow-wrap: anywhere;
    border-color: color-mix(in srgb, var(--danger) 32%, var(--border));
    background: color-mix(in srgb, var(--danger-soft) 32%, var(--surface));
  }
  .scard.approval,
  .scard.question,
  .scard.limit,
  .scard.verify,
  .scard.hold {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .title {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .title :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .title.danger {
    color: var(--danger);
  }
  .body {
    margin: 0;
    font-size: var(--fs-m);
    overflow-wrap: anywhere;
  }
  .meta {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--sp-4);
  }
  .link {
    align-self: flex-start;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .deliv {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
    font-size: var(--fs-m);
  }
  .deliv li {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
  .deliv li:first-child {
    border-block-start: 0;
  }
  .deliv li.success :global(svg) {
    color: var(--success);
  }
  .deliv li.danger {
    color: var(--danger);
  }
  .deliv li.warning :global(svg) {
    color: var(--warning);
  }
  .dl {
    flex: 1;
    min-inline-size: 0;
  }
  .dw,
  .deliv a {
    flex: none;
    font-size: var(--fs-s);
  }
  .dw {
    color: var(--text-dim);
  }
  .deliv a {
    color: var(--accent-text);
  }
  .meta.warn {
    color: var(--warning);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    margin-block-end: var(--sp-5);
    font-size: var(--fs-m);
  }
  /* Phone: the card's buttons are full-width halves, 44 px. */
  @media (max-width: 640px) {
    .actions > :global(*),
    .actions :global(.btn) {
      flex: 1;
      min-block-size: 44px;
    }
  }
</style>
