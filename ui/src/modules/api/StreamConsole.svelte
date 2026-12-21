<script lang="ts" module>
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Scope unsent WebSocket message drafts per workspace+tab so switching
  // streaming tabs never leaks a message onto a different server (UX #67).
  const STREAM_FULL_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function formatFullTime(t: number): string {
    if (!Number.isFinite(t)) return '';
    const d = new Date(t);
    return Number.isNaN(d.getTime()) ? '' : STREAM_FULL_FMT.format(d);
  }
  const MAX_WS_DRAFTS = 64;
  const wsDraftByTab = new Map<string, string>();
  function setWsDraft(key: string, value: string): void {
    wsDraftByTab.delete(key);
    if (!value) return;
    wsDraftByTab.set(key, value);
    if (wsDraftByTab.size > MAX_WS_DRAFTS) {
      const oldest = wsDraftByTab.keys().next().value;
      if (oldest !== undefined) wsDraftByTab.delete(oldest);
    }
  }
</script>

<script lang="ts">
  // Live SSE / WebSocket event console for ResponseViewer.
  // Supports follow-tail auto-scroll, pausing on intentional scroll-up with an
  // unread count + "Jump to latest" pill (UX #78), and per-message timestamps.
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { plural } from '../../lib/plural';
  import { apiStream } from '../../lib/stores/apiStream.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import { classifyProdTarget } from './prodGuard';

  interface Props {
    streamKind: 'sse' | 'websocket';
    tabId?: string;
  }
  let { streamKind, tabId }: Props = $props();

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
  const draftKey = $derived(`${ws.currentId ?? ''}:${tabId ?? apiStream.tabId ?? '__default__'}`);
  let wsSend = $state('');
  let lastDraftKey = '';
  $effect(() => {
    const k = draftKey;
    if (k !== lastDraftKey) {
      lastDraftKey = k;
      untrack(() => { wsSend = wsDraftByTab.get(k) ?? ''; });
    }
  });
  function onWsSendInput(value: string): void {
    wsSend = value;
    setWsDraft(draftKey, value);
  }
  // Identify the active connection epoch (first `open` item timestamp) so
  // production confirmation applies once per open WebSocket connection.
  const openEvent = $derived(apiStream.items.find((it) => it.kind === 'open') ?? null);
  // The `open` item's data is status text ("connected"), not a URL — so the
  // destination is the draft URL captured when this connection epoch opened
  // (editing the draft afterwards must not re-target the prod check).
  let openUrl = $state('');
  let openEpoch = -1;
  $effect(() => {
    const t = openEvent?.t ?? 0;
    if (t !== openEpoch) {
      openEpoch = t;
      openUrl = t ? untrack(() => apiClient.draft.url) : '';
    }
  });
  const prodTarget = $derived.by(() => {
    const plainVars = { ...apiClient.activeEnv?.variables, ...apiClient.runtimeVars };
    return classifyProdTarget({
      envName: apiClient.activeEnv?.name,
      url: openUrl || apiClient.draft.url,
      vars: plainVars,
      kind: streamKind,
      method: 'GET',
    });
  });
  const connectedDest = $derived(prodTarget.resolvedUrl || (openUrl || apiClient.draft.url).trim());
  const connKey = $derived(`${draftKey}:${openEvent?.t ?? 0}:${connectedDest}`);
  let confirmedConnKey = $state('');
  let confirmingWsSend = $state(false);

  async function sendWs(): Promise<void> {
    const payload = wsSend;
    if (!payload.trim() || apiStream.status !== 'open' || confirmingWsSend) return;
    const snapConn = connKey;
    const snapDraftKey = draftKey;
    if (prodTarget.isProd && confirmedConnKey !== snapConn) {
      confirmingWsSend = true;
      try {
        const preview = payload.length > 120 ? `${payload.slice(0, 120)}…` : payload;
        const ok = await confirmProd({
          env: 'prod',
          verb: 'Send message',
          danger: true,
          title: 'Send WebSocket message to production?',
          where: `${prodTarget.reason} · ${connectedDest || '(unknown destination)'}`,
          what: preview,
        });
        if (!ok || apiStream.status !== 'open' || connKey !== snapConn || draftKey !== snapDraftKey) return;
        confirmedConnKey = snapConn;
      } finally {
        confirmingWsSend = false;
      }
    }
    apiStream.send(payload);
    wsSend = '';
    setWsDraft(draftKey, '');
  }

  let logWrapEl: HTMLDivElement | null = $state(null);
  let followTail = $state(true);
  let unreadCount = $state(0);
  let prevTotal = 0;
  let prevTabKey: string | undefined;

  function scroller(): HTMLElement | null {
    return logWrapEl?.querySelector<HTMLElement>('.stream-vlist') ?? null;
  }
  function isNearBottom(el: HTMLElement): boolean {
    return el.scrollHeight - el.scrollTop - el.clientHeight <= 24;
  }
  function scrollToBottom(): void {
    const el = scroller();
    if (el) el.scrollTop = el.scrollHeight;
  }
  function jumpToLatest(): void {
    followTail = true;
    unreadCount = 0;
    scrollToBottom();
  }
  function onScrollCapture(e: Event): void {
    const target = e.target as HTMLElement | null;
    if (!target?.classList?.contains('stream-vlist')) return;
    if (isNearBottom(target)) {
      followTail = true;
      unreadCount = 0;
    } else {
      followTail = false;
    }
  }

  $effect(() => {
    const tabKey = apiStream.tabId;
    const total = apiStream.items.length + apiStream.dropped;
    if (tabKey !== prevTabKey) {
      prevTabKey = tabKey;
      prevTotal = total;
      followTail = true;
      unreadCount = 0;
      void tick().then(scrollToBottom);
      return;
    }
    if (total === 0) {
      prevTotal = 0;
      unreadCount = 0;
      followTail = true;
      return;
    }
    const delta = Math.max(0, total - prevTotal);
    prevTotal = total;
    if (delta === 0) return;
    if (followTail) {
      void tick().then(scrollToBottom);
    } else {
      unreadCount += delta;
    }
  });

  function formatTime(ts: number): string {
    const d = new Date(ts);
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  }
</script>

<div class="stream-console">
  <div class="head">
    <span class="chip" class:ok={apiStream.status === 'open'} class:bad={apiStream.status === 'error'}>
      {STREAM_STATUS[apiStream.status] ?? apiStream.status}
    </span>
    {#if connectedDest && (apiStream.status === 'open' || apiStream.status === 'connecting')}
      <span class="dest mono" title={connectedDest}>{connectedDest}</span>
    {/if}
    <span class="meta">
      {plural(apiStream.items.length, 'message')}{apiStream.dropped ? ` · ${apiStream.dropped} older discarded` : ''}
    </span>
    <span class="grow"></span>
    {#if !followTail && apiStream.items.length > 0}
      <button class="btn small primary jump-btn" onclick={jumpToLatest}>
        <Icon name="arrowDown" size={12} />
        Jump to latest{unreadCount > 0 ? ` (${unreadCount} new)` : ''}
      </button>
    {/if}
    <button class="btn small ghost" onclick={() => apiStream.clear()} disabled={apiStream.items.length === 0}>Clear</button>
  </div>
  <div class="stream-log mono" bind:this={logWrapEl} onscrollcapture={onScrollCapture}>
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
            <span class="si-time" title={formatFullTime(it.t)}>{formatTime(it.t)}</span>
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
        value={wsSend}
        oninput={(e) => onWsSendInput((e.currentTarget as HTMLInputElement).value)}
        disabled={apiStream.status !== 'open' || confirmingWsSend}
        onkeydown={(e) => {
          // ⌘/Ctrl+Enter belongs to the request builder's Disconnect action.
          if (e.key !== 'Enter' || e.defaultPrevented || e.isComposing || e.keyCode === 229 || e.metaKey || e.ctrlKey) return;
          e.preventDefault();
          void sendWs();
        }}
      />
      <button class="btn small" onclick={() => void sendWs()} disabled={apiStream.status !== 'open' || !wsSend.trim() || confirmingWsSend}>Send message</button>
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
  .dest {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    max-width: 320px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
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
  .si-time { flex: 0 0 auto; font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .si-tag { flex: 0 0 auto; min-width: 64px; font-weight: 600; font-size: var(--fs-xs); color: var(--text-dim); }
  .stream-item.error .si-tag { color: var(--danger); }
  .si-data { flex: 1; white-space: pre-wrap; word-break: break-word; user-select: text; color: var(--text); }
  .jump-btn { gap: 4px; }
  .ws-send { display: flex; gap: 6px; padding-top: 8px; border-top: 1px solid var(--border); }
</style>
