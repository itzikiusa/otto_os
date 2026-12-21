<script lang="ts">
  // Modal presenting disputed and agreed claims between two selected agent
  // proposals with links back to their originating threads/turns (OT-03.14).
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { proposalCompare } from './proposalCompareStore.svelte';

  interface Props {
    onopenorigin?: (threadId: string, turnId: string) => void;
    onclose: () => void;
  }
  let { onopenorigin, onclose }: Props = $props();
  const cmp = $derived(proposalCompare.comparison);
</script>

{#if cmp}
  <Modal title="Compare proposals · {cmp.summary}" width={700} {onclose}>
    <div class="pc-body" data-testid="proposal-compare-modal">
      <div class="pc-meta">
        <span class="pc-chip">A: {cmp.proposalA.agentLabel} ({cmp.proposalA.turnId})</span>
        <span class="pc-chip">B: {cmp.proposalB.agentLabel} ({cmp.proposalB.turnId})</span>
        <button type="button" class="btn small ghost" onclick={() => { proposalCompare.clear(); onclose(); }}>Clear selection</button>
      </div>

      {#if cmp.disputed.length > 0}
        <section class="pc-sec" aria-label="Disputed claims" data-testid="proposal-compare-disputed">
          <h4 class="pc-heading"><Icon name="warning" size={13} /> Disputed claims ({cmp.disputed.length})</h4>
          <ul class="pc-list">
            {#each cmp.disputed as d, idx (`${idx}:${d.topic}`)}
              <li class="pc-dispute">
                <div class="pc-topic">{d.topic} · <span class="pc-reason">{d.disputeReason}</span></div>
                <div class="pc-pair">
                  <div class="pc-claim">
                    <div class="pc-claim-head">
                      <strong>{d.claimA.agentLabel}</strong>
                      <span class="pc-stance">{d.claimA.stance}</span>
                      {#if onopenorigin}
                        <button type="button" class="btn small ghost" onclick={() => onopenorigin(d.claimA.threadId, d.claimA.turnId)}>Open turn</button>
                      {/if}
                    </div>
                    <p dir="auto">{d.claimA.statement}</p>
                  </div>
                  <div class="pc-claim">
                    <div class="pc-claim-head">
                      <strong>{d.claimB.agentLabel}</strong>
                      <span class="pc-stance">{d.claimB.stance}</span>
                      {#if onopenorigin}
                        <button type="button" class="btn small ghost" onclick={() => onopenorigin(d.claimB.threadId, d.claimB.turnId)}>Open turn</button>
                      {/if}
                    </div>
                    <p dir="auto">{d.claimB.statement}</p>
                  </div>
                </div>
              </li>
            {/each}
          </ul>
        </section>
      {:else}
        <p class="pc-empty">No conflicting stances detected between the two selected answers.</p>
      {/if}

      {#if cmp.agreed.length > 0}
        <section class="pc-sec" aria-label="Agreed claims" data-testid="proposal-compare-agreed">
          <h4 class="pc-heading"><Icon name="check" size={13} /> Agreed ({cmp.agreed.length})</h4>
          <ul class="pc-list">
            {#each cmp.agreed as a, idx (`${idx}:${a.topic}`)}
              <li class="pc-agreed">
                <strong>{a.topic}:</strong> <span dir="auto">{a.claimA.statement}</span>
              </li>
            {/each}
          </ul>
        </section>
      {/if}
    </div>
  </Modal>
{/if}

<style>
  .pc-body { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  .pc-meta { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .pc-chip { padding: 2px 8px; border-radius: 999px; background: var(--surface-2); color: var(--text); }
  .pc-sec { display: flex; flex-direction: column; gap: 6px; }
  .pc-heading { margin: 0; display: flex; align-items: center; gap: 6px; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .pc-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 8px; }
  .pc-dispute { padding: 8px 10px; border: 1px solid var(--warning); border-radius: var(--radius-m); background: var(--warning-soft); display: flex; flex-direction: column; gap: 6px; }
  .pc-topic { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .pc-reason { font-weight: 400; color: var(--text-dim); }
  .pc-pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 8px; }
  .pc-claim { padding: 6px 8px; border-radius: var(--radius-s); background: var(--surface); font-size: var(--fs-s); }
  .pc-claim p { margin: 4px 0 0; color: var(--text); }
  .pc-claim-head { display: flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .pc-stance { padding: 2px 6px; border-radius: 999px; background: var(--surface-2); text-transform: capitalize; }
  .pc-agreed { padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); font-size: var(--fs-s); }
  .pc-empty { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
