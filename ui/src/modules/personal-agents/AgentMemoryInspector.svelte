<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Memory inspector: what the agent has learned, item by item, with where it
  // learned it (chat / Slack / Telegram / vault / run). Edit or forget one
  // item; the raw notes file stays editable below (AgentDocuments).
  import { onDestroy, untrack } from 'svelte';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { confirmer } from '../../lib/confirm.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type {
    PersonalAgentMemories,
    PersonalAgentMemoryItem,
    PersonalAgentMemorySource,
  } from '../../lib/api/types';

  interface Props {
    agentId: string;
    editable: boolean;
    /** Bumped by the parent after the raw notes are saved / the agent is reset. */
    reloadKey?: number;
  }
  let { agentId, editable, reloadKey = 0 }: Props = $props();

  const SOURCE_LABEL: Record<PersonalAgentMemorySource, string> = {
    chat: 'Chat',
    slack: 'Slack',
    telegram: 'Telegram',
    vault: 'Vault',
    run: 'Run',
    user: 'You',
    notes: 'Notes',
  };

  let data = $state<PersonalAgentMemories | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(true);
  let filter = $state<PersonalAgentMemorySource | 'all'>('all');
  /** The item being edited, by identity (line + raw): a reload that moves
   *  lines never hands the draft to a different item. */
  let editingKey = $state<string | null>(null);
  const keyOf = (i: PersonalAgentMemoryItem): string => `${i.line}:${i.raw}`;
  let draft = $state('');
  let busy = $state(false);

  /** The agent `data` belongs to. */
  let dataFor = '';
  let loadSeq = 0;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    loadSeq++;
  });
  async function load(): Promise<void> {
    // After a fast switch or overlapping reload an older answer lands late: drop it.
    const id = agentId;
    const seq = ++loadSeq;
    loading = true;
    try {
      const next = await personalAgentsApi.memories(id);
      if (destroyed || seq !== loadSeq || id !== agentId) return;
      data = next;
      dataFor = id;
      error = null;
    } catch (e) {
      if (!destroyed && seq === loadSeq && id === agentId) error = loadErrorText(e);
    } finally {
      if (!destroyed && seq === loadSeq && id === agentId) loading = false;
    }
  }
  $effect(() => {
    const id = agentId;
    void reloadKey;
    untrack(() => {
      // Another agent's memories (and any in-progress edit draft) never carry over.
      if (dataFor !== id) {
        data = null;
        error = null;
        editingKey = null;
        draft = '';
        busy = false;
      }
      void load();
    });
  });

  const sources = $derived(
    [...new Set((data?.items ?? []).map((i) => i.source))] as PersonalAgentMemorySource[],
  );
  $effect(() => {
    if (filter !== 'all' && !sources.includes(filter)) filter = 'all';
  });
  const shown = $derived((data?.items ?? []).filter((i) => filter === 'all' || i.source === filter));
  const editingItem = $derived(editingKey === null ? undefined : data?.items.find((i) => keyOf(i) === editingKey));
  $effect(() => guardUnsaved(() => !!editingItem && draft !== editingItem.text, { what: 'a memory' }));

  async function submit(item: PersonalAgentMemoryItem, text: string | null): Promise<void> {
    if (!data || dataFor !== agentId || busy) return;
    const id = agentId;
    busy = true;
    try {
      const next = await personalAgentsApi.editMemory(id, {
        version: data.version,
        line: item.line,
        raw: item.raw,
        text,
      });
      if (destroyed || id !== agentId) return;
      loadSeq++;
      loading = false;
      data = next;
      dataFor = id;
      editingKey = null;
      draft = '';
    } catch (e) {
      if (destroyed || id !== agentId) return;
      toasts.error(text === null ? 'Couldn’t forget that memory' : 'Couldn’t save that memory', loadErrorText(e));
      void load();
    } finally {
      if (!destroyed && id === agentId) busy = false;
    }
  }

  async function forget(item: PersonalAgentMemoryItem): Promise<void> {
    const targetAgent = agentId;
    const targetVersion = data?.version;
    if (!targetAgent || targetVersion === undefined || dataFor !== targetAgent) return;
    const ok = await confirmer.ask(`Forget “${item.text}”? The agent won’t see it in its next run or chat.`, {
      title: 'Forget memory',
      confirmLabel: 'Forget',
      danger: true,
    });
    if (ok && !destroyed && agentId === targetAgent && dataFor === targetAgent && data?.version === targetVersion) {
      await submit(item, null);
    }
  }
</script>

<section class="pa-panel" aria-labelledby="mem-h">
  <div class="card-head">
    <h2 id="mem-h">What it remembers</h2>
  </div>
  <p class="hint">The same memory is used by every run and chat with this agent. Each item shows where it was learned.</p>
  <LoadState what="this agent’s memories" loading={loading && !data} error={data ? null : error} empty={(data?.items.length ?? 0) === 0} rows={3} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState icon="bulb" title="Nothing learned yet" body="Items appear here as the agent writes bullets to its memory during runs and chats." />
    {/snippet}
    {#if sources.length > 1}
      <div class="filters" role="group" aria-label="Filter by source">
        <button type="button" class="chip" aria-pressed={filter === 'all'} onclick={() => (filter = 'all')}>All</button>
        {#each sources as s (s)}
          <button type="button" class="chip" aria-pressed={filter === s} onclick={() => (filter = s)}>{SOURCE_LABEL[s]}</button>
        {/each}
      </div>
    {/if}
    <ul class="list">
      {#each shown as item (keyOf(item))}
        <li class="item">
          <span class="chip src" title="Learned from">{SOURCE_LABEL[item.source]}</span>
          {#if editingKey === keyOf(item)}
            <input dir="auto" class="grow" bind:value={draft} aria-label="Memory text" disabled={busy}
              onkeydown={(e) => { if (e.key === 'Enter' && !isImeComposing(e)) void submit(item, draft); if (e.key === 'Escape') editingKey = null; }} />
            <button class="btn small" disabled={busy} onclick={() => (editingKey = null)}>Cancel</button>
            <button class="btn small primary" disabled={busy || !draft.trim()} onclick={() => void submit(item, draft)}>Save</button>
          {:else}
            <span class="grow text">{item.text}</span>
            {#if item.section}<span class="meta">{item.section}</span>{/if}
            {#if editable}
              <button class="icon-btn" aria-label="Edit memory" title="Edit" onclick={() => { editingKey = keyOf(item); draft = item.text; }}><Icon name="edit" size={13} /></button>
              <button class="icon-btn" aria-label="Forget memory" title="Forget" onclick={() => void forget(item)}><Icon name="trash" size={13} /></button>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
  </LoadState>
</section>

<style>
  .pa-panel { border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); padding: 12px 14px; color: var(--text); min-width: 0; margin-bottom: 12px; }
  .pa-panel h2 { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  .card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 4px; }
  .hint { color: var(--text-dim); font-size: var(--fs-s); margin: 0 0 8px; }
  .filters { display: flex; gap: 6px; flex-wrap: wrap; margin-bottom: 8px; }
  .list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  .item { display: flex; align-items: center; gap: 8px; padding: 6px 0; border-bottom: 1px solid var(--border); font-size: var(--fs-m); flex-wrap: wrap; }
  .item:last-child { border-bottom: 0; }
  .src { min-width: 7ch; justify-content: center; }
  .grow { flex: 1; min-width: 16ch; }
  .text { overflow-wrap: anywhere; }
  .item input {
    background: var(--bg); color: var(--text); border: 1px solid var(--border);
    border-radius: var(--radius-s); padding: 4px 8px; font: inherit;
  }
  .item input:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .meta { color: var(--text-dim); font-size: var(--fs-s); }
</style>
