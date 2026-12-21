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
  import Modal from '../../lib/components/Modal.svelte';
  import { apiStream, type StreamItem } from '../../lib/stores/apiStream.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { announceEdge } from '../../lib/announce.svelte';
  import { validCorrelation } from '../../lib/stores/streamAnalysis';
  import { streamRequest } from './streamRequest';
  import StreamExcerpt from './StreamExcerpt.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import { classifyProdTarget } from './prodGuard';

  interface Props {
    streamKind: 'sse' | 'websocket';
    tabId?: string;
  }
  let { streamKind, tabId }: Props = $props();

  const STREAM_RING_MAX = 500;
  const ROW_HEIGHT = 46;
  let selected = $state.raw<{ epoch: number; item: StreamItem } | null>(null);
  const detail = $derived(selected?.epoch === apiStream.epoch ? selected.item : null);
  function messageLabel(it: StreamItem): string {
    if (it.kind === 'event') return it.event || 'event';
    if (it.kind === 'message') return it.dir === 'out' ? 'Sent' : 'Received';
    return it.kind;
  }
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
  const draftKey = $derived(`${apiClient.wsId() ?? ''}:${tabId ?? apiStream.tabId ?? '__default__'}`);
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
  // A connection remains bound to its destination when the user edits the
  // draft, switches environments or scrolls far enough to evict the open row.
  const draftTarget = $derived.by(() => {
    const env = apiClient.activeEnv;
    const prod = classifyProdTarget({
      envName: env?.name, url: apiClient.draft.url, kind: streamKind,
      vars: { ...env?.variables, ...apiClient.runtimeVars }, method: apiClient.draft.method,
    });
    return { ...prod, envName: env?.name };
  });
  const prodTarget = $derived(apiStream.target ?? draftTarget);
  const connectedDest = $derived(prodTarget.resolvedUrl || apiClient.draft.url.trim());
  const connKey = $derived(`${draftKey}:${apiStream.epoch}`);
  const request = $derived(streamRequest(apiClient.draft, apiClient.activeEnv, apiClient.runtimeVars));
  const resumable = $derived(!!apiStream.resumeId && streamKind === 'sse'
    && apiStream.canResume(apiClient.wsId(), tabId, request, draftTarget));
  const speakStatus = announceEdge();
  $effect(() => {
    const status = apiStream.status;
    speakStatus(status === 'idle' ? '' : STREAM_STATUS[status], { assertive: status === 'error' });
  });

  async function resume(): Promise<void> {
    const epoch = apiStream.epoch;
    const wid = apiClient.wsId();
    if (!wid || !resumable) return;
    const ok = await confirmProd({
      env: draftTarget.isProd ? 'prod' : draftTarget.envName,
      where: [draftTarget.envName, draftTarget.host || draftTarget.resolvedUrl].filter(Boolean).join(' · '),
      verb: 'Resume stream', readOnly: !draftTarget.mayMutate,
      what: `Repeat ${request.method} with the last confirmed event ID. Redirects are disabled.`,
    });
    if (!ok || !resumable || wid !== apiClient.wsId() || apiClient.draft.kind !== 'sse') return;
    apiStream.resume(wid, tabId, request, draftTarget, epoch);
  }

  async function chooseField(): Promise<void> {
    const epoch = apiStream.epoch;
    const field = await confirmer.promptText(
      'Match future JSON replies by a unique string or integer field, such as meta.requestId. Clear the field to stop measuring.',
      {
        title: 'Measure reply time', confirmLabel: 'Apply', initial: apiStream.correlationField,
        placeholder: 'requestId', allowEmpty: true,
        validate: (v) => !v || validCorrelation(v) ? null : 'Use a dot-separated field path of up to 128 characters.',
      },
    );
    if (epoch === apiStream.epoch && field !== null) apiStream.setCorrelationField(field);
  }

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
  let prevTabKey: number | undefined;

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
    const tabKey = apiStream.epoch;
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
      <span class="dest mono" title={connectedDest}>{prodTarget.envName ? prodTarget.envName + ' · ' : ''}{connectedDest}</span>
    {/if}
    <span class="meta">
      {plural(apiStream.lastNumber, 'message')}{apiStream.dropped ? ` · ${apiStream.dropped} older rows discarded` : ''}
    </span>
    <span class="grow"></span>
    {#if !followTail && apiStream.items.length > 0}
      <button class="btn small primary jump-btn" onclick={jumpToLatest}>
        <Icon name="arrowDown" size={12} />
        Jump to latest{unreadCount > 0 ? ` (${unreadCount} new)` : ''}
      </button>
    {/if}
    {#if streamKind === 'sse' && apiStream.resumeId}
      {#if resumable}
        <button class="btn small" onclick={resume}>Resume stream…</button>
      {:else}
        <span class="meta">Restore the original request and environment to resume.</span>
      {/if}
    {/if}
    {#if apiStream.lastNumber}
      {#key apiStream.epoch}
        <StreamExcerpt />
      {/key}
    {/if}
    <button class="btn small ghost" onclick={() => apiStream.clear()} disabled={apiStream.items.length === 0}>Clear</button>
  </div>
  <div class="stream-log mono" style:--stream-row-height={ROW_HEIGHT + 'px'} bind:this={logWrapEl} onscrollcapture={onScrollCapture}>
    {#if apiStream.items.length === 0}
      <p class="empty-line">
        {apiStream.active ? 'Waiting for messages…' : streamKind === 'sse'
          ? 'Connect to start receiving server-sent events.'
          : 'Connect, then send and receive WebSocket messages here.'}
      </p>
    {:else}
      {#if apiStream.items.length > STREAM_RING_MAX}
        <div class="ring-note">Showing the last {STREAM_RING_MAX} rows. Earlier retained messages can still be pinned.</div>
      {/if}
      <VirtualList
        items={streamItems}
        estimateHeight={ROW_HEIGHT}
        class="stream-vlist"
        findText={(it) => `#${it.number ?? ''} ${messageLabel(it)} ${it.id ?? ''} ${it.note ?? ''}\n${it.data}`}
      >
        {#snippet row(it)}
          <button class="stream-item {it.kind} {it.dir ?? ''}" title="Inspect message"
            onclick={() => { selected = { epoch: apiStream.epoch, item: it }; }}>
            <span class="si-meta">
              {#if it.number}<span class="si-number">#{it.number}</span>{/if}
              <span class="si-time" title={formatFullTime(it.t)}>{formatTime(it.t)}</span>
              <span class="si-tag">{messageLabel(it)}</span>
              {#if it.replyTo}<span class="si-id">Reply to #{it.replyTo} · {it.latencyMs} ms</span>{/if}
              {#if it.note}<span class="si-note">{it.note}</span>{/if}
              {#if it.clipped}<span class="si-note">Message clipped</span>{/if}
              {#if it.id}<span class="si-id">ID <bdi>{it.id}</bdi></span>{/if}
            </span>
            <span class="si-data" dir="auto">{it.data}</span>
          </button>
        {/snippet}
      </VirtualList>
    {/if}
  </div>
  {#if streamKind === 'websocket'}
    <div class="ws-send">
      {#if apiStream.status === 'open'}
        <button class="btn small ghost timing" onclick={chooseField} title="Measure WebSocket reply time by correlation field">
          {apiStream.correlationField ? 'Timing · ' + apiStream.correlationField : 'Measure replies…'}
        </button>
      {/if}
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

{#if detail}
  <Modal title={detail.number ? `Message #${detail.number}` : 'Connection details'} width={620} onclose={() => { selected = null; }}>
    <div class="message-detail">
      <span>{formatFullTime(detail.t)} · {messageLabel(detail)}</span>
      {#if detail.id}<span>Event ID <bdi>{detail.id}</bdi></span>{/if}
      {#if detail.replyTo}<span>Reply to #{detail.replyTo} · {detail.latencyMs} ms</span>{/if}
      {#if detail.note}<span class="si-note">{detail.note}</span>{/if}
      {#if detail.clipped}<span class="si-note">Only the beginning of this message is available.</span>{/if}
      <textarea class="mono input" rows="12" readonly dir="auto" aria-label="Message content" value={detail.data}></textarea>
    </div>
  </Modal>
{/if}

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
  .stream-console { display: flex; flex-direction: column; height: 100%; min-height: 0; min-inline-size: 0; overflow-y: auto; }
  .stream-log { flex: 1; min-height: 96px; overflow: hidden; display: flex; flex-direction: column; gap: 2px; padding: 4px 0; }
  :global(.stream-vlist) { flex: 1; min-height: 0; height: 100%; }
  .ring-note { font-size: var(--fs-xs); color: var(--text-dim); padding: 2px 8px 4px; flex-shrink: 0; }
  /* VirtualList uses uniform heights. Keep one metadata and one preview
     line, with the complete retained message available in a selectable sheet. */
  .stream-item {
    display: flex; flex-direction: column; gap: 2px; padding: 4px 8px; text-align: start;
    inline-size: 100%; block-size: var(--stream-row-height); border: 0; border-radius: var(--radius-s);
    background: transparent; color: var(--text); font: inherit; cursor: pointer; overflow: hidden;
  }
  .stream-item.event, .stream-item.message.in { background: var(--surface-2); }
  .stream-item.message.out { background: var(--accent-soft); }
  .stream-item.error { background: var(--danger-soft); }
  .stream-item:hover { background: var(--accent-soft); }
  .stream-item:focus-visible { outline-offset: -2px; }
  .si-meta { display: flex; gap: 8px; white-space: nowrap; line-height: 16px; font-size: var(--fs-xs); color: var(--text-dim); }
  .si-meta, .si-data { inline-size: 100%; overflow: hidden; }
  .si-id, .si-tag, .si-note, .si-data { overflow: hidden; text-overflow: ellipsis; }
  .si-time { font-variant-numeric: tabular-nums; }
  .si-id { color: var(--text); }
  .si-note { color: var(--warning); }
  .si-tag { max-inline-size: 35%; font-weight: 600; }
  .stream-item.error .si-tag { color: var(--danger); }
  .si-data { white-space: nowrap; line-height: 18px; }
  .message-detail { display: flex; flex-direction: column; gap: 8px; overflow-wrap: anywhere; }
  .message-detail textarea { max-block-size: 48dvh; }
  .jump-btn { gap: 4px; }
  .ws-send { display: flex; flex-wrap: wrap; gap: 6px; padding-block-start: 8px; border-block-start: 1px solid var(--border); }
  .ws-send input { min-inline-size: 0; flex: 1 1 140px; }
  .timing { max-inline-size: min(180px, 100%); overflow: hidden; text-overflow: ellipsis; }
</style>
