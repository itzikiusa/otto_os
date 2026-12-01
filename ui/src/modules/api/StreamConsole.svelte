<script lang="ts">
  // Live SSE / WebSocket event console for ResponseViewer.
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { plural } from '../../lib/plural';
  import { apiStream } from '../../lib/stores/apiStream.svelte';

  interface Props {
    streamKind: 'sse' | 'websocket';
  }
  let { streamKind }: Props = $props();

  const STREAM_RING_MAX = 500;
  const STREAM_STATUS: Record<string, string> = {
    idle: 'Not connected',
    connecting: 'Connecting…',
    open: 'Connected',
    closed: 'Disconnected',
    error: 'Connection error',
  };

  const streamItems = $derived(
    apiStream.items.length > STREAM_RING_MAX
      ? apiStream.items.slice(apiStream.items.length - STREAM_RING_MAX)
      : apiStream.items,
  );
  let wsSend = $state('');
  function sendWs(): void {
    if (!wsSend.trim()) return;
    apiStream.send(wsSend);
    wsSend = '';
  }
</script>

<div class="stream-console">
  <div class="head">
    <span class="chip" class:ok={apiStream.status === 'open'} class:bad={apiStream.status === 'error'}>
      {STREAM_STATUS[apiStream.status] ?? apiStream.status}
    </span>
    <span class="meta">
      {plural(apiStream.items.length, 'message')}{apiStream.dropped ? ` · ${apiStream.dropped} older discarded` : ''}
    </span>
    <span class="grow"></span>
    <button class="btn small ghost" onclick={() => apiStream.clear()} disabled={apiStream.items.length === 0}>Clear</button>
  </div>
  <div class="stream-log mono">
    {#if apiStream.items.length === 0}
      <p class="empty-line">
        {streamKind === 'sse'
          ? 'Connect to start receiving server-sent events.'
          : 'Connect, then send and receive WebSocket messages here.'}
      </p>
    {:else}
      {#if apiStream.items.length > STREAM_RING_MAX}
        <div class="ring-note">Showing the last {STREAM_RING_MAX} of {apiStream.items.length} messages.</div>
      {/if}
      <VirtualList
        items={streamItems}
        estimateHeight={28}
        class="stream-vlist"
        findText={(it) => `${it.kind === 'event' ? it.event || 'event' : it.kind === 'message' ? (it.dir === 'out' ? 'Sent' : 'Received') : it.kind}\n${it.data}`}
      >
        {#snippet row(it)}
          <div class="stream-item {it.kind} {it.dir ?? ''}">
            <span class="si-tag">
              {#if it.kind === 'event'}{it.event || 'event'}
              {:else if it.kind === 'message'}{it.dir === 'out' ? 'Sent' : 'Received'}
              {:else}{it.kind}{/if}
            </span>
            <span class="si-data">{it.data}</span>
          </div>
        {/snippet}
      </VirtualList>
    {/if}
  </div>
  {#if streamKind === 'websocket'}
    <div class="ws-send">
      <input
        dir="ltr"
        class="input mono grow"
        aria-label="Message to send"
        placeholder={apiStream.status === 'open' ? '{"type":"ping"}' : 'Connect first'}
        bind:value={wsSend}
        disabled={apiStream.status !== 'open'}
        onkeydown={(e) => { if (e.key === 'Enter') sendWs(); }}
      />
      <button class="btn small" onclick={sendWs} disabled={apiStream.status !== 'open' || !wsSend.trim()}>Send message</button>
    </div>
  {/if}
</div>

<style>
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 0 8px;
    flex-wrap: wrap;
  }
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .empty-line {
    margin: 0;
    padding: 8px 2px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .stream-console { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .stream-log { flex: 1; min-height: 0; overflow: hidden; display: flex; flex-direction: column; gap: 2px; padding: 4px 0; }
  :global(.stream-vlist) { flex: 1; min-height: 0; height: 100%; }
  .ring-note { font-size: var(--fs-xs); color: var(--text-dim); padding: 2px 8px 4px; flex-shrink: 0; }
  .stream-item { display: flex; gap: 8px; padding: 4px 8px; border-radius: var(--radius-s); align-items: baseline; }
  .stream-item.event { background: var(--surface-2); }
  .stream-item.message.out { background: var(--accent-soft); }
  .stream-item.message.in { background: var(--surface-2); }
  .stream-item.error { background: var(--danger-soft); }
  .stream-item.open, .stream-item.closed { color: var(--text-dim); font-style: italic; }
  .si-tag { flex: 0 0 auto; min-width: 64px; font-weight: 600; font-size: var(--fs-xs); color: var(--text-dim); }
  .stream-item.error .si-tag { color: var(--danger); }
  .si-data { flex: 1; white-space: pre-wrap; word-break: break-word; user-select: text; color: var(--text); }
  .ws-send { display: flex; gap: 6px; padding-top: 8px; border-top: 1px solid var(--border); }
</style>
