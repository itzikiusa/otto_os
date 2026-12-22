<script lang="ts">
  // One flow agent: who it is, its status (incl. waiting for the heavy lock or
  // stalled), agent · model, lens, active vs lock-wait time, what it is doing
  // now, and a jump into its thread.
  import type { ThreadFlowAgent } from '../../../lib/api/types';
  import { agentTitle } from '../../../lib/components/run/runFormat';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { agentMeta, agentRole, durationLabel } from './flowModel';
  import { harnessLabel, modelLabel } from './flowProviders';

  let { a }: { a: ThreadFlowAgent } = $props();
  const role = $derived(agentRole(a));
  const title = $derived(agentTitle(a.label));
</script>

<li class="fac" data-testid="flow-agent-{a.id}" data-status={a.status}>
  <div class="fac-row">
    <strong class="ellipsis" {title}>{title}</strong>
    <FlowBadge meta={agentMeta(a.status)} testid="flow-agent-status-{a.id}" />
  </div>
  <div class="fac-meta">
    {#if !title.toLowerCase().includes(role.toLowerCase())}<span>{role}</span>{/if}
    <span>{harnessLabel(a.provider)}{a.model ? ` · ${modelLabel(a.provider, a.model)}` : ''}</span>
    {#if a.lens}<span>{a.lens}</span>{/if}
    <span title="Active time vs heavy-lock wait">{durationLabel(a.active_secs)} active{a.lock_wait_secs || a.status === 'waiting_lock' ? ` · ${durationLabel(a.lock_wait_secs)} lock wait` : ''}</span>
  </div>
  {#if a.activity}<p class="fac-act ellipsis" dir="auto" title={a.activity}>{a.activity}</p>{/if}
  {#if !a.finished_at && (a.quiet_secs ?? 0) >= 240}<p class="fac-act">Quiet for {Math.floor((a.quiet_secs ?? 0) / 60)}m</p>{/if}
  {#if a.last_message}<p class="fac-act ellipsis" dir="auto" title={a.last_message}>{a.last_message}</p>{/if}
  <FlowThreadLink sessionId={a.session_id} testid="flow-agent-open-{a.id}" />
</li>

<style>
  .fac {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .fac-row {
    display: flex;
    align-items: center;
    gap: 6px;
    justify-content: space-between;
    min-inline-size: 0;
  }
  .fac-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fac-act {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
</style>
