<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  let { index, label, kind, active, onmenu, onclose }: {
    index: number;
    label: string | undefined;
    kind: 'connection' | 'cluster' | 'terminal';
    active: boolean;
    onmenu: (event: MouseEvent) => void;
    onclose: () => void;
  } = $props();
</script>

<div class="conn-tab-actions" class:active style:grid-column={index + 1} role="group" aria-label="Actions for {label}">
  <button class="conn-tab-more" onclick={onmenu} aria-haspopup="menu" aria-label="More actions for {label}" title="More actions for {label}"><Icon name="more" size={12} /></button>
  <button class="conn-tab-close" onclick={onclose} aria-label="Close {kind} tab {label}" title="Close {kind} tab {label}"><Icon name="x" size={12} /></button>
</div>

<style>
  .conn-tab-actions {
    grid-row: 1;
    justify-self: end;
    margin-inline-end: 4px;
    display: flex;
    opacity: 0;
    transition: opacity var(--dur-fast) ease-out;
  }
  .conn-tab-actions:global([data-clipped]):not(.active) { visibility: hidden; }
  .conn-tab-actions:is(.active, :global([data-hover]), :hover, :focus-within) { opacity: 1; }
  @media (hover: none), (pointer: coarse), (max-width: 1024px) {
    .conn-tab-actions { opacity: 1; }
  }
  button {
    display: grid;
    place-items: center;
    width: var(--control);
    height: var(--control);
    padding: 0;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  button:hover { background: var(--hover); color: var(--text); }
</style>
