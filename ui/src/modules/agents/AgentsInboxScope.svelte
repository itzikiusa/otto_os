<script lang="ts">
  // Above the Agents list: which workspaces it shows (with the workspace
  // switcher at its end), then the counts that filter it and what else waits.
  import ApprovalShortcut from '../../lib/components/ApprovalShortcut.svelte';
  import ComputerSelector from '../../lib/components/ComputerSelector.svelte';
  import SessionCounts, { type SessionStatusFilter } from '../../lib/components/side/SessionCounts.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import AgentsInboxWorkspace from './AgentsInboxWorkspace.svelte';

  let { counts, filter, onfilter, onremoved }: {
    counts: Record<SessionStatusFilter, number>;
    filter: SessionStatusFilter | null;
    onfilter: (next: SessionStatusFilter | null) => void;
    /** Opens the removed workspaces. */
    onremoved: () => void;
  } = $props();
  const several = $derived(!!ws.current && ws.workspaces.length > 1);
</script>

<div class="scope">
  <div class="where">
    {#if several && ws.current}
      <div class="segmented" role="group" aria-label="Workspaces shown" data-testid="agents-scope">
        <button type="button" aria-pressed={ws.allWorkspaces} onclick={() => ws.setAllWorkspaces(true)}>All workspaces</button>
        <button type="button" class="ellipsis" dir="auto" title="Only {ws.current.name}" aria-pressed={!ws.allWorkspaces} onclick={() => ws.setAllWorkspaces(false)}>{ws.current.name}</button>
      </div>
    {/if}
    <AgentsInboxWorkspace {onremoved} compact={several} />
  </div>
  <div class="more">
    <SessionCounts {counts} {filter} {onfilter} noun="sessions" testids={{ needs: 'agents-count-needs', working: 'agents-count-working' }} />
    {#if ws.current}<ApprovalShortcut />{/if}
    <ComputerSelector mode="sessions" />
  </div>
</div>

<style>
  .scope {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding-block-start: var(--sp-3);
  }
  .where { display: flex; align-items: center; gap: var(--sp-1); }
  .more { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .more > :global(.counts) { flex: 1; }
  .segmented { display: flex; flex: 1; min-inline-size: 0; }
  .segmented > button { flex: 1 1 auto; min-inline-size: 0; }
  .segmented > button:first-child { flex: 1 0 auto; }
  @media (pointer: coarse) {
    .segmented > button { min-block-size: 44px; }
  }
</style>
