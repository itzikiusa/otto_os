<script lang="ts">
  // The inspector's Versions view: newest first, Compare and Restore on every
  // older version, Show older. The editor owns the reads and the restore.
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { WorkflowVersionSummary } from '../../../lib/api/types';
  import { rel } from '../../../lib/stores/now.svelte';

  interface Props {
    versions: readonly WorkflowVersionSummary[] | null;
    error: string | null;
    moreError: string | null;
    more: boolean;
    loadingMore: boolean;
    current: number | undefined;
    saving: boolean;
    onretry: () => void;
    onolder: () => void;
    oncompare: (v: number) => void;
    onrestore: (v: number) => void;
  }
  let { versions, error, moreError, more, loadingMore, current, saving, onretry, onolder, oncompare, onrestore }: Props = $props();
</script>

<LoadState what="the versions" variant="compact" loading={!versions && !error} {error} {onretry}>
  <ol class="ed-versions">
    {#each versions ?? [] as v (v.id)}
      <li>
        <span>Version {v.version}{v.note ? ` · ${v.note}` : ''}<span class="ed-vdim">{' · '}{rel(v.created_at)}</span></span>
        {#if v.version !== current}
          <span class="ed-vacts">
            <button type="button" class="btn small ghost" onclick={() => oncompare(v.version)}>Compare</button>
            <button type="button" class="btn small ghost" disabled={saving} onclick={() => onrestore(v.version)}>Restore</button>
          </span>
        {/if}
      </li>
    {/each}
  </ol>
  {#if moreError}
    <LoadState what="older versions" variant="compact" error={moreError} onretry={onolder} />
  {/if}
  {#if more && versions?.length}
    <button type="button" class="btn small ghost" disabled={loadingMore} onclick={onolder}>
      {loadingMore ? 'Loading older…' : 'Show older'}
    </button>
  {/if}
</LoadState>

<style>
  .ed-versions { list-style: none; margin: 0; padding: 0; }
  .ed-versions li { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); padding: 6px 0; border-block-end: 1px solid var(--border); font-size: var(--fs-s); }
  .ed-vacts { display: inline-flex; align-items: center; gap: var(--sp-1); flex: none; }
  .ed-vdim { color: var(--text-dim); }
</style>
