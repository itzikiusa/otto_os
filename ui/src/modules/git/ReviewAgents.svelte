<script lang="ts">
  import { plural } from '../../lib/plural';
  // Shared per-agent results block for BOTH the PR review (ReviewPanel) and the
  // local working-tree review (LocalReviewPanel) — so "Open" (inline live
  // terminal), "Retry", per-agent findings and status pills behave identically
  // and live in one place. The backend is already shared: retry hits
  // POST /reviews/{id}/agents/{index}/retry, keyed by review id.
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import type { Review } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus, type BadgeTone } from '../../lib/status';
  import { severityLabel } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  import { summaryFallback, summaryFallbackTitle } from './reviewFallback';
  import { agentRowKey, agentRowRetryAction, canStopReviewAgent } from './reviewAgentsRow';
  import type { Component } from 'svelte';
  import { loadRuntimeThreadView, type RuntimeThreadViewProps } from '../../lib/runtimeThreadPort';
  import { ws } from '../../lib/stores/workspace.svelte';

  interface Props {
    review: Review;
    /** 'running' and 'done' both show every agent, incl. the trailing
     *  summarizer — hiding the summarizer when done left a wiped run (agents
     *  done, 0 comments) with nothing to inspect or retry. */
    view: 'running' | 'done';
    /** Owning workspace of the reviewed repository (bound instead of ws.currentId). */
    workspaceId?: string;
    /** Called after a successful retry with the refreshed review, so the parent
     *  can update its state and resume polling. */
    onretried?: (review: Review) => void;
  }
  let { review, view, workspaceId = '', onretried }: Props = $props();

  const rows = $derived(review.agents);
  // The summarizer is the last entry; it retries via its own endpoint (below).
  const lastRetryable = $derived(review.agents.length - 1);

  // Inline live terminals (multiple may be open at once), keyed by session id.
  let openTerminals = $state<Set<string>>(new Set());
  // A row whose agent ran as a runtime thread opens the read-only thread view
  // (loaded on the first Open); a terminal row opens its terminal.
  let ThreadView = $state<Component<RuntimeThreadViewProps> | null>(null);
  let removedThreads = $state<Set<string>>(new Set());
  function toggleTerminal(sessionId: string | null | undefined, thread = false): void {
    if (!sessionId) return;
    if (thread && !ThreadView) {
      loadRuntimeThreadView().then(
        (m) => {
          ThreadView = m.default as Component<RuntimeThreadViewProps>;
        },
        (e) => toastError('Couldn’t open the conversation', e),
      );
    }
    const next = new Set(openTerminals);
    if (next.has(sessionId)) next.delete(sessionId);
    else next.add(sessionId);
    openTerminals = next;
  }

  // Which agent rows are expanded to show their individual findings.
  let agentExpanded: Record<string, boolean> = $state.raw({});
  function toggleAgent(name: string): void {
    agentExpanded = { ...agentExpanded, [name]: !agentExpanded[name] };
  }

  // Re-run a single agent (e.g. one whose prompt never landed). Kills its old
  // session and spawns a fresh one server-side; the parent resumes polling.
  let retrying: Record<number, boolean> = $state.raw({});
  async function retryAgent(index: number): Promise<void> {
    if (retrying[index]) return;
    retrying = { ...retrying, [index]: true };
    try {
      const r = await api.post<Review>(`/reviews/${review.id}/agents/${index}/retry`);
      onretried?.(r);
      toasts.info('Retrying agent…');
    } catch (e) {
      toastError('Couldn’t retry the agent', e);
    } finally {
      retrying = { ...retrying, [index]: false };
    }
  }

  // Re-run ONLY the summarize+persist stage from the stored per-agent findings
  // (cheap — no reviewer re-runs). Replaces the review's unposted draft
  // comments; the parent resumes polling via onretried.
  let retryingSummary = $state(false);
  async function retrySummarizer(): Promise<void> {
    if (retryingSummary) return;
    retryingSummary = true;
    try {
      const r = await api.post<Review>(`/reviews/${review.id}/summarizer/retry`);
      onretried?.(r);
      toasts.info('Re-running the summary…');
    } catch (e) {
      toastError('Couldn’t retry the summary', e);
    } finally {
      retryingSummary = false;
    }
  }

  // Stop a single running/waiting agent (server marks it error/"stopped by
  // user" — one click from a Retry) without cancelling the whole review.
  let stopping: Record<number, boolean> = $state.raw({});
  async function stopAgent(index: number): Promise<void> {
    if (stopping[index]) return;
    stopping = { ...stopping, [index]: true };
    try {
      const r = await api.post<Review>(`/reviews/${review.id}/agents/${index}/stop`);
      onretried?.(r);
      toasts.info('Agent stopped');
    } catch (e) {
      toastError('Couldn’t stop the agent', e);
    } finally {
      stopping = { ...stopping, [index]: false };
    }
  }

  /** Agent finding severity → the shared Badge tone. */
  const SEV_TONE: Record<string, BadgeTone> = { info: 'info', warn: 'warn', bug: 'bad' };
</script>

<div class="rp-agents" class:rp-agents-done={view === 'done'}>
  {#each rows as agent, i (agentRowKey(i, agent.name))}
    {@const rowKey = agentRowKey(i, agent.name)}
    {@const retryAction = agentRowRetryAction(i, rows.length, agent.status, view)}
    <div class="rp-agent card">
      <div class="rp-agent-top">
        <span class="rp-agent-name">{agent.name}</span>
        <span class="chip rp-agent-chip">{agent.provider}{agent.model ? ' · ' + agent.model : ''}</span>
        <span class="grow"></span>
        {#if agent.session_id}
          <button class="btn small ghost" onclick={() => toggleTerminal(agent.session_id, agent.thread)}>
            {openTerminals.has(agent.session_id) ? 'Hide' : 'Open'}
          </button>
        {/if}
        {#if canStopReviewAgent(i, rows.length, agent.status)}
          <button
            class="btn small ghost rp-stop-btn"
            disabled={stopping[i]}
            onclick={() => stopAgent(i)}
            title="Stop this agent (it stays retryable)"
          >
            {stopping[i] ? 'Stopping…' : 'Stop'}
          </button>
        {/if}
        {#if retryAction === 'retry-agent'}
          <!-- A single agent is retryable only once the whole review has settled:
               the run's end-of-review cleanup would delete a retried agent's
               files mid-read (the server answers 409 too). -->
          <button
            class="btn small ghost"
            disabled={retrying[i] || review.status === 'running'}
            onclick={() => retryAgent(i)}
            title={review.status === 'running' ? 'Re-run once the review has finished' : 'Re-run this agent'}
          >
            {retrying[i] ? 'Re-running…' : 'Re-run'}
          </button>
        {:else if retryAction === 'retry-summary'}
          <button
            class="btn small ghost"
            disabled={retryingSummary}
            onclick={retrySummarizer}
            title="Re-run only the summary over the agents' stored findings (replaces draft comments; approved/posted ones stay)"
          >
            {retryingSummary ? 'Re-running…' : 'Re-run summary'}
          </button>
        {/if}
        {#if agent.fallback}
          <span
            class="chip rp-fallback-chip"
            title={summaryFallbackTitle(summaryFallback(review.agents), 'this summary’s findings')}
          >
            fallback
          </span>
        {/if}
        {#if agent.score != null}
          <!-- The lens's own 0–10 rating (summarizer row: the verifier's overall). -->
          <span
            class="chip rp-score-chip"
            data-tone={agent.score >= 8 ? 'good' : agent.score >= 5 ? 'warn' : 'bad'}
            title={agent.score_reason || `${agent.name} score`}
          >
            {agent.score}/10
          </span>
        {/if}
        {#if agent.findings && agent.findings.length > 0}
          <button class="btn small ghost" onclick={() => toggleAgent(rowKey)}>
            {agentExpanded[rowKey]
              ? 'Hide'
              : `${plural(agent.findings.length, 'finding')}`}
          </button>
        {/if}
        <span class="rp-status-pill" data-status={agent.status}><StatusBadge status={runStatus(agent.status)} /></span>
      </div>
      {#if agent.note && (view === 'running' || agent.status !== 'done' || i === lastRetryable)}
        <!-- The summarizer's note ("N final comments" / fallback) stays visible
             when done — it's the only trace of what the summary stage did. An
             orchestrator row's note is long ("lenses 3/6 done · correctness ✓
             …"), so it doubles as the tooltip in a narrow panel. -->
        <p class="rp-agent-note" title={agent.note}>{agent.note}</p>
      {/if}
      {#if agent.status === 'waiting'}
        <p class="rp-agent-waiting">
          <Icon name="warning" size={12} /> This agent looks blocked on input. Click <strong>Open</strong> to view its session and
          respond (for example, approve folder access).
        </p>
      {/if}
      {#if agent.session_id && openTerminals.has(agent.session_id) && agent.thread}
        {#if removedThreads.has(agent.session_id)}
          <p class="rp-agent-gone">The conversation was removed after the review. Its findings are kept.</p>
        {:else if ThreadView}
          {@const sid = agent.session_id}
          <div class="rp-thread">
            <ThreadView
              sessionId={sid}
              workspaceId={workspaceId || ws.currentId || ''}
              readOnly
              hideEmbedBarWhenUnlinked
              onunavailable={() => (removedThreads = new Set([...removedThreads, sid]))}
            />
          </div>
        {/if}
      {:else if agent.session_id && openTerminals.has(agent.session_id)}
        <div class="rp-term">
          <!-- No {#key} here. Terminal retargets its WS internally when
               `sessionId` changes (no xterm/WS teardown — see Terminal's
               session-switch effect, commit e72edf78). Wrapping it in
               {#key agent.session_id} forced a full teardown + reconnect on
               every parent re-render; during a RUNNING review (the panel
               refetches `review` on every poll/bus tick) that became a ~90/sec
               WS reconnect storm, leaving a running agent's terminal stuck on
               "reconnecting". The {#each} is keyed by index+name, so the
               component instance is stable across refetches. -->
          <LazyTerminal sessionId={agent.session_id} preferDom resumeOnOpen={false} />
        </div>
      {/if}
      {#if agentExpanded[rowKey] && agent.findings}
        <ul class="rp-agent-findings">
          <!-- Keyed by location + index: an agent's raw findings carry no stable id (the
               fingerprint lives on the persisted ReviewFindingRow), and one agent can report
               the same text at two lines, so the body alone is not a unique key. -->
          {#each agent.findings as f, fi (`${f.path ?? ''}:${f.line ?? ''}:${fi}`)}
            <li class="rp-finding">
              <Badge tone={SEV_TONE[f.severity] ?? 'neutral'} label={severityLabel(f.severity)} />
              {#if f.path}<span class="mono rp-loc">{f.path}{f.line ? ':' + f.line : ''}</span>{/if}
              <span class="rp-finding-body">{f.body}</span>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/each}
</div>

<style>
  .rp-agents {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 4px;
  }
  .rp-agent {
    padding: 8px 12px;
  }
  .rp-agent-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .rp-agent-name {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .rp-agent-chip {
    font-size: var(--fs-xs);
  }
  .rp-fallback-chip {
    font-size: var(--fs-xs);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .rp-score-chip {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .rp-score-chip[data-tone='good'] { background: var(--success-soft); color: var(--success); }
  .rp-score-chip[data-tone='warn'] { background: var(--warning-soft); color: var(--warning); }
  .rp-score-chip[data-tone='bad'] { background: var(--danger-soft); color: var(--danger); }
  .rp-agent-note {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
  }

  /* Status pill: the shared StatusBadge (runStatus → one label/tone set);
     this wrapper is only the layout/test hook. */
  .rp-status-pill {
    display: inline-flex;
    align-items: center;
  }

  .rp-agent-waiting :global(svg) {
    vertical-align: -2px;
  }
  .rp-agent-waiting {
    margin: 6px 0 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--warning);
  }
  .rp-term {
    height: min(360px, 65vh);
    margin: 8px 0 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    overscroll-behavior: contain;
    background: var(--term-bg);
  }
  .rp-thread {
    height: min(420px, 65vh);
    margin: 8px 0 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .rp-agent-gone {
    margin: 6px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rp-agent-findings {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .rp-finding {
    display: flex;
    align-items: baseline;
    gap: 6px;
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .rp-finding-body {
    flex: 1;
    min-width: 0;
  }
  .rp-loc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 280px;
  }


  .grow { flex: 1; }
  .mono { font-family: var(--font-mono); }


  /* ── Mobile + tablet (≤1024px) ──────────────────────────────────────────────
     The per-agent header is a dense row of name + chip + Open/Retry/findings
     buttons + status pill — it already wraps, but on a phone we give the action
     buttons real touch height, let the agent name shrink/ellipsis instead of
     forcing the row wider, and cap the inline terminal so it fits a short
     viewport. The findings list body keeps its own min-width:0 so long text
     wraps within the card rather than pushing the page. */
  @media (max-width: 1024px) {
    .rp-agent { padding: 10px 12px; }
    .rp-agent-name {
      flex: 1 1 auto;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .rp-agent-top > button { min-block-size: var(--hit-min); }
  }
  @media (max-width: 640px) {
    .rp-loc { max-width: 100%; }
    .rp-term { height: min(280px, 60vh); }
  }
</style>
