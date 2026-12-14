<script lang="ts">
  import type { Snippet } from 'svelte';
  import { registry } from '../../../lib/commands.svelte';
  import { router } from '../../../lib/router.svelte';
  import type { SecurityFindingGroupModel } from './securityViewModel';
  let { reportId, visibleGroups, total, onMore, children }: {
    reportId?: string;
    visibleGroups: SecurityFindingGroupModel[];
    total: number;
    onMore: () => void;
    children: Snippet<[SecurityFindingGroupModel, typeof registerDraft]>;
  } = $props();
  const remaining = $derived(total - visibleGroups.length);
  let list = $state<HTMLUListElement>();

  // Only a single expanded occurrence registers. A late teardown must not
  // clear a replacement button mounted by a report refresh.
  let draftButton = $state<HTMLButtonElement>();
  function registerDraft(button: HTMLButtonElement) {
    draftButton = button;
    return () => { if (draftButton === button) draftButton = undefined; };
  }

  export function getDraftButton() {
    return draftButton;
  }

  export function focusFirst() {
    const target = list?.querySelector<HTMLButtonElement>('.sec-row-toggle');
    if (!target?.getClientRects().length || router.pendingTarget ||
        router.parts.join('/') !== 'ide/security' || target.closest('[inert], [aria-hidden="true"]')) return;
    target.focus();
  }

  // A voluntary keyboard jump across the report controls. Focus only the
  // disclosure. A result never opens, becomes checked or starts a draft here.
  $effect(() => {
    const id = reportId;
    if (!id || !list || !visibleGroups.length || router.parts.join('/') !== 'ide/security') return;
    const target = list.querySelector<HTMLButtonElement>('.sec-row-toggle');
    if (!target) return;
    let active = true;
    const unregister = registry.register('ide-report-results', [{
      id: 'ide.go-to-findings', title: 'Go to findings', group: 'Security',
      detail: 'Focus the first visible result',
      run: () => {
        if (active && reportId === id && list?.querySelector('.sec-row-toggle') === target) focusFirst();
      },
    }]);
    return () => { active = false; unregister(); };
  });
</script>

    <div class="sec-results">
      <div class="sec-columns" aria-hidden="true">
        <span>Priority</span><span>Finding and location</span><span>Evidence</span><span>Resolution</span>
      </div>
      <ul class="sec-groups" aria-label="Security findings" bind:this={list}>
        {#each visibleGroups as group (`${reportId}:${group.key}`)}
          {@render children(group, registerDraft)}
        {/each}
      </ul>
    </div>
    {#if remaining > 0}
      <div class="sec-more-wrap">
        <button type="button" class="btn small" onclick={onMore}>
          Show more findings ({remaining} more {remaining === 1 ? 'group' : 'groups'})
        </button>
      </div>
    {/if}

<style>
  .sec-results { container: findings / inline-size; min-inline-size: 0; }
  .sec-groups { list-style: none; margin: 0; padding: 0; }
  .sec-columns {
    display: grid;
    grid-template-columns: 90px minmax(0, 1fr) minmax(120px, 15%) minmax(112px, 14%) 18px;
    gap: var(--sp-5);
    background: var(--surface-2);
    border-block: 1px solid var(--border);
    padding: var(--sp-4);
    padding-inline-start: 40px;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 500;
  }
  @container findings (max-width: 800px) { .sec-columns { display: none; } }
  .sec-more-wrap { display: flex; justify-content: center; }
</style>
