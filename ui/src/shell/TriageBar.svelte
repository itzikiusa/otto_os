<script lang="ts">
  // Global `⌘⇧A` Cross-Workspace Triage Bar: keyboard-first inbox over every
  // pending MCP approval and waiting agent session/thread across all workspaces.
  import { tick, untrack } from 'svelte';
  import { announceShown } from '../lib/announce.svelte';
  import ApprovalActions from '../lib/components/ApprovalActions.svelte';
  import Badge from '../lib/components/Badge.svelte';
  import DenySheet from '../lib/components/DenySheet.svelte';
  import EmptyState from '../lib/components/EmptyState.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import Modal from '../lib/components/Modal.svelte';
  import ProviderIcon from '../lib/components/ProviderIcon.svelte';
  import { liveQuery, EVENT_COMPLETE_SAFETY_MS } from '../lib/live';
  import { rel } from '../lib/stores/now.svelte';
  import type { McpApproval } from '../lib/api/types';
  import { triage } from './triage.svelte';
  import { resolveTriageSelection, triageKeyIntent, type TriageItem } from './triageModel';

  let selectedId = $state<string | null>(null);
  let allowAutoSelect = $state(true);
  let selectionLost = $state(false);
  let filter = $state<'all' | 'approvals' | 'waiting'>('all');
  let denyingApproval = $state<McpApproval | null>(null);
  let expandedArgs = $state<Record<string, boolean>>({});
  let triageEl = $state<HTMLDivElement | null>(null);
  let listEl = $state<HTMLUListElement | null>(null);

  const allItems = $derived(triage.items);
  const approvalCount = $derived(allItems.filter((i) => i.kind === 'approval').length);
  const waitingCount = $derived(allItems.length - approvalCount);
  const items = $derived(
    filter === 'approvals'
      ? allItems.filter((i) => i.kind === 'approval')
      : filter === 'waiting'
        ? allItems.filter((i) => i.kind !== 'approval')
        : allItems,
  );
  const resolved = $derived(resolveTriageSelection(items, selectedId, { allowAutoSelect }));
  const selectedIndex = $derived(resolved.index);
  const selectedItem = $derived(selectedIndex >= 0 ? items[selectedIndex] : undefined);

  $effect(() => {
    if (!triage.open) return;
    untrack(() => {
      selectedId = null;
      allowAutoSelect = true;
      selectionLost = false;
      filter = 'all';
      expandedArgs = {};
    });
    const q = liveQuery({
      run: () => triage.refresh(),
      on: ['mcp_approval_changed'],
      fallbackMs: 15_000,
      safetyMs: EVENT_COMPLETE_SAFETY_MS,
    });
    window.addEventListener('keydown', onKeydown);
    return () => {
      q.stop();
      window.removeEventListener('keydown', onKeydown);
      denyingApproval = null;
    };
  });

  // Sync ID-based selection when live updates arrive: never silently shift an
  // existing selection onto a different item when rows are inserted or removed.
  $effect(() => {
    const next = resolved;
    untrack(() => {
      if (next.lost) {
        selectedId = null;
        allowAutoSelect = false;
        selectionLost = true;
      } else if (next.selectedId !== selectedId) {
        selectedId = next.selectedId;
      }
    });
  });

  function rowElementById(id: string): HTMLLIElement | null {
    if (!listEl) return null;
    for (const el of listEl.querySelectorAll<HTMLLIElement>('[data-triage-id]')) {
      if (el.dataset.triageId === id) return el;
    }
    return null;
  }

  function selectRow(id: string, focusRow = false): void {
    selectedId = id;
    allowAutoSelect = false;
    selectionLost = false;
    if (focusRow) {
      void tick().then(() => {
        const el = rowElementById(id);
        const btn = el?.querySelector<HTMLButtonElement>('.triage-jump');
        btn?.focus({ preventScroll: true });
        el?.scrollIntoView({ block: 'nearest' });
      });
    }
  }

  function onRegionFocusIn(e: FocusEvent): void {
    const row = (e.target as HTMLElement | null)?.closest<HTMLLIElement>('[data-triage-id]');
    const id = row?.dataset.triageId;
    if (id && id !== selectedId) selectRow(id, false);
  }

  function setFilter(next: 'all' | 'approvals' | 'waiting'): void {
    filter = next;
    selectedId = null;
    allowAutoSelect = true;
    selectionLost = false;
  }

  async function decideApproval(appr: McpApproval, approved: boolean, reason?: string | null): Promise<void> {
    const ok = await triage.decide(appr, approved, reason);
    if (ok && selectedId === `approval:${appr.id}`) {
      // Require explicit reselection after deciding so a second accidental `A`
      // never approves the next unknown request.
      selectedId = null;
      allowAutoSelect = false;
      selectionLost = false;
    }
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.defaultPrevented || denyingApproval) return;
    const target = e.target as HTMLElement | null;
    // Scope shortcuts to the triage surface (or body/modal wrapper while open).
    if (target && target !== document.body && triageEl && !triageEl.contains(target) && !target.closest('[role="dialog"]')) return;
    if (target?.closest('input, textarea, select, [contenteditable]')) return;
    const intent = triageKeyIntent(e);
    if (!intent) return;
    // Never hijack Enter on a focused button, link, or disclosure control:
    // let filter pills, Refresh, Retry, Open, Approve, and Deny activate natively.
    if (intent === 'open' && target?.closest('button, a, summary, [role="button"]')) return;
    e.preventDefault();
    if (intent === 'refresh') {
      void triage.refresh({ force: true });
      return;
    }
    if (items.length === 0) return;
    if (intent === 'next') {
      const nextIdx = selectedIndex < 0 ? 0 : Math.min(items.length - 1, selectedIndex + 1);
      selectRow(items[nextIdx].id, true);
      return;
    }
    if (intent === 'prev') {
      const prevIdx = selectedIndex < 0 ? items.length - 1 : Math.max(0, selectedIndex - 1);
      selectRow(items[prevIdx].id, true);
      return;
    }
    const cur: TriageItem | undefined = selectedItem;
    if (!cur || selectionLost) return;
    if (intent === 'open') {
      void triage.jumpTo(cur);
      return;
    }
    if (cur.kind === 'approval' && cur.approval && triage.canDecide(cur.approval)) {
      if (intent === 'approve') void decideApproval(cur.approval, true);
      else if (intent === 'deny') denyingApproval = cur.approval;
    }
  }
</script>

{#if triage.open}
<Modal
  title="Cross-workspace triage"
  width={680}
  onclose={() => triage.close()}
>
  <div class="triage" bind:this={triageEl} role="region" aria-label="Pending items across workspaces" onfocusin={onRegionFocusIn}>
    <div class="triage-bar">
      <div class="triage-counts">
        <div class="segmented triage-filter" role="group" aria-label="Filter triage items">
          <button
            type="button"
            class:active={filter === 'all'}
            aria-pressed={filter === 'all'}
            onclick={() => setFilter('all')}
          >
            All{#if allItems.length > 0}<span class="triage-pill-count">{allItems.length}</span>{/if}
          </button>
          <button
            type="button"
            class:active={filter === 'approvals'}
            aria-pressed={filter === 'approvals'}
            onclick={() => setFilter('approvals')}
          >
            Approvals{#if approvalCount > 0}<span class="triage-pill-count">{approvalCount}</span>{/if}
          </button>
          <button
            type="button"
            class:active={filter === 'waiting'}
            aria-pressed={filter === 'waiting'}
            onclick={() => setFilter('waiting')}
          >
            Waiting{#if waitingCount > 0}<span class="triage-pill-count">{waitingCount}</span>{/if}
          </button>
        </div>
        {#if allItems.length === 0 && !triage.loading && !triage.error}
          <span class="triage-quiet">All clear across workspaces</span>
        {/if}
      </div>
      <div class="triage-tools">
        <span class="triage-keys" aria-hidden="true">
          <kbd>J</kbd>/<kbd>K</kbd> move · <kbd>A</kbd> approve · <kbd>D</kbd> deny · <kbd>⏎</kbd> open
        </span>
        <button
          type="button"
          class="btn small"
          disabled={triage.loading}
          aria-label="Refresh triage queue"
          title="Refresh (R)"
          onclick={() => void triage.refresh({ force: true })}
        >
          <Icon name="refresh" size={12} />
          {triage.loading ? 'Refreshing…' : 'Refresh'}
        </button>
      </div>
    </div>

    {#if selectionLost && items.length > 0}
      <p class="triage-notice" use:announceShown={'The selected triage item is no longer pending. Select another item before approving or denying.'}>
        The previously selected item is no longer pending. Press <kbd>J</kbd>/<kbd>K</kbd> or select a row before acting.
      </p>
    {/if}

    <LoadState
      what="triage items"
      variant="compact"
      loading={triage.loading && allItems.length === 0}
      error={triage.error}
      empty={items.length === 0}
      onretry={() => void triage.refresh({ force: true })}
    >
      {#snippet emptyView()}
        <EmptyState
          icon="check"
          title={allItems.length > 0 ? `No ${filter} items` : 'Nothing needs you'}
          body={allItems.length > 0
            ? 'Switch to All to see the other pending items.'
            : 'Pending MCP approvals and waiting sessions across all your workspaces appear here.'}
        />
      {/snippet}

      <ul class="triage-list" bind:this={listEl} aria-label="Items needing attention">
        {#each items as item (item.id)}
          {@const active = item.id === selectedId}
          {@const details = item.approvalDetails}
          <li
            class="triage-row"
            class:selected={active}
            data-triage-id={item.id}
            aria-current={active ? 'true' : undefined}
          >
            <div class="triage-main">
              <button
                type="button"
                class="triage-jump"
                onclick={() => {
                  selectRow(item.id, false);
                  void triage.jumpTo(item);
                }}
                title="Jump to {item.title}"
              >
                <span class="triage-icon">
                  {#if item.kind === 'approval'}
                    <Icon name="shield" size={14} />
                  {:else if item.provider}
                    <ProviderIcon provider={item.provider} size={14} />
                  {:else}
                    <Icon name={item.kind === 'thread' ? 'threads' : item.kind === 'workflow' ? 'split' : 'terminal'} size={14} />
                  {/if}
                </span>
                <span class="triage-copy">
                  <span class="triage-title">{details ? details.summary : item.title}</span>
                  <span class="triage-sub">
                    {item.detail}{#if item.at && rel(item.at)}{` · ${rel(item.at)}`}{/if}
                  </span>
                </span>
              </button>
              <div class="triage-meta">
                {#if details?.risk}
                  <Badge tone={details.risk === 'high' || details.risk === 'critical' ? 'bad' : 'warn'} label={details.risk} />
                {/if}
                <Badge tone="neutral" label={item.workspaceName} />
                {#if item.kind !== 'approval'}
                  <button
                    type="button"
                    class="btn small"
                    onclick={() => void triage.jumpTo(item)}
                  >
                    Open
                  </button>
                {/if}
              </div>
            </div>

            {#if item.approval && details}
              {@const appr = item.approval}
              {@const err = triage.decideErrors[appr.id]}
              {@const showFullArgs = !!expandedArgs[appr.id]}
              <div class="triage-details">
                <div class="triage-detail-meta">
                  <span>Requested by <strong>{details.requester}</strong></span>
                  {#if details.summary !== item.title}
                    <span>· {item.title}</span>
                  {/if}
                </div>
                {#if details.reason}
                  <p class="triage-reason">{details.reason}</p>
                {/if}
                {#if details.argsPreview}
                  <div class="triage-args-wrap">
                    {#if showFullArgs}
                      <pre class="triage-args-full">{details.argsPretty}</pre>
                    {:else}
                      <code class="triage-args-inline">{details.argsPreview}</code>
                    {/if}
                    {#if details.argsPretty.length > details.argsPreview.length || details.argsPretty.includes('\n')}
                      <button
                        type="button"
                        class="triage-args-toggle"
                        aria-expanded={showFullArgs}
                        onclick={(e) => {
                          e.stopPropagation();
                          expandedArgs = { ...expandedArgs, [appr.id]: !showFullArgs };
                        }}
                      >
                        {showFullArgs ? 'Hide arguments' : 'Full arguments'}
                      </button>
                    {/if}
                  </div>
                {/if}
              </div>
              <div class="triage-actions">
                <ApprovalActions
                  size="small"
                  busy={triage.deciding[appr.id] ?? null}
                  disabled={!triage.canDecide(appr)}
                  disabledReason={triage.blockedReason(appr)}
                  denyTarget={details.summary}
                  denyTitle="Deny approval request"
                  testid={`triage-approval-${appr.id}`}
                  onapprove={() => void decideApproval(appr, true)}
                  ondeny={(reason) => void decideApproval(appr, false, reason)}
                />
              </div>
              {#if err}
                <p class="triage-err" use:announceShown={{ text: err, assertive: true }}>{err}</p>
              {/if}
            {/if}
          </li>
        {/each}
      </ul>
    </LoadState>
  </div>
</Modal>
{/if}

{#if denyingApproval}
  {@const target = denyingApproval}
  <DenySheet
    action={target.title}
    title="Deny approval request"
    onclose={() => (denyingApproval = null)}
    ondeny={(reason) => {
      denyingApproval = null;
      void decideApproval(target, false, reason);
    }}
  />
{/if}

<style>
  .triage {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-height: 220px;
  }
  .triage-pill-count {
    margin-inline-start: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .triage-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--border);
  }
  .triage-counts,
  .triage-tools {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .triage-quiet {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .triage-keys {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .triage-keys kbd {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    padding: 0 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .triage-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    overflow-y: auto;
    min-height: 0;
  }
  .triage-row {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out;
  }
  .triage-row.selected {
    border-color: var(--accent);
    background: var(--hover);
  }
  .triage-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .triage-notice {
    margin: 0;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .triage-notice kbd {
    font-family: var(--font-mono);
    padding: 0 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
  }
  .triage-details {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-inline-start: 28px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .triage-detail-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    align-items: baseline;
  }
  .triage-detail-meta strong {
    color: var(--text);
    font-weight: 500;
  }
  .triage-reason {
    margin: 0;
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .triage-args-wrap {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    min-width: 0;
  }
  .triage-args-inline {
    max-inline-size: 100%;
    padding: 2px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .triage-args-full {
    margin: 0;
    inline-size: 100%;
    max-block-size: 140px;
    overflow: auto;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .triage-args-toggle {
    padding: 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .triage-args-toggle:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .triage-main {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 10px;
    min-width: 0;
  }
  .triage-jump {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .triage-icon {
    flex: none;
    display: inline-grid;
    place-items: center;
    width: 20px;
    height: 20px;
    color: var(--warning);
  }
  .triage-copy {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .triage-title {
    font-size: var(--fs-m);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .triage-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .triage-meta {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .triage-actions {
    display: flex;
    justify-content: flex-end;
    padding-inline-start: 28px;
  }
  .triage-err {
    margin: 0;
    padding-inline-start: 28px;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  @media (max-width: 640px) {
    .triage-keys {
      display: none;
    }
  }
</style>
