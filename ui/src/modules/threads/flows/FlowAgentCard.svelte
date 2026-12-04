<script lang="ts">
  // One flow agent: who it is, its status (incl. waiting for the heavy lock or
  // stalled), agent · model, lens, active vs lock-wait time, what it is doing
  // now, and a jump into its thread.
  import type { ThreadFlowAgent } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { FLOW_ROLES, agentMeta, durationLabel } from './flowModel';
  import { openFlowThread } from './flowNav';
  import { harnessLabel, modelLabel } from './flowProviders';

  let { a }: { a: ThreadFlowAgent } = $props();
  const ROLE: Record<string, string> = { conductor: 'Conductor', scanner: 'Scanner', ...Object.fromEntries(FLOW_ROLES.map((r) => [r.role, r.label])) };
  const role = $derived(ROLE[a.role] ?? a.role.replace(/_/g, ' '));
</script>

<li class="fac" data-testid="flow-agent-{a.id}" data-status={a.status}>
  <div class="fac-row">
    <strong class="ellipsis" title={a.label}>{a.label}</strong>
    <FlowBadge meta={agentMeta(a.status)} testid="flow-agent-status-{a.id}" />
  </div>
  <div class="fac-meta">
    {#if role.toLowerCase() !== a.label.toLowerCase()}<span>{role}</span>{/if}
    <span>{harnessLabel(a.provider)}{a.model ? ` · ${modelLabel(a.provider, a.model)}` : ''}</span>
    {#if a.lens}<span>{a.lens}</span>{/if}
    <span title="Active time vs heavy-lock wait">{durationLabel(a.active_secs)} active{a.lock_wait_secs || a.status === 'waiting_lock' ? ` · ${durationLabel(a.lock_wait_secs)} lock wait` : ''}</span>
  </div>
  {#if a.activity}<p class="fac-act ellipsis" dir="auto" title={a.activity}>{a.activity}</p>{/if}
  {#if a.session_id}
    {@const sid = a.session_id}
    <button type="button" class="fac-link" data-testid="flow-agent-open-{a.id}" onclick={() => void openFlowThread(sid)}>
      <Icon name="external" size={12} />Open thread
    </button>
  {/if}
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
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .fac-link {
    align-self: flex-start;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .fac-link:hover {
    text-decoration: underline;
  }
  @media (pointer: coarse) {
    .fac-link {
      min-block-size: 44px;
    }
  }
</style>
