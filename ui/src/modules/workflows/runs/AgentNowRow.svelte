<script lang="ts">
  // One agent at work, as a row: provider · name · what it is doing · its
  // time against its limit · "Quiet for 4m" (warning, glyph and words) · why
  // the engine holds it. A button: it focuses that agent. Generic (plain
  // props) so the shared run components can adopt it later.
  import Icon from '../../../lib/components/Icon.svelte';
  import ProviderIcon from '../../../lib/components/ProviderIcon.svelte';

  interface Props {
    label: string;
    /** The step a sub-agent belongs to ("in Review"). */
    context?: string | null;
    provider?: string | null;
    activity?: string;
    time?: string;
    /** "Quiet for 4m", or '' when it is not quiet. */
    quiet?: string;
    hold?: string | null;
    needsYou?: boolean;
    active?: boolean;
    onclick: () => void;
  }
  let { label, context = null, provider = null, activity = '', time = '', quiet = '', hold = null, needsYou = false, active = false, onclick }: Props = $props();
</script>

<button type="button" class="agent" class:on={active} aria-current={active ? 'true' : undefined} data-testid="wf-now-agent" data-quiet={quiet ? 'true' : undefined} {onclick}>
  {#if provider}<ProviderIcon {provider} size={14} />{:else}<span class="dot" aria-hidden="true"></span>{/if}
  <span class="main">
    <span class="l1">
      <span class="name ellipsis" dir="auto">{label}{#if context}<span class="ctx">{' · '}{context}</span>{/if}</span>
      {#if time}<span class="time">{time}</span>{/if}
    </span>
    {#if needsYou}
      <span class="l2 warn"><Icon name="warning" size={12} />Needs you{activity ? ` — ${activity}` : ''}</span>
    {:else if activity}
      <span class="l2 ellipsis" dir="auto" title={activity}>{activity}</span>
    {/if}
    {#if quiet}<span class="l2 warn" data-testid="wf-quiet"><Icon name="clock" size={12} />{quiet}{hold ? ` — ${hold}` : ''}</span>
    {:else if hold}<span class="l2" dir="auto">{hold}</span>{/if}
  </span>
</button>

<style>
  .agent {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    inline-size: 100%;
    min-inline-size: 0;
    padding: var(--sp-2) var(--sp-3);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .agent :global(svg) { flex: none; }
  .agent > :global(:first-child) { margin-block-start: 2px; }
  .agent:hover { background: var(--hover); }
  .agent.on { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .agent.on .name { font-weight: 600; }
  .dot { flex: none; inline-size: 7px; block-size: 7px; margin: 4px 4px 0; border-radius: 50%; background: var(--info); }
  .main { display: flex; flex-direction: column; gap: 1px; flex: 1; min-inline-size: 0; }
  .l1 { display: flex; align-items: baseline; gap: var(--sp-3); min-inline-size: 0; }
  .name { flex: 1; min-inline-size: 0; font-weight: 500; }
  .ctx { font-weight: 400; color: var(--text-dim); }
  .time { flex: none; font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .l2 { display: flex; align-items: center; gap: var(--sp-1); min-inline-size: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .l2.ellipsis { display: block; }
  .l2.warn { color: var(--warning); }
  @media (pointer: coarse) {
    .agent { min-block-size: 44px; }
  }
</style>
