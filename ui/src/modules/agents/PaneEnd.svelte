<script lang="ts">
  // The one button that ends what a pane shows. A pane's × only closes the view.
  let { label, onend }: { label: string; onend: () => void } = $props();
</script>

<button type="button" class="btn small ghost pane-end" title={label} aria-label={label} data-testid="pane-end"
  onmousedown={(e) => e.stopPropagation()} onclick={onend}>End</button>

<style>
  .pane-end { flex: none; }
  /* Under this the pane's ⋯ carries it alone. */
  @container pane (width < 320px) {
    .pane-end { display: none; }
  }
</style>
