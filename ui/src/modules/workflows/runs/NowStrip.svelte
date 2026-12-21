<script lang="ts">
  // "Now": every agent at work in the run (runFollow.ts nowAgents) — a click
  // focuses one — and the Follow live switch: on, the pane follows the live
  // step (and holds still while you read); picking a step turns it off.
  import type { NowAgent } from './runFollow';
  import { quietWords } from './runFollow';
  import AgentNowRow from './AgentNowRow.svelte';

  interface Props {
    agents: readonly NowAgent[];
    follow: boolean;
    selected: { node: string; child: string | null };
    onfollow: (on: boolean) => void;
    onfocus: (nodeId: string, childId: string | null) => void;
  }
  let { agents, follow, selected, onfollow, onfocus }: Props = $props();
  const CAP = 6;
  let all = $state(false);
  const shown = $derived(all ? agents : agents.slice(0, CAP));
  const quiet = $derived(agents.filter((a) => a.quietMs != null).length);
</script>

<section class="now" aria-label="Agents at work" data-testid="wf-now">
  <div class="head">
    <span class="title">Now <span class="count">· {agents.length === 1 ? '1 agent working' : `${agents.length} agents working`}{quiet ? ` · ${quiet} quiet` : ''}</span></span>
    <button type="button" class="follow" class:on={follow} aria-pressed={follow} data-testid="wf-follow-live" title={follow ? 'The pane follows the live step' : 'Follow the live step again'} onclick={() => onfollow(!follow)}>
      <span class="sw" aria-hidden="true"></span>Follow live
    </button>
  </div>
  {#if agents.length}
    <ul class="list">
      {#each shown as a (a.key)}
        <li>
          <AgentNowRow label={a.label} context={a.stepName} provider={a.provider} activity={a.activity} time={a.time}
            quiet={a.quietMs != null ? quietWords(a.quietMs) : ''} hold={a.holdReason} needsYou={a.needsYou}
            active={!follow && selected.node === a.nodeId && selected.child === a.childId}
            onclick={() => onfocus(a.nodeId, a.childId)} />
        </li>
      {/each}
    </ul>
    {#if agents.length > CAP}
      <button type="button" class="more" aria-expanded={all} onclick={() => (all = !all)}>{all ? 'Show fewer' : `+${agents.length - CAP} more`}</button>
    {/if}
  {:else}
    <p class="none">No agent is working right now.</p>
  {/if}
</section>

<style>
  .now {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    min-inline-size: 0;
  }
  .head { display: flex; align-items: center; gap: var(--sp-3); padding-inline: var(--sp-3); }
  .title { flex: 1; min-inline-size: 0; font-size: var(--fs-s); font-weight: 600; }
  .count { font-weight: 400; color: var(--text-dim); }
  .follow {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    padding: 2px var(--sp-3);
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .follow:hover { background: var(--hover); color: var(--text); }
  .follow.on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .sw { inline-size: 7px; block-size: 7px; border-radius: 50%; border: 1px solid currentColor; }
  .follow.on .sw { background: var(--accent); border-color: var(--accent); }
  .list { display: flex; flex-direction: column; margin: 0; padding: 0; list-style: none; }
  .more { align-self: flex-start; margin-inline-start: var(--sp-3); padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-s); cursor: pointer; }
  .none { margin: 0; padding-inline: var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
  @media (pointer: coarse) {
    .follow { min-block-size: var(--hit-min); }
  }
</style>
