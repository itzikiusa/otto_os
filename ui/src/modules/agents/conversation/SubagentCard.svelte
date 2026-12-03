<script lang="ts">
  // Nested subagent card: header from the parent's `subagent` block (or a
  // `subagents[]` meta row for grandchildren), body fetched lazily via `?sub=`
  // on first expand and rendered with the same turn renderer. Children come
  // from `Transcript.subagents[]` (parent_agent_id), never from the body.
  import { getContext, untrack } from 'svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import TurnItem from './TurnItem.svelte';
  import SubagentCard from './SubagentCard.svelte';
  import { groupTurns } from './format';
  import type { SubagentMeta, SubagentStatus } from '../../../lib/api/types';
  import { CONV_CTX, type ConvContext } from './context';

  interface Props {
    agentId: string;
    description: string;
    agentType: string;
    status: SubagentStatus | null;
    depth?: number;
  }
  let { agentId, description, agentType, status, depth = 0 }: Props = $props();
  const ctx = getContext<ConvContext>(CONV_CTX);

  let open = $state(false);
  const STATUS_LABEL = { running: 'Running…', done: 'Done', error: 'Failed', unknown: 'Status not recorded' } as const;
  const meta = $derived<SubagentMeta | null>(
    ctx.conv.transcript?.subagents.find((s) => s.agent_id === agentId) ?? null,
  );
  const children = $derived(
    (ctx.conv.transcript?.subagents ?? []).filter((s) => s.parent_agent_id === agentId),
  );
  const body = $derived(ctx.conv.subagents[agentId] ?? null);
  const items = $derived(groupTurns(body?.turns ?? []));

  $effect(() => {
    const conv = ctx.conv, id = agentId;
    if (!open) return;
    return untrack(() => {
      const release = conv.acquireSubagent(id);
      void conv.loadSubagent(id);
      return release;
    });
  });

  function toggle(): void {
    open = !open;
  }
  const summaryText = $derived.by(() => {
    const turns = body?.turns ?? [];
    for (let i = turns.length - 1; i >= 0; i--) {
      const turn = turns[i];
      if (turn.role !== 'assistant') continue;
      const md = turn.blocks.flatMap((b) => (b.kind === 'text' ? [b.md.trim()] : [])).filter(Boolean).join('\n\n');
      if (md) return md;
    }
    return description || meta?.description || '';
  });
  async function copySummary(e: MouseEvent): Promise<void> {
    e.stopPropagation();
    if (!summaryText) return;
    await copyWithToast(summaryText, 'subagent summary');
  }
</script>

<div class="sub" class:open style="--depth:{depth}" data-agent={agentId} data-status={status ?? ''}>
  <div class="sub-head-row">
    <button class="sub-head" onclick={toggle} aria-expanded={open}>
      <span class="sub-icon"><Icon name="radar" size={13} /></span>
      <span class="sub-title">
        <span class="sub-type">{agentType || meta?.agent_type || 'agent'}</span>
        <span class="sub-desc">{description || meta?.description || agentId}</span>
      </span>
      {#if meta?.model}<span class="chip sub-model">{meta.model}</span>{/if}
      {#if children.length}<span class="chip sub-kids" title="{children.length} nested agents">{children.length} ⤵</span>{/if}
      <span class="sub-status {status ?? 'unknown'}" role="img" aria-label={STATUS_LABEL[status ?? 'unknown']} title={STATUS_LABEL[status ?? 'unknown']}>
        {#if status === 'running'}<span class="spinner" style:--spinner-size="10px" aria-hidden="true"></span>
        {:else if status === 'done'}<Icon name="check" size={12} />
        {:else if status === 'error'}<Icon name="x" size={12} />
        {:else}<Icon name="minus" size={12} />{/if}
      </span>
      <span class="sub-caret" aria-hidden="true"><Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} /></span>
    </button>
    {#if summaryText}
      <button class="icon-btn sub-copy reveal-on-hover" onclick={(e) => void copySummary(e)} aria-label="Copy subagent summary" title="Copy subagent summary">
        <Icon name="copy" size={12} />
      </button>
    {/if}
  </div>
  {#if open}
    <div class="sub-body">
      {#if body?.loading && !body.turns.length}
        <div class="sub-note"><Skeleton rows={2} height={18} label="the subagent transcript" /></div>
      {:else}
        {#if body?.error}
          <LoadState what="subagent transcript" variant="compact" error={body.error} onretry={body.retryable ? () => ctx.conv.loadSubagent(agentId) : undefined} />
        {/if}
        {#if !items.length && !body?.error}
          <div class="dim sub-note">No recorded turns.</div>
        {:else}
          {#if body?.has_earlier}
            <button class="btn small ghost" disabled={body.loading} onclick={() => ctx.conv.loadSubagentEarlier(agentId)}>
              {body.loading ? 'Loading earlier turns…' : 'Load earlier'}
            </button>
          {/if}
          {#each items as item (item.id)}
            <TurnItem {item} nested active={status === 'running'} />
          {/each}
          {#if body?.has_later}
            <button class="btn small ghost" disabled={body.loading} onclick={() => ctx.conv.loadSubagentLater(agentId)}>Load newer</button>
          {/if}
        {/if}
      {/if}
      {#if children.length}
        <div class="sub-children">
          {#each children as c (c.agent_id)}
            <SubagentCard agentId={c.agent_id} description={c.description} agentType={c.agent_type} status={null} depth={depth + 1} />
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .sub {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    margin: 4px 0;
    overflow: hidden;
  }
  .sub-head-row {
    display: flex;
    align-items: center;
    min-width: 0;
  }
  .sub-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    padding: 6px 10px;
    background: none;
    border: 0;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font: inherit;
    min-width: 0;
  }
  .sub-copy {
    flex-shrink: 0;
    margin-inline-end: 6px;
    width: 22px;
    height: 22px;
  }
  .sub-head:hover {
    background: var(--hover);
  }
  .sub-head:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .sub-icon {
    display: inline-flex;
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .sub-title {
    flex: 1;
    min-width: 0;
    display: flex;
    gap: 6px;
    align-items: baseline;
    font-size: var(--fs-s);
    white-space: nowrap;
    overflow: hidden;
  }
  .sub-type {
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .sub-desc {
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sub-model,
  .sub-kids {
    height: 16px;
    font-size: var(--fs-xs);
  }
  .sub-status {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .sub-status.done {
    color: var(--success);
  }
  .sub-status.error {
    color: var(--danger);
  }
  
  .sub-caret {
    display: inline-flex;
    color: var(--text-dim);
  }
  .sub-body {
    border-top: 1px solid var(--border);
    padding: 8px 6px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-height: 480px;
    overflow: auto;
  }
  .sub-note {
    font-size: var(--fs-s);
    padding: 2px 6px;
  }
  .sub-children {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
</style>
