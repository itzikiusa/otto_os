<script lang="ts">
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import ReportControlsGuide from './ReportControlsGuide.svelte';

  let { invalidScope, acting, showSettings, scanNow }: {
    invalidScope: boolean;
    acting: boolean;
    showSettings: boolean;
    scanNow: () => void;
  } = $props();
</script>

<EmptyState variant="page" headingLevel={2} icon="shield" title="No security scans yet"
  body={invalidScope ? 'Choose repositories in Scan options to continue.' : 'Run a scan to review findings and build a project history.'}>
  <button type="button" class="btn primary" disabled={acting || invalidScope} onclick={scanNow}>Scan now</button>
  {#if !showSettings}<ReportControlsGuide />{/if}
</EmptyState>
