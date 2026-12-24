<script lang="ts">
  // The item page's right column: the agents working now (role · provider /
  // model · task, the live line, the last thing said, time against budget,
  // quiet / stalled honestly), one "Tell the lead…" box that steers the lead
  // (with "Rethink the plan"), and the activity log. With no live agent it is
  // a thin strip that opens the log on demand.
  import Icon from '../../lib/components/Icon.svelte';
  import AgentNowRow from '../../lib/components/run/AgentNowRow.svelte';
  import ActivityLog from '../../lib/components/run/ActivityLog.svelte';
  import { agentIsLive } from '../../lib/components/run/runFormat';
  import { openInThreads } from '../../lib/runtimeThreadPort';
  import { plural } from '../../lib/plural';
  import type { FactoryItemDetail } from '../../lib/api/types';
  import { isFinished } from './factoryModel';
  import { sendDirection } from './factoryActions';
  import FlowWaits from './flows/FlowWaits.svelte';
  import { longWaits } from './flows/flowWaits';

  let { item, canEdit }: { item: FactoryItemDetail; canEdit: boolean } = $props();
  const uid = $props.id();
  const live = $derived(item.agents.filter(agentIsLive));
  let opened = $state(false);
  /** A command Otto runs itself has no agent, and is work all the same. */
  const running = $derived(longWaits(item.waits, Date.now()).length > 0);
  const expanded = $derived(live.length > 0 || running || opened);

  let message = $state('');
  let rethink = $state(false);
  let sending = $state(false);
  async function send(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const text = message.trim();
    if (!text || sending) return;
    sending = true;
    try {
      if (await sendDirection(item.id, text, rethink)) {
        message = '';
        rethink = false;
      }
    } finally {
      sending = false;
    }
  }
</script>

{#if !expanded}
  <aside class="agents-strip" aria-label="Agents and activity" data-testid="agents-strip">
    <button type="button" class="icon-btn" aria-label="Show activity" title="Show activity ({plural(item.log.length, 'entry', 'entries')})" aria-expanded="false" onclick={() => (opened = true)}>
      <Icon name="panelOpen" size={16} />
    </button>
    <span class="strip-word">No agent working</span>
  </aside>
{:else}
  <aside class="agents-pane" aria-label="Agents and activity" data-testid="agents-pane">
    <header class="ap-head">
      <h2 class="ap-h">Agents now</h2>
      {#if !live.length && !running}
        <button type="button" class="icon-btn" aria-label="Hide activity" title="Hide activity" aria-expanded="true" onclick={() => (opened = false)}><Icon name="x" size={13} /></button>
      {/if}
    </header>
    {#if live.length}
      <div class="ap-agents">
        {#each live as a (a.id)}
          <AgentNowRow agent={a} onopen={openInThreads} />
        {/each}
      </div>
    {:else if !running}
      <p class="ap-none">No agent is working on this item right now.</p>
    {/if}
    {#if item.flow_run_id}<FlowWaits runId={item.flow_run_id} waits={item.waits} {canEdit} gated level={2} />{/if}
    {#if canEdit && !isFinished(item.state) && item.state !== 'queued'}
      <form class="ap-direct" onsubmit={send}>
        <label class="sr-only" for="{uid}-msg">Tell the lead</label>
        <textarea id="{uid}-msg" class="input grow" style:--min-rows={2} style:--max-rows={10} dir="auto" placeholder="Tell the lead…" bind:value={message} disabled={sending}
          onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) (e.currentTarget.form as HTMLFormElement | null)?.requestSubmit(); }}></textarea>
        <div class="ap-row">
          <label class="ap-check"><input type="checkbox" bind:checked={rethink} disabled={sending} /> Rethink the plan</label>
          <button type="submit" class="btn small" disabled={sending || !message.trim()}>Send</button>
        </div>
      </form>
    {/if}
    <h2 class="ap-h">Activity</h2>
    <ActivityLog entries={item.log} />
  </aside>
{/if}

<style>
  .agents-strip {
    inline-size: 44px;
    border-inline-start: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--sp-4);
    padding-block: var(--sp-5);
  }
  .strip-word {
    writing-mode: vertical-rl;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .agents-pane {
    inline-size: 300px;
    border-inline-start: 1px solid var(--separator);
    padding: var(--sp-6) var(--sp-5);
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    min-inline-size: 0;
  }
  .ap-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .ap-h {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .ap-agents {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .ap-none {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ap-direct {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .ap-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
  }
  .ap-check {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-s);
  }
  @container (max-width: 1000px) {
    .agents-pane,
    .agents-strip {
      inline-size: auto;
      border-inline-start: 0;
      border-block-start: 1px solid var(--separator);
    }
    .agents-strip {
      flex-direction: row;
      padding: var(--sp-3) var(--sp-4);
    }
    .strip-word {
      writing-mode: horizontal-tb;
    }
  }
</style>
