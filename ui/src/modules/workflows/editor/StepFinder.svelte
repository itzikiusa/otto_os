<script lang="ts">
  // Follow the same layer order as the canvas, including disconnected steps.
  import type { WorkflowNode } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import type { Layout } from './autoLayout';
  import { nodeIcon } from './nodeSummary';

  interface Props {
    layout: Layout;
    byId: ReadonlyMap<string, WorkflowNode>;
    selectedId: string | null;
    invalid: Record<string, string>;
    onjump: (id: string) => void;
  }
  let { layout, byId, selectedId, invalid, onjump }: Props = $props();
  const active = usePageActive();
  const ids = $derived([...layout.layers.flat(), ...layout.loose]);
  const index = $derived(selectedId ? ids.indexOf(selectedId) : -1);
  const selected = $derived(selectedId ? byId.get(selectedId) : undefined);
  let trigger: HTMLButtonElement;

  function jump() {
    if (!trigger?.isConnected || !ids.length) return;
    const loose = new Set(layout.loose);
    ctxMenu.showAt(trigger, ids.map((id, i) => {
      const n = byId.get(id)!;
      return {
        label: n.name || n.kind, icon: invalid[id] ? 'warning' as const : nodeIcon(n.kind),
        checked: id === selectedId, hint: loose.has(id) ? 'Not connected' : String(i + 1),
        title: invalid[id] || n.name, searchText: n.kind + ' ' + id,
        action: () => { if (byId.has(id)) onjump(id); },
      };
    }), { filter: true, filterPlaceholder: 'Find a step by name or type', wide: true });
  }

  function shortcut(e: KeyboardEvent) {
    if (e.key !== '/' || e.defaultPrevented || e.metaKey || e.altKey || e.ctrlKey || e.isComposing || !active()) return;
    if (e.target instanceof Element && e.target.closest('input,textarea,select,[contenteditable]')) return;
    if (document.querySelector('[role="dialog"][aria-modal="true"],.ctx-menu')) return;
    e.preventDefault();
    jump();
  }
</script>

<svelte:window onkeydown={shortcut} />

<nav aria-label="Workflow steps">
  <button type="button" class="btn ghost jump" bind:this={trigger} aria-keyshortcuts="/" aria-label="Jump to step"
    title="Jump to step (/)" onclick={jump} disabled={!ids.length}>
    <Icon name="search" size={14} />
    <span class="ellipsis" dir="auto">{selected?.name || selected?.kind || 'Jump to step…'}</span>
    <kbd>/</kbd>
  </button>
  <span class="position" aria-live="polite">{index < 0 ? '' : (index + 1) + ' of ' + ids.length}</span>
  <button type="button" class="icon-btn step-nav" aria-label="Previous step" title="Previous step"
    disabled={index <= 0} onclick={() => onjump(ids[index - 1])}><Icon name="chevronUp" size={14} /></button>
  <button type="button" class="icon-btn step-nav" aria-label="Next step" title="Next step"
    disabled={index + 1 >= ids.length} onclick={() => onjump(ids[index + 1])}><Icon name="chevronDown" size={14} /></button>
</nav>

<style>
  nav {
    display: flex; align-items: center; padding: var(--sp-2) var(--sp-4); gap: var(--sp-2);
    border-block-end: 1px solid var(--separator); background: var(--surface); color: var(--text-dim);
  }
  .jump { min-inline-size: 0; }
  .position { margin-inline-start: auto; white-space: nowrap; font-size: var(--fs-s); font-variant-numeric: tabular-nums; }
  .step-nav { inline-size: 30px; block-size: 30px; flex: none; }
  @media (pointer: coarse) { nav button { min-inline-size: 44px; min-block-size: 44px; } kbd { display: none; } }
</style>
