<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { Session } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { fetchTranscript } from '../../lib/stores/transcript.svelte';
  import { address, history, restorable, type History } from './channelHistory';

  let { workspace }: { workspace: string } = $props();
  let data = $state<History | null>(null);
  let error = $state('');
  let selected = $state('');
  let preview = $state('');
  let pending = $state(false);
  let closed = false;
  onMount(() => {
    void refresh();
    return () => { closed = true; };
  });

  async function read(): Promise<History> {
    const groups = await Promise.all([false, true].map(archived =>
      api.get<Session[]>(`/workspaces/${encodeURIComponent(workspace)}/sessions?kind=agent&source=channel&archived=${archived}&limit=100`)));
    return history(groups.flat(), workspace, groups.some(group => group.length >= 100));
  }

  async function refresh(): Promise<void> {
    error = selected = preview = '';
    data = null;
    try { data = await read(); }
    catch (e) { error = loadErrorText(e); }
  }

  async function inspect(s: Session): Promise<void> {
    error = preview = '';
    selected = s.id;
    pending = true;
    try {
      const t = await fetchTranscript({sessionId: s.id}, {limit: 4});
      preview = t.turns.flatMap(turn => turn.blocks.flatMap(b =>
        b.kind === 'text' && b.md.trim() ? [turn.role + ' · ' + b.md.slice(0, 400)] : [])).slice(-4).join('\n\n');
      if (!preview) error = 'No saved conversation text is available for preview.';
    } catch (e) { error = loadErrorText(e); }
    finally { pending = false; }
  }

  async function restore(s: Session): Promise<void> {
    pending = true;
    error = '';
    try {
      if (!await confirmer.ask(
        `Restore ${s.title} with ${s.provider}? Future messages from ${address(s)} can use this saved context. Replies may be visible to everyone there. Nothing is sent now.`,
        { title: 'Reattach conversation?', confirmLabel: 'Reattach' })) return;
      const fresh = await read();
      if (closed || ws.currentId !== workspace || !ws.canEditSession(s) || !auth.can('agents','edit')) return;
      if (!preview || selected !== s.id || !restorable(s, fresh)) {
        data = fresh;
        selected = preview = '';
        error = 'This destination or conversation changed. Review the latest mapping before restoring.';
        return;
      }
      await ws.unarchiveSession(s.id);
      await refresh();
    } catch (e) { error = loadErrorText(e); }
    finally { pending = false; }
  }

  function matchingReceipt(session: Session) {
    const receipt = session.meta.channel_receipt;
    if (receipt && receipt.chat === session.meta.chat && receipt.thread === (session.meta.thread ?? null)) return receipt;
    return null;
  }

  function date(value: string): string {
    return new Date(value).toLocaleString();
  }
</script>

<div class="timeline">
  <header>
    <span>Conversation starts, newest first · {ws.current?.name}</span>
    {#if data && !error}<button type="button" class="btn small ghost" onclick={refresh} disabled={pending}>Refresh</button>{/if}
  </header>
  <LoadState variant="compact" what="channel sessions" loading={!data && !error} error={error || null} empty={!data} onretry={refresh}>
  {#if data}
    {#if data.limited}<p>Showing recent sessions only. Reattachment needs a complete destination history.</p>{/if}
    {#each data.rows as s (s.id)}
      {@const receipt = matchingReceipt(s)}
      {@const changed = s.meta.channel_outdated}
      <article>
        <header><strong>{address(s)}</strong><span>{date(s.created_at)}</span></header>
        <p>{s.title} · {s.provider} · {s.meta.channel_detached ? 'Detached' : s.archived ? 'Archived' : s.status}</p>
        {#if s.meta.channel_detached && s.meta.channel_detached_at}
          <p>Detached {date(s.meta.channel_detached_at)} · {s.meta.channel_detached_reason === 'session_replaced' ? 'Session replaced' : 'New conversation requested'}</p>
        {/if}
        {#if changed && Array.isArray(changed.reply_times)}
          <p class="warning">Slack source {changed.source_id} was {changed.deleted ? 'deleted' : 'edited'} on {date(changed.at)}. Outdated replies · {changed.reply_times.map(date).join(', ')}</p>
        {/if}
        {#if receipt}
          <p>Last delivery {date(receipt.at)} · Agent response {receipt.response_ms} ms · Relay {receipt.relay_ms} ms · Retries {receipt.retries}</p>
          {#if Array.isArray(s.meta.channel_sources) && s.meta.channel_sources.length > 1}
            <details>
              <summary>Earlier deliveries</summary>
              {#each s.meta.channel_sources.slice(1) as turn}
                <p class:warning={changed?.reply_times?.includes(turn.at)}>
                  {date(turn.at)} {turn.source_id ? '· Source ' + turn.source_id : ''} · Agent response {turn.response_ms} ms · Relay {turn.relay_ms} ms · Retries {turn.retries}
                  {#if changed?.reply_times?.includes(turn.at)} · Outdated{/if}
                </p>
              {/each}
            </details>
          {/if}
        {/if}
        {#if s.archived && s.provider_session_id}
          <button class="btn small ghost" type="button" disabled={pending} onclick={() => inspect(s)}>Preview saved context</button>
          {#if selected === s.id}
            {#if !preview && pending}<Skeleton rows={2} height={18} label="saved conversation" />{/if}
            {#if preview}
              <p class="preview" dir="auto">{preview}</p>
              {#if restorable(s, data) && auth.can('agents','edit') && ws.canEditSession(s)}
                <button class="btn small" type="button" disabled={pending} onclick={() => restore(s)}>Reattach to this address…</button>
              {:else}
                <p>Only editors can restore the latest conversation for an unclaimed, attached address.</p>
              {/if}
            {/if}
          {/if}
        {/if}
      </article>
    {:else}
      <p>No Slack or Telegram conversations in this workspace.</p>
    {/each}
  {/if}
  </LoadState>
</div>

<style>
  .timeline { max-block-size: 62vh; overflow: auto; overflow-wrap: anywhere; color: var(--text-dim); font-size: var(--fs-s); }
  header { display: flex; align-items: center; flex-wrap: wrap; justify-content: space-between; gap: 6px; }
  strong { color: var(--text); font-size: var(--fs-m); }
  article { padding-block: 12px; border-block-start: 1px solid var(--border); }
  p { margin-block: 6px; }
  .preview { white-space: pre-wrap; color: var(--text); background: var(--surface-2); padding: 8px; border-radius: var(--radius-s); }
  summary { cursor: pointer; color: var(--text); }
  .warning { color: var(--warning); }
</style>
