<script lang="ts">
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../../lib/loadError';
  let { from, to }: {from:string;to:string} = $props();
  let loading = $state(false);
  let result = $state('');
  let error = $state('');
  async function read() {
    loading = true;
    error = '';
    try {
      const { promotionHistory, forgetArgoLinks } = await import('../../argocd/argoLinks');
      forgetArgoLinks();
      const match = await promotionHistory(from,to);
      result = match ? match.revision.slice(0,12) + ' · ' + from + ' #' + match.from + ' → ' + to + ' #' + match.to +
        ' · ' + Math.floor(match.minutes/60) + 'h ' + match.minutes%60 + 'm between deployments' : 'No shared revision in deployment history.';
    } catch(e) { error = loadErrorText(e); }
    finally { loading = false; }
  }
</script>
<div class="promotion">
  {#if error}<LoadState variant="compact" what="deployment history" {error} empty onretry={read} />
  {:else}
    <button type="button" class="btn small" disabled={loading} onclick={read}>{loading ? 'Reading…' : 'Compare deployment times'}</button>
  {/if}
  <span aria-live="polite">{result}</span>
</div>
<style>
  .promotion { display:flex; flex-wrap:wrap; align-items:center; gap:8px; padding:8px 12px; overflow-wrap:anywhere; font-size:var(--fs-s); }
</style>
