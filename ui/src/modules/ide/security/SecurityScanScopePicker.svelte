<script lang="ts">
  import { plural } from '../../../lib/plural';
  import { canonicalRoot, disambiguateRepoNames, uniqueCanonicalRoots } from './scopeReconcile';
  import { repoDisplayName } from './securityViewModel';

  interface Props {
    projectRoots: string[];
    activeProjectRoots: string[];
    selectedScanRoots: string[] | null;
    customScopeOpen: boolean;
    onScopeSelect: (value: string) => void;
    onToggleRoot: (root: string, checked: boolean) => void;
  }

  let {
    projectRoots,
    activeProjectRoots,
    selectedScanRoots = $bindable(),
    customScopeOpen = $bindable(),
    onScopeSelect,
    onToggleRoot,
  }: Props = $props();

  const uniqueRoots = $derived(uniqueCanonicalRoots(projectRoots));
  const activeSet = $derived(new Set(uniqueCanonicalRoots(activeProjectRoots)));
  const excludedCount = $derived(Math.max(0, uniqueRoots.length - activeSet.size));
  const rootLabels = $derived(disambiguateRepoNames(uniqueRoots));
  const labelFor = (root: string) => rootLabels.get(canonicalRoot(root)) ?? repoDisplayName(root);
  const validSelectedRoots = $derived(
    selectedScanRoots ? uniqueCanonicalRoots(selectedScanRoots).filter((r) => uniqueRoots.includes(r)) : null,
  );
  const scopeSelectValue = $derived(
    customScopeOpen
      ? '__custom__'
      : !validSelectedRoots
        ? '__all__'
        : validSelectedRoots.length === 1
          ? validSelectedRoots[0]
          : '__custom__',
  );
</script>

<div class="sec-scope-bar" data-testid="security-scan-scope">
  <label class="sec-inline-select">
    <span>Scan scope</span>
    <select
      aria-label="Scan scope"
      value={scopeSelectValue}
      onchange={(event) => onScopeSelect(event.currentTarget.value)}
    >
      <option value="__all__">
        Entire project ({plural(activeSet.size, 'active repo')}{excludedCount ? ` · ${excludedCount} excluded` : ''})
      </option>
      {#each uniqueRoots as root (root)}
        <option value={root}>Only {labelFor(root)}{activeSet.has(root) ? '' : ' (excluded)'}</option>
      {/each}
      <option value="__custom__">
        Custom repos{validSelectedRoots && validSelectedRoots.length > 1 ? ` (${validSelectedRoots.length} selected)` : '…'}
      </option>
    </select>
  </label>
  {#if validSelectedRoots}
    <button type="button" class="btn small ghost" onclick={() => { selectedScanRoots = null; customScopeOpen = false; }}>
      Reset to all
    </button>
  {/if}
</div>

{#if validSelectedRoots?.length === 0}
  <span class="sec-scope-title">Select at least one repository or reset to all.</span>
{/if}
{#if customScopeOpen}
  <div class="sec-custom-scope">
    <div class="sec-custom-scope-head">
      <span class="sec-scope-title">
        Choose repositories in this project ({validSelectedRoots?.length ?? 0} of {uniqueRoots.length}{excludedCount ? ` · ${excludedCount} excluded` : ''})
      </span>
      <div class="sec-inline-actions">
        <button type="button" class="btn small ghost" onclick={() => { selectedScanRoots = [...uniqueRoots]; }}>
          Select all
        </button>
        <button type="button" class="btn small ghost" onclick={() => { selectedScanRoots = uniqueRoots.filter((r) => activeSet.has(r)); }}>
          Active only
        </button>
        <button type="button" class="btn small ghost" disabled={!validSelectedRoots?.length} onclick={() => { customScopeOpen = false; }}>Done</button>
      </div>
    </div>
    <div class="sec-scope-grid">
      {#each uniqueRoots as root (root)}
        <label class="sec-check-inline" title={root}>
          <input
            type="checkbox"
            checked={Boolean(validSelectedRoots?.includes(root))}
            onchange={(event) => onToggleRoot(root, event.currentTarget.checked)}
          />
          <span>{labelFor(root)}{activeSet.has(root) ? '' : ' (excluded)'}</span>
        </label>
      {/each}
    </div>
  </div>
{/if}

<style>
  .sec-scope-bar,
  .sec-custom-scope-head,
  .sec-inline-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-custom-scope-head {
    justify-content: space-between;
  }
  .sec-inline-select {
    min-inline-size: 0; max-inline-size: 100%;
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-inline-select select {
    inline-size: auto;
    flex: 1 1 auto;
    max-inline-size: 100%;
    min-inline-size: 0;
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-3) var(--sp-4);
    font-size: var(--fs-s);
  }
  .sec-custom-scope {
    display: grid;
    gap: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-5);
  }
  .sec-scope-title {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
  }
  .sec-scope-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(170px, 1fr));
    gap: var(--sp-3);
  }
  .sec-check-inline {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-s);
    color: var(--text);
    padding-block: var(--sp-2);
  }
</style>
