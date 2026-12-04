<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { now } from '../../lib/stores/now.svelte';
  import { exitCodeHint, formatEventTime, type PodContainerDiag, type PodDiagnostics } from './podDiagnostics';

  interface Props {
    diag: PodDiagnostics;
    canLogs: boolean;
    onopenlogs: (container: string, previous: boolean) => void;
    onopenwarnings: () => void;
    oncopy: (text: string, what: string) => void;
  }
  let { diag, canLogs, onopenlogs, onopenwarnings, oncopy }: Props = $props();

  const issue = $derived(diag.primaryIssue);
  const issueTerm = $derived(issue ? (issue.lastTerminated ?? issue.terminated) : null);
  const issueHasPrevious = $derived(!!issue && (issue.restarts > 0 || !!issue.lastTerminated));
  const issueHint = $derived(issueTerm ? exitCodeHint(issueTerm.exitCode, issueTerm.reason, issueTerm.signal) : '');
  const issueTime = $derived(issueTerm?.finishedAt ? formatEventTime(issueTerm.finishedAt, now()) : null);
  const termMessage = $derived(issueTerm?.message || '');
  const waitMessage = $derived(issue?.waiting?.message || '');

  function stateTone(c: PodContainerDiag): 'ok' | 'warn' | 'bad' | 'info' | 'neutral' {
    if (c.stateKind === 'running') return c.ready ? 'ok' : 'info';
    if (c.stateKind === 'waiting') return /BackOff|Err|Invalid|Crash/i.test(c.stateLabel) ? 'bad' : 'warn';
    if (c.stateKind === 'terminated') return c.terminated?.exitCode === 0 ? 'neutral' : 'bad';
    return 'neutral';
  }
</script>

{#if issue}
  <section class="crash-card" aria-label="Container crash diagnostics" data-testid="k8s-pod-crash-callout">
    <div class="crash-head">
      <Icon name="warning" size={14} />
      <strong class="mono">{issue.name}</strong>
      {#if issue.waiting}
        <Badge tone="bad" label={issue.waiting.reason} />
      {:else if issueTerm?.reason}
        <Badge tone="bad" label={issueTerm.reason} />
      {/if}
      {#if issueTerm && (issueTerm.exitCode !== 0 || issueTerm.reason)}
        <span class="mono crash-meta">exit {issueTerm.exitCode}{#if issueTerm.signal} · sig {issueTerm.signal}{/if}</span>
      {/if}
      {#if issueTime}
        <span class="crash-time" title={issueTime.full}>{issueTime.rel}</span>
      {/if}
    </div>
    {#if issueHint}
      <div class="crash-hint">{issueHint}</div>
    {/if}
    {#if termMessage}
      <div class="crash-msg-wrap">
        <div class="crash-msg-col">
          <div class="crash-msg-lbl">Last exit message</div>
          <pre class="crash-msg mono">{termMessage}</pre>
        </div>
        <button type="button" class="icon-btn" onclick={() => oncopy(termMessage, 'termination message')} aria-label="Copy termination message" title="Copy termination message"><Icon name="copy" size={12} /></button>
      </div>
    {:else if issueTerm}
      <div class="crash-empty">Kubernetes recorded no termination message — inspect {issueHasPrevious ? 'Previous logs' : 'Current logs'} to see what the process printed before exiting.</div>
    {/if}
    {#if waitMessage && waitMessage !== termMessage}
      <div class="crash-msg-wrap">
        <div class="crash-msg-col">
          <div class="crash-msg-lbl">Current state ({issue.waiting?.reason || 'Waiting'})</div>
          <pre class="crash-msg mono">{waitMessage}</pre>
        </div>
        <button type="button" class="icon-btn" onclick={() => oncopy(waitMessage, 'waiting message')} aria-label="Copy waiting message" title="Copy waiting message"><Icon name="copy" size={12} /></button>
      </div>
    {/if}
    <div class="crash-actions">
      {#if canLogs && issueHasPrevious}
        <button type="button" class="btn small primary" onclick={() => onopenlogs(issue.name, true)} data-testid="k8s-pod-prev-logs">
          <Icon name="file" size={12} /> Previous logs
        </button>
      {/if}
      {#if canLogs}
        <button type="button" class="btn small" class:primary={!issueHasPrevious} onclick={() => onopenlogs(issue.name, false)}>
          <Icon name="file" size={12} /> Current logs
        </button>
      {/if}
      <button type="button" class="btn small ghost" onclick={onopenwarnings} data-testid="k8s-pod-warnings-btn">
        <Icon name="warning" size={12} /> Warning events
      </button>
    </div>
  </section>
{/if}

{#if diag.unhealthyConditions.length}
  <section class="sec" aria-label="Unhealthy pod conditions">
    <div class="sec-title">Unhealthy conditions</div>
    <div class="conds">
      {#each diag.unhealthyConditions as c (c.type)}
        <div class="cond-row">
          <Badge tone="warn" label="{c.type}: {c.status}" />
          {#if c.reason}<span class="mono cond-reason">{c.reason}</span>{/if}
          {#if c.message}<span class="cond-msg">{c.message}</span>{/if}
        </div>
      {/each}
    </div>
  </section>
{/if}

{#if diag.containers.length}
  <section class="sec" aria-label="Containers" data-testid="k8s-pod-containers">
    <div class="sec-title">Containers ({diag.containers.length})</div>
    <div class="ctrs">
      {#each diag.containers as c (c.name)}
        {@const term = c.terminated ?? c.lastTerminated}
        <div class="ctr-row">
          <div class="ctr-top">
            <span class="ctr-name mono" title={c.name}>{c.init ? `init: ${c.name}` : c.name}</span>
            <Badge tone={stateTone(c)} label={c.stateLabel} dot />
            {#if c.restarts > 0}
              <span class="ctr-restarts mono" title={term ? `${term.reason || 'Terminated'} · exit ${term.exitCode}` : `${c.restarts} restarts`}>
                {c.restarts} {c.restarts === 1 ? 'restart' : 'restarts'}
              </span>
            {/if}
            <span class="spacer"></span>
            {#if canLogs && (c.restarts > 0 || !!c.lastTerminated)}
              <button type="button" class="btn small ghost" onclick={() => onopenlogs(c.name, true)} title="Previous container logs for {c.name}">Prev logs</button>
            {/if}
            {#if canLogs}
              <button type="button" class="icon-btn" onclick={() => onopenlogs(c.name, false)} aria-label="Logs for {c.name}" title="Logs for {c.name}"><Icon name="file" size={12} /></button>
            {/if}
          </div>
          {#if term && (term.exitCode !== 0 || term.reason)}
            {@const t = term.finishedAt ? formatEventTime(term.finishedAt, now()) : null}
            <div class="ctr-sub mono">
              Last exit: {term.reason || 'Terminated'} (code {term.exitCode}{#if term.signal}, sig {term.signal}{/if}){#if t} · <span title={t.full}>{t.rel}</span>{/if}
            </div>
          {/if}
        </div>
      {/each}
    </div>
  </section>
{/if}

<style>
  .crash-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--border));
    background: var(--danger-soft);
    font-size: var(--fs-s);
  }
  .crash-head {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    color: var(--danger);
  }
  .crash-meta {
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .crash-time {
    margin-inline-start: auto;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .crash-hint {
    color: var(--text);
    font-size: var(--fs-s);
  }
  .crash-msg-wrap {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .crash-msg-col {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .crash-msg-lbl {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .crash-msg {
    flex: 1;
    min-width: 0;
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 120px;
    overflow: auto;
    user-select: text;
  }
  .crash-empty {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .crash-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .sec {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sec-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .conds,
  .ctrs {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .cond-row {
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex-wrap: wrap;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 35%, var(--border));
    font-size: var(--fs-s);
  }
  .cond-reason {
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .cond-msg {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .ctr-row {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .ctr-top {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .ctr-name {
    font-weight: 600;
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ctr-restarts {
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .ctr-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
