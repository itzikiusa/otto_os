<script lang="ts">
  import { inboxDensity } from '../lib/stores/inboxDensity.svelte';
  import { reading } from '../lib/reading.svelte';

  $effect(() => {
    const root = document.documentElement;
    root.toggleAttribute('data-quiet-motion', reading.reduced || reading.presenting);
    root.dataset.listDensity = inboxDensity.value;
    root.style.setProperty('--editor-scale', String(reading.code / 100));
    return () => {
      root.removeAttribute('data-quiet-motion');
      delete root.dataset.listDensity;
      root.style.removeProperty('--editor-scale');
    };
  });

</script>

<style>
  :global(html[data-quiet-motion] *), :global(html[data-quiet-motion] *::before), :global(html[data-quiet-motion] *::after) {
    animation: none !important;
    transition: none !important;
    scroll-behavior: auto !important;
  }
  :global(html[data-list-density='comfortable'] .side-row:not(.two-line) .side-row-main:not(.vlist *)) { min-block-size: 36px; }
  :global(html[data-list-density='comfortable'] .side-row.two-line .side-row-main:not(.vlist *)) { min-block-size: 56px; }
  :global(html[data-list-density='comfortable'] .navigator .nav-item) { min-block-size: 38px; }
  :global(html[data-list-density='comfortable'] .pal-item), :global(html[data-list-density='comfortable'] .fb .opt) { min-block-size: 38px; }
  @media (pointer: fine) and (min-width: 641px) {
    :global(html[data-list-density='compact'] .navigator .nav-item) { block-size: 28px; }
    :global(html[data-list-density='compact'] .pal-item:not(.expanded-result)) { block-size: 26px; }
    :global(html[data-list-density='compact'] .fb .opt) { min-block-size: 26px; }
    :global(html[data-list-density='compact'] .side-row:not(.two-line) .side-row-main:not(.vlist *)) { min-block-size: 26px; }
  }
</style>
