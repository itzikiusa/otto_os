<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';

  const { workspace, destination, folder, disabled, onclick }: {
    workspace: string;
    destination: string;
    folder: string;
    disabled: boolean;
    onclick: () => void;
  } = $props();
</script>

<button
  type="button"
  class="launch-target"
  data-testid="ns-target"
  title={`${destination} · ${workspace} · ${folder}`}
  aria-label={`Working folder for ${workspace}, ${folder}, ${destination}`}
  {disabled}
  {onclick}
>
  <span class="target-name"><Icon name="folder" size={12} /> {workspace} · {destination}</span>
  <span class="target-folder" dir="rtl"><bdi dir="ltr">{folder}</bdi></span>
</button>

<style>
  .launch-target {
    flex: 1 1 76px;
    min-inline-size: 0;
    max-inline-size: 100%;
    display: grid;
    align-content: center;
    gap: 2px;
    border: none;
    background: transparent;
    padding: 0;
    font: inherit;
    font-size: var(--fs-s);
    color: var(--text);
    text-align: start;
  }
  .launch-target:enabled { cursor: pointer; }
  .launch-target:enabled:hover { color: var(--accent-text); }
  .launch-target > span { min-inline-size: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .target-name { font-weight: 500; }
  /* Keep the folder name on screen, truncating ancestors first. */
  .target-folder { font-size: var(--fs-xs); color: var(--text-dim); text-align: match-parent; }
  :global(html[data-kb-short]) .launch-target { display: none; }
  @media (max-width: 640px) {
    .launch-target { flex-basis: 100%; }
  }
  @media (pointer: coarse), (max-width: 640px) {
    .launch-target { min-block-size: 44px; }
  }
</style>
