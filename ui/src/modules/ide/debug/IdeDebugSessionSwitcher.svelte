<script lang="ts">
  // The debug sessions of this IDE window, one chip each: name · language ·
  // state. A click shows a session (its stack, variables, console and paused
  // line); right-click restarts, stops or closes it. A session that stopped
  // while another one was paused is marked here instead of taking the view.
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { ide } from '../ideStore.svelte';
  import type { IdeDebugSessionItem } from './ideDebugSessions';

  const items = $derived(ide.debugHub.items);

  function openMenu(e: MouseEvent, s: IdeDebugSessionItem): void {
    e.preventDefault();
    const live = s.state !== 'exited';
    const menu: MenuItem[] = [
      { label: 'Show', disabled: s.selected, action: () => ide.debugHub.select(s.id) },
      { label: live ? 'Restart' : 'Debug again', icon: 'refresh', disabled: ide.collabIsGuest, action: () => void ide.debugHub.restart(s.id) },
      live
        ? { label: 'Stop', icon: 'stop', action: () => void ide.debugHub.stop(s.id) }
        : { label: 'Close', icon: 'x', action: () => ide.debugHub.close(s.id) },
    ];
    ctxMenu.show(e, menu);
  }
</script>

<div class="dss" role="group" aria-label="Debug sessions" data-testid="ide-debug-sessions">
  {#each items as s (s.id)}
    <button
      type="button"
      class="dss-chip"
      class:is-attention={s.attention}
      aria-pressed={s.selected}
      title={`${s.name} — ${s.language} · ${s.state}${s.attention ? ' (stopped, not shown yet)' : ''}`}
      onclick={() => ide.debugHub.select(s.id)}
      oncontextmenu={(e) => openMenu(e, s)}
      data-testid="ide-debug-session-chip"
    >
      <span class="dss-dot is-{s.state}" aria-hidden="true"></span>
      <span class="dss-name" dir="auto">{s.name}</span>
      <span class="dss-meta">{s.language} · {s.state}</span>
    </button>
  {/each}
</div>

<style>
  /* One row; it scrolls inside itself, never the page. */
  .dss {
    display: flex; gap: 4px; padding: 4px 8px; overflow-x: auto; flex-shrink: 0;
    border-block-end: 1px solid var(--border); background: var(--surface); scrollbar-width: thin;
  }
  .dss-chip {
    display: inline-flex; align-items: center; gap: 6px; flex-shrink: 0; max-inline-size: 240px;
    block-size: 24px; padding-inline: 8px; border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer;
  }
  .dss-chip:hover { background: var(--hover); color: var(--text); }
  .dss-chip[aria-pressed='true'] { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .dss-chip.is-attention { border-color: var(--warning); }
  .dss-name { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
  .dss-meta { white-space: nowrap; color: var(--text-dim); }
  .dss-dot { inline-size: 7px; block-size: 7px; border-radius: 50%; flex-shrink: 0; background: var(--text-dim); }
  .dss-dot.is-running { background: var(--success); }
  .dss-dot.is-starting { background: var(--info); }
  .dss-dot.is-paused { background: var(--warning); }
  /* Stacked (phone) layout: 44 px tap targets. */
  :global(.dbg-root.is-compact) .dss-chip { block-size: 44px; }
</style>
