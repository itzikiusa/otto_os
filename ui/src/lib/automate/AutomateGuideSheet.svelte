<script lang="ts">
  // "Which automation should I use?" opened from a page's ⋯ menu, where the
  // header has no room for AutomateGuideButton's own icon.
  import Modal from '../components/Modal.svelte';
  import AutomateGuide from '../components/LazyAutomateGuide.svelte';
  import type { AutomateModule } from '../components/AutomateGuide.svelte';

  let { current, onclose }: { current: AutomateModule; onclose: () => void } = $props();
</script>

<Modal title="Which automation should I use?" width={560} {onclose}>
  <AutomateGuide {current} open titled={false} onnavigate={onclose} />
</Modal>
