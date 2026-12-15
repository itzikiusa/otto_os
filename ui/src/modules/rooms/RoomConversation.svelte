<script lang="ts">
  // The shared session's Chat view inside a room: the same turn rendering as
  // the owner's ConversationView, read through the room capability
  // (`/room-transcript/…`, never owner auth). Everyone admitted reads it; the
  // member driving the terminal also gets a composer (`/room-prompt/…`).
  // The transcript is polled — rooms have no owner event stream — backing off
  // while nothing changes (chatCadence.ts), and only while the chat is on
  // screen: a hidden window or a pane hidden by layout stops the poll.
  import { onDestroy, setContext, tick, untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { TurnItem, CONV_CTX, stableGroupTurns, type ConvContext, type RenderItem } from '../agents/conversation';
  import { Conversation } from '../../lib/stores/transcript.svelte';
  import { openExternal } from '../../lib/external';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  import { pollWhileVisible, type Poller } from '../../lib/poll';
  import { ChatCadence } from './chatCadence';
  import { detectBlockDirection } from '../../lib/textDirection';
  import type { RoomCredential } from '../../lib/api/room-types';
  import type { Transcript, TranscriptProvider, Turn } from '../../lib/api/types';
  import { fetchRoomTranscript, roomImageUrl, roomPrompt } from './room-client';

  interface Props {
    origin: string;
    credential: RoomCredential;
    sessionId: string;
    /** Set while this member drives the terminal (enables the composer). */
    grantEpoch: number | null;
    /** Lifted draft text so unsent prompts survive Chat/Terminal switches and brief reconnects (#111). */
    draft?: string;
    ondraft?: (next: string) => void;
  }
  let { origin, credential, sessionId, grantEpoch, draft: initialDraft = '', ondraft }: Props = $props();

  const cadence = new ChatCadence();
  let poller: Poller | null = null;
  // The room's session never changes under one mount (RoomPage remounts on a
  // new room), so the initial id is the id.
  const sid = untrack(() => sessionId);
  const conv = new Conversation({ sessionId: sid }, () => true, () => {});
  const TURN_WINDOW = 50;
  const TURN_WINDOW_STEP = 25;
  const itemCache = new Map<string, RenderItem>();
  let items = $state.raw<RenderItem[]>([]);
  let error = $state('');
  let loaded = $state(false);
  let unavailable = $state('');
  let earlierTurns = $state.raw<Turn[]>([]);
  let earlierCursor = $state<string | null>(null);
  let hasEarlier = $state(false);
  let loadingEarlier = $state(false);
  let earlierError = $state('');
  let followTail = $state(true);
  let windowStart = $state(0);
  const winStart = $derived(
    followTail ? Math.max(0, items.length - TURN_WINDOW) : Math.min(windowStart, Math.max(0, items.length - TURN_WINDOW)),
  );
  const winEnd = $derived(Math.min(items.length, winStart + TURN_WINDOW));
  const visibleItems = $derived(items.slice(winStart, winEnd));
  const hasEarlierWindow = $derived(winStart > 0);
  const hasLaterWindow = $derived(winEnd < items.length);
  let draft = $state(untrack(() => initialDraft));
  $effect(() => { ondraft?.(draft); });
  let sending = $state(false);
  let stopping = $state(false);
  let sendError = $state('');
  let scroller: HTMLElement | undefined = $state();
  let lastKey = '';

  const blobUrls = new Map<string, string>();
  let destroyed = false;
  async function cachedRoomImageUrl(id: string): Promise<string> {
    const existing = blobUrls.get(id);
    if (existing) return existing;
    const url = await roomImageUrl(origin, credential, id);
    if (destroyed) {
      URL.revokeObjectURL(url);
      return url;
    }
    blobUrls.set(id, url);
    return url;
  }

  const ctx: ConvContext = $state({
    conv,
    sessionId: sid,
    readonly: true,
    provider: 'claude' as TranscriptProvider,
    queuedLive: [],
    openUrl: (url: string) => void openExternal(url),
    imageUrl: (id: string) => cachedRoomImageUrl(id),
    reusePrompt: null,
  });
  setContext(CONV_CTX, ctx);

  function nearBottom(): boolean {
    if (!scroller) return true;
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
  }
  function mergeTurns(older: Turn[], tail: Turn[]): Turn[] {
    if (!older.length) return tail;
    const tailIds = new Set(tail.map(t => t.id));
    return [...older.filter(t => !tailIds.has(t.id)), ...tail];
  }
  function transcriptKey(t: Transcript): string {
    const turns = t.turns ?? [];
    const last = turns[turns.length - 1];
    const lastBlock = last?.blocks[last.blocks.length - 1];
    const lastBlockLen = lastBlock && 'text' in lastBlock && typeof lastBlock.text === 'string' ? lastBlock.text.length : 0;
    return `${t.cursor}:${turns.length}:${last?.id ?? ''}:${last?.blocks.length ?? 0}:${last?.system.length ?? 0}:${last?.duration_ms ?? -1}:${lastBlock?.kind ?? ''}:${lastBlockLen}:${t.unavailable_reason ?? ''}`;
  }
  async function refresh(signal?: AbortSignal): Promise<boolean> {
    try {
      const t: Transcript = await fetchRoomTranscript(origin, credential, { signal });
      if (signal?.aborted || destroyed) return false;
      error = '';
      loaded = true;
      unavailable = t.unavailable_reason ? 'The agent’s conversation isn’t available for this session yet.' : '';
      const turns = t.turns ?? [];
      if (!earlierTurns.length) {
        hasEarlier = !!t.has_earlier;
        earlierCursor = t.cursor || null;
      }
      const key = transcriptKey(t);
      if (key === lastKey) {
        cadence.unchanged();
        return true;
      }
      lastKey = key;
      cadence.active();
      ctx.provider = (t.provider ?? 'claude') as TranscriptProvider;
      const follow = nearBottom();
      const merged = mergeTurns(earlierTurns, turns);
      conv.transcript = t;
      conv.turns = merged;
      items = stableGroupTurns(merged, itemCache);
      if (follow && followTail) { await tick(); scroller?.scrollTo({ top: scroller.scrollHeight }); }
      return true;
    } catch (e) {
      if (signal?.aborted || destroyed) return false;
      error = loadErrorText(e);
      return false;
    }
  }
  async function loadEarlier(): Promise<void> {
    if (loadingEarlier || !hasEarlier || !earlierCursor) return;
    loadingEarlier = true;
    earlierError = '';
    const el = scroller;
    const prevHeight = el?.scrollHeight ?? 0;
    const prevTop = el?.scrollTop ?? 0;
    try {
      const older = await fetchRoomTranscript(origin, credential, { before: earlierCursor });
      if (destroyed) return;
      const incoming = older.turns ?? [];
      const seen = new Set(earlierTurns.map(t => t.id));
      const fresh = incoming.filter(t => !seen.has(t.id));
      earlierTurns = [...fresh, ...earlierTurns];
      earlierCursor = older.cursor || null;
      hasEarlier = !!older.has_earlier && incoming.length > 0;
      const merged = mergeTurns(earlierTurns, conv.turns);
      conv.turns = merged;
      items = stableGroupTurns(merged, itemCache);
      if (items.length > TURN_WINDOW) {
        followTail = false;
        windowStart = 0;
      }
      await tick();
      if (el) el.scrollTop = prevTop + (el.scrollHeight - prevHeight);
    } catch (e) {
      if (!destroyed) earlierError = loadErrorText(e);
    } finally {
      if (!destroyed) loadingEarlier = false;
    }
  }
  async function showEarlierWindow(): Promise<void> {
    if (winStart <= 0) return;
    const el = scroller;
    const prevHeight = el?.scrollHeight ?? 0;
    const prevTop = el?.scrollTop ?? 0;
    followTail = false;
    windowStart = Math.max(0, winStart - TURN_WINDOW_STEP);
    await tick();
    if (el) el.scrollTop = prevTop + (el.scrollHeight - prevHeight);
  }
  function showLaterWindow(): void {
    const next = winStart + TURN_WINDOW_STEP;
    if (next + TURN_WINDOW >= items.length) {
      followTail = true;
    } else {
      followTail = false;
      windowStart = next;
    }
  }
  async function jumpToLatest(): Promise<void> {
    followTail = true;
    await tick();
    scroller?.scrollTo({ top: scroller.scrollHeight });
  }
  // On screen = laid out and in the viewport; a pane hidden by layout (or
  // scrolled away) reports not intersecting. No IntersectionObserver: always on.
  let onScreen = $state(true);
  $effect(() => {
    const el = scroller;
    if (!el || typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver((entries) => { onScreen = entries.some((e) => e.isIntersecting); });
    io.observe(el);
    return () => io.disconnect();
  });
  $effect(() => {
    if (!onScreen) return;
    // Untracked: the first run reads props/state that must not restart the poll.
    const p = untrack(() => pollWhileVisible((signal) => refresh(signal), { get ms() { return cadence.ms; }, immediate: true }));
    poller = p;
    return () => { p.stop(); if (poller === p) poller = null; };
  });
  let wakeTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    destroyed = true;
    if (wakeTimer) { clearTimeout(wakeTimer); wakeTimer = null; }
    for (const url of blobUrls.values()) URL.revokeObjectURL(url);
    blobUrls.clear();
    itemCache.clear();
  });
  /** Activity: back to the fast cadence and poll now (one chain, lib/poll.ts). */
  function wake(): void {
    cadence.active();
    poller?.now({ background: true });
  }
  function scheduleWake(): void {
    if (wakeTimer) clearTimeout(wakeTimer);
    wakeTimer = setTimeout(() => { wakeTimer = null; wake(); }, 800);
  }

  async function submit(): Promise<void> {
    const text = draft.trim();
    if (!text || grantEpoch === null || sending) return;
    sending = true; sendError = '';
    try { await roomPrompt(origin, credential, grantEpoch, text, true); draft = ''; cadence.active(); if (typeof scheduleWake === 'function') scheduleWake(); else setTimeout(wake, 800); }
    catch (e) { sendError = loadErrorText(e); }
    finally { sending = false; }
  }
  async function interrupt(): Promise<void> {
    if (grantEpoch === null || stopping) return;
    stopping = true;
    try { await roomPrompt(origin, credential, grantEpoch, '\u001b', false); wake(); } catch (e) { sendError = loadErrorText(e); }
    finally { stopping = false; }
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); void submit(); }
  }
</script>

<section class="room-conv" aria-label="Agent conversation">
  <div class="turns" bind:this={scroller}>
    {#if error && !loaded}
      <EmptyState variant="page" icon="comment" tone="error" title="Couldn’t load the conversation" body={error} actionLabel="Retry" onaction={() => (poller ? poller.now() : void refresh())} />
    {:else if !loaded}
      <Skeleton rows={4} label="the conversation" />
    {:else if unavailable}
      <EmptyState variant="page" icon="comment" title="No conversation yet" body={unavailable} />
    {:else if !items.length}
      <EmptyState variant="page" icon="comment" title="No messages yet" body="The agent’s turns appear here as the session runs." />
    {:else}
      {#if hasEarlierWindow}
        <div class="earlier-row">
          <button type="button" class="btn small" onclick={() => void showEarlierWindow()}>
            Show earlier messages ({winStart} hidden)
          </button>
        </div>
      {:else if hasEarlier}
        <div class="earlier-row">
          <button type="button" class="btn small" disabled={loadingEarlier} onclick={() => void loadEarlier()}>
            {loadingEarlier ? 'Loading earlier…' : 'Load earlier messages'}
          </button>
          {#if earlierError}<span class="error">{earlierError}</span>{/if}
        </div>
      {/if}
      {#each visibleItems as item (item.id)}<TurnItem {item} />{/each}
      {#if hasLaterWindow}
        <div class="earlier-row">
          <button type="button" class="btn small" onclick={showLaterWindow}>
            Show newer ({items.length - winEnd})
          </button>
          <button type="button" class="btn small ghost" onclick={() => void jumpToLatest()}>
            Jump to latest
          </button>
        </div>
      {/if}
    {/if}
    {#if error && loaded}<p class="error" use:announceShown={{ text: `Updates paused: ${error}` }}>Updates paused: {error}</p>{/if}
  </div>
  {#if grantEpoch !== null}
    <form class="composer" onsubmit={(e) => { e.preventDefault(); void submit(); }}>
      <textarea dir={detectBlockDirection(draft)} rows="2" bind:value={draft} onkeydown={onKey} placeholder="Message the agent (Enter to send, Shift+Enter for a new line)" aria-label="Message the agent" disabled={sending}></textarea>
      <div class="actions">
        <button type="button" class="btn small" disabled={stopping} onclick={interrupt} title="Interrupt the agent (Esc)">{stopping ? 'Stopping…' : 'Stop'}</button>
        <button class="btn small primary" disabled={sending || !draft.trim()}>{sending ? 'Sending…' : 'Send'}</button>
      </div>
      {#if sendError}<p class="error" use:announceShown={{ text: sendError, assertive: true }}>{sendError}</p>{/if}
    </form>
  {:else}
    <p class="muted hint">Take control of the terminal to message the agent.</p>
  {/if}
</section>

<style>
  .room-conv { display: flex; flex-direction: column; min-height: 0; height: 100%; }
  .turns { flex: 1; min-height: 0; overflow-y: auto; padding: 12px 16px; display: flex; flex-direction: column; gap: 8px; }
  .composer { border-top: 1px solid var(--border); padding: 8px 12px; display: grid; gap: 6px; }
  textarea { width: 100%; resize: vertical; min-height: 44px; font: inherit; unicode-bidi: plaintext; text-align: start; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .muted { color: var(--text-dim); font-size: var(--fs-s); }
  .hint { padding: 8px 12px; border-top: 1px solid var(--border); margin: 0; }
  .error { color: var(--danger); font-size: var(--fs-s); margin: 0; }
  .earlier-row { display: flex; align-items: center; justify-content: center; gap: 8px; padding-block-end: 8px; }
</style>
