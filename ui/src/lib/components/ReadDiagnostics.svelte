<script lang="ts">
  import type { ReadIssue } from '../readIssue';
  import { showReadDiagnostics } from '../showReadDiagnostics';

  let { issue, stale }: { issue: ReadIssue; stale: boolean } = $props();
</script>

<button type="button" class="btn small ghost ls-info" aria-label="Review diagnostics"
  onclick={() => showReadDiagnostics(issue, stale)}>Diagnostics</button>

<style>
  @media (max-width: 640px), (pointer: coarse) {
    button { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
