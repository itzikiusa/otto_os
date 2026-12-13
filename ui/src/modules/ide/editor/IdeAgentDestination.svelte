<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { ide } from '../ideStore.svelte';

  let { onreturn, primary }: { onreturn: (line: number, col: number) => void; primary?: string } = $props();
  let highlighted = $state(false);
  $effect(() => {
    const dest = ide.agentDestination;
    if (!dest || dest.file !== primary) return;
    highlighted = true;
    const timer = setTimeout(() => (highlighted = false), 1800);
    return () => { clearTimeout(timer); highlighted = false; };
  });

  function returnFromLink(): void {
    const dest = ide.agentDestination;
    ide.agentDestination = null;
    if (!dest?.previous) return;
    if (dest.file === dest.previous) {
      onreturn(dest.source.line, dest.source.col);
    } else {
      // Switching without a line target restores CodeMirror’s saved selection.
      ide.activePath = dest.previous;
    }
  }

</script>

  {#if ide.agentDestination && ide.agentDestination.file === ide.activePath}
    {@const dest = ide.agentDestination}
    <div class="file-destination" class:highlighted>
      <span>Line {dest.line}</span>
      {#if dest.previous && ide.tabs.some(t => t.path === dest.previous)}
        <button type="button" class="btn small ghost dest-back" onclick={returnFromLink}>Back to {dest.previous.split('/').pop()}</button>
      {/if}
      <button type="button" class="icon-btn dest-dismiss" title="Dismiss" aria-label="Dismiss file location" onclick={() => ide.agentDestination = null}><Icon name="x" size={12} /></button>
    </div>
  {/if}

<style>
  .file-destination { display: flex; align-items: center; gap: var(--sp-2); padding-inline: var(--sp-2); color: var(--accent-text); background: var(--accent-soft); }
  .file-destination > span { flex-shrink: 0; }
  .dest-back { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dest-dismiss { margin-inline-start: auto; }
  .highlighted ~ :global(* .cm-line.cm-activeLine) { background-color: var(--accent-soft); outline: 1px solid var(--accent-line-strong); }
</style>
