<script lang="ts">
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import { requestClickHouseInstall } from './clickhouseInstall';

  let { admin, canView }: { admin: boolean; canView: boolean } = $props();
  let chPath = $state('');
  $effect(() => {
    if (usage.status && !chPath) chPath = usage.status.binary ?? '';
  });
</script>

{#if !canView}
  <EmptyState variant="page" icon="chart" title="You don’t have access to usage" body="Token and cost history is visible to people granted Usage. Ask whoever set up this Otto for access." />
{:else if !admin}
  <EmptyState variant="page" icon="chart" title="Usage tracking isn’t set up" body="Otto records token usage once the root account sets up usage tracking." />
{:else}
  <!-- Engine not installed: the page's one CTA installs it; pointing at an
       existing binary is the quiet secondary path. -->
  <EmptyState
    variant="page"
    icon="chart"
    title="Set up usage tracking"
    body="Otto keeps usage history in a local ClickHouse server on this Mac. Install it once and Otto manages it from then on."
    actionLabel={usage.installing ? 'Cancel download' : 'Install ClickHouse'}
    actionIcon={usage.installing ? 'x' : 'download'}
    onaction={() => void requestClickHouseInstall()}
  >
    <div class="install-alt">
      <label for="ch-path">Or use a ClickHouse binary you already have</label>
      <div class="path-input">
        <PathField bind:value={chPath} files><input dir="ltr" id="ch-path" class="input mono" placeholder="/usr/local/bin/clickhouse" bind:value={chPath} spellcheck="false" /></PathField>
        <button class="btn" disabled={usage.saving || usage.installing || chPath.trim() === ''} title={chPath.trim() === '' ? 'Enter the path to a clickhouse binary first' : 'Use this binary'} onclick={() => usage.saveConfig({ enabled: true, clickhouse_path: chPath.trim() })}>
          {usage.saving ? 'Saving…' : 'Use binary'}
        </button>
      </div>
      {#if usage.status?.binary}<span class="dim small">Detected: <span class="mono">{usage.status.binary}</span></span>{/if}
    </div>
  </EmptyState>
{/if}

<style>
  /* Not-installed page: the secondary "use an existing binary" path under the
     EmptyState's one CTA. */
  .install-alt {
    width: min(460px, 100%);
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    text-align: start;
    margin-top: var(--sp-5);
    padding-top: var(--sp-6);
    border-top: 1px solid var(--separator);
  }
  .install-alt label {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .path-input {
    display: flex;
    gap: var(--sp-4);
  }
  .path-input > :global(:first-child) {
    flex: 1;
    min-width: 0;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
</style>
