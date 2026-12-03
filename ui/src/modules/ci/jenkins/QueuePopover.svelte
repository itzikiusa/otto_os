<script lang="ts">
  // The queue / agents popover the list pane's strip opens (design §3):
  // what is waiting and why ("Waiting for next available executor on
  // ‘linux’"), and every agent with its state. Anchored above the strip,
  // clamped into the window, height capped against window.innerHeight;
  // Esc, an outside click and Close return focus to the strip.
  import { untrack } from 'svelte';
  import { dialogFocus } from '../../../lib/dialogFocus';
  import { ui } from '../../../lib/stores/ui.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { JenkinsStatus } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';

  interface Props {
    status: JenkinsStatus | null;
    error?: string;
    onretry?: () => void;
    anchor: HTMLElement;
    onclose: () => void;
  }
  let { status, error = '', onretry, anchor, onclose }: Props = $props();

  const W = 340;
  let el = $state<HTMLDivElement | null>(null);
  let x = $state(8);
  let y = $state(8);
  let maxH = $state(320);
  $effect(() => {
    void status;
    void error;
    const r = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const w = Math.min(W, vw - 16);
    x = Math.max(8, Math.min(r.left, vw - w - 8));
    maxH = Math.max(160, Math.min(480, vh - 16));
    requestAnimationFrame(() => {
      const h = el?.offsetHeight ?? 0;
      // Above the strip when it fits, else below it, else clamped at the top.
      const above = r.top - h - 6;
      y = above >= 8 ? above : Math.max(8, Math.min(r.bottom + 6, vh - h - 8));
    });
  });
  $effect(() => {
    untrack(() => ui.pushModal());
    return () => untrack(() => ui.popModal());
  });
  const online = $derived(status ? status.agents.agents.filter((a) => !a.offline).length : 0);
</script>

<button type="button" class="pop-backdrop" aria-label="Close" onclick={onclose}></button>
<div class="pop" role="dialog" aria-modal="true" aria-label="Queue and agents" use:dialogFocus={onclose} bind:this={el} style="left: {x}px; top: {y}px; max-height: {maxH}px;" data-testid="jk-queue-popover">
  <header class="pop-head">
    <h2>{status ? `Queue ${status.queue.length}` : 'Queue and agents'}</h2>
    <button type="button" class="icon-btn" aria-label="Close" title="Close" onclick={onclose}><Icon name="x" size={14} /></button>
  </header>
  {#if error}
    <div class="pop-err">
      <LoadState variant="compact" what="queue and agents" {error} empty={!status} {onretry} />
    </div>
  {/if}
  {#if status}
    {#if status.queue.length === 0}
      <p class="none">Nothing is waiting.</p>
    {:else}
      <ul>
        {#each status.queue as q (q.id)}
          <li>
            <span class="name">{q.task}</span>
            <span class="why">{q.why ?? 'Waiting'}{q.stuck ? ' · stuck' : q.blocked ? ' · blocked' : ''}</span>
          </li>
        {/each}
      </ul>
    {/if}
    <h2 class="sub">Agents {online}/{status.agents.agents.length} online · {status.agents.busy_executors}/{status.agents.total_executors} executors busy</h2>
    <ul>
      {#each status.agents.agents as a (a.name)}
        <li>
          <span class="name">{a.name}</span>
          <span class="why" class:bad={a.offline}>
            {a.offline ? (a.temporarily_offline ? 'Marked offline' : 'Offline') : a.idle ? 'Idle' : 'Busy'} · {plural(a.executors, 'executor')}{a.labels.length ? ` · ${a.labels.join(', ')}` : ''}{a.offline_reason ? ` · ${a.offline_reason}` : ''}
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .pop-backdrop {
    position: fixed;
    inset: 0;
    z-index: var(--z-popover-backdrop);
    background: transparent;
    border: 0;
    padding: 0;
    cursor: default;
  }
  .pop {
    position: fixed;
    z-index: var(--z-popover);
    width: min(340px, calc(100vw - 16px));
    overflow-y: auto;
    padding: 8px 12px 10px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
  }
  .pop-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .pop-err {
    margin-block: 6px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .sub {
    margin-top: 10px;
  }
  ul {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
  }
  li {
    display: flex;
    flex-direction: column;
    padding: 4px 0;
    border-bottom: 1px solid var(--separator);
  }
  li:last-child {
    border-bottom: 0;
  }
  .name {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .why,
  .none {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .none {
    margin: 4px 0 0;
  }
  .why.bad {
    color: var(--danger);
  }
</style>
