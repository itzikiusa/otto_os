<script lang="ts">
  // What "Token breakdown" under the total opens to: the four token types, and
  // the providers whose terminal sessions cannot be counted.
  import { getNumberFormat } from '../../lib/intlCache';
  import type { UsageSummary } from '../../lib/api/usage.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { unmeasuredTerminalNote } from './providerCoverage';
  import { summaryParts, tokenSegs } from './tokenParts';

  let { summary }: { summary: UsageSummary } = $props();

  const INT_FMT = getNumberFormat();
  const parts = $derived(tokenSegs(summaryParts(summary)));
  /** Providers used here or installed whose terminal sessions leave no record. */
  const unmeasured = $derived(unmeasuredTerminalNote([...summary.providers.map((p) => p.provider), ...(auth.meta?.providers ?? [])]));
  const share = (pct: number): string => (pct > 0 && pct < 1 ? '<1' : Math.round(pct)) + '%';
</script>

<dl>
  {#each parts as part (part.id)}
    <div><dt>{part.label} <b>{share(part.pct)}</b></dt><dd>{Number.isFinite(part.v) ? INT_FMT.format(part.v) : 'Not reported'}</dd></div>
  {/each}
</dl>
{#if unmeasured}<p data-testid="usage-unmeasured-note">{unmeasured}</p>{/if}

<style>
  dl {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(124px, 1fr));
    gap: var(--sp-4);
    margin: var(--sp-3) 0 0;
    padding-block: var(--sp-4);
    border-block: 1px solid var(--separator);
  }
  p { margin: var(--sp-3) 0 0; line-height: 1.5; }
  dt b { font-weight: 500; }
  dd { margin: var(--sp-1) 0 0; font-size: var(--fs-m); font-weight: 500; color: var(--text); overflow-wrap: anywhere; }
</style>
