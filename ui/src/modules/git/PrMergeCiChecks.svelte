<script lang="ts">
  import type { PrChecksResp } from '../../lib/api/types';
  import { openExternal } from '../../lib/external';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';

  let { checks }: { checks: PrChecksResp } = $props();

  function checkRank(state: string): number {
    if (state === 'failure') return 0;
    if (state === 'pending') return 1;
    if (state === 'success') return 2;
    return 3;
  }
  const sortedChecks = $derived.by(() =>
    [...checks.checks].sort((a, b) => checkRank(a.state) - checkRank(b.state)),
  );

  function checkIcon(state: string): { icon: IconName; cls: string } {
    if (state === 'success') return { icon: 'check', cls: 'ok' };
    if (state === 'failure') return { icon: 'x', cls: 'bad' };
    if (state === 'skipped' || state === 'neutral') return { icon: 'dot', cls: 'dim' };
    // Anything else is still pending / in progress — waiting on CI.
    return { icon: 'clock', cls: 'warn' };
  }
</script>

<span class="checks">
  {#each sortedChecks as c, i (i)}
    {@const ic = checkIcon(c.state)}
    {#if c.url}
      <button
        class="check link {ic.cls}"
        title="{c.name} — {c.state}"
        onclick={() => void openExternal(c.url)}
      >
        <span class="glyph"><Icon name={ic.icon} size={12} /></span>{c.name}
      </button>
    {:else}
      <span class="check {ic.cls}" title="{c.name} — {c.state}">
        <span class="glyph"><Icon name={ic.icon} size={12} /></span>{c.name}
      </span>
    {/if}
  {/each}
</span>

<style>
  .checks {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .check {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .check.link {
    background: none;
    border: none;
    padding: 0;
    color: inherit;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .glyph {
    display: inline-flex;
    margin-inline-end: 2px;
  }
  .ok {
    color: var(--success);
  }
  .bad {
    color: var(--danger);
  }
  .warn {
    color: var(--warning);
  }
  .dim {
    color: var(--text-dim);
  }
</style>
