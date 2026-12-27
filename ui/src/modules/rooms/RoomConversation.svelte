<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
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
  import { Conversation, TURN_CAP } from '../../lib/stores/transcript.svelte';
  import { openExternal } from '../../lib/external';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  import { type Poller } from '../../lib/poll';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();
  import type { RoomComposer } from './roomComposer.svelte';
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
    composer: RoomComposer;
  }
  let { origin, credential, sessionId, grantEpoch, composer }: Props = $props();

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
  let scroller: HTMLElement | undefined = $state();
  let lastKey = '';
  let tailDeferred = false;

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
    const raced = blobUrls.get(id);
    if (raced) {
      URL.revokeObjectURL(url);
      return raced;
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
    // The cursor is the oldest record, not a revision. Even a non-final
    // block can change in place (tool results, edits to assistant prose).
    // Compare the bounded page only, never the older pages loaded by hand.
    return JSON.stringify(t);
  }
  async function refresh(signal?: AbortSignal): Promise<boolean> {
    try {
      const t: Transcript = await fetchRoomTranscript(origin, credential, { signal });
      if (signal?.aborted || destroyed) return false;
      error = '';
      loaded = true;
      unavailable = t.unavailable_reason ? 'The agent’s conversation isn’t available for this session yet.' : '';
      const turns = t.turns ?? [];
      const key = transcriptKey(t);
      if (key === lastKey) {
        cadence.unchanged();
        return true;
      }
      lastKey = key;
      cadence.active();
      ctx.provider = (t.provider ?? 'claude') as TranscriptProvider;
      const follow = nearBottom();
      // A poll slides the newest page forward. Retain the contiguous
      // prefix when a reader has paged back (including the first pending
      // page), or turns falling off the tail disappear between pages.
      const preserve = (earlierTurns.length || loadingEarlier || !followTail) && turns.length && t.has_earlier;
      const boundary = preserve ? conv.turns.findIndex(turn => turn.id === turns[0].id) : -1;
      // A history reader can miss a whole page while the tab is hidden.
      // Defer a disjoint tail just as we do at the cap, until they resume.
      if (!followTail && (tailDeferred || (preserve && boundary < 0) || boundary + turns.length > TURN_CAP)) {
        tailDeferred = true;
        return true;
      }
      if (boundary > 0 && boundary + turns.length <= TURN_CAP) {
        earlierTurns = conv.turns.slice(0, boundary);
      } else {
        // After a long gap there may be no overlap. Rebase paging on the
        // actual tail so the missing history can be requested again.
        earlierTurns = [];
        hasEarlier = !!t.has_earlier;
        earlierCursor = t.cursor || null;
      }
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
    const before = earlierCursor;
    const wasFollowing = followTail, start = windowStart;
    const stillHere = () => !destroyed && before === earlierCursor && wasFollowing === followTail && start === windowStart;
    try {
      const older = await fetchRoomTranscript(origin, credential, { before });
      if (!stillHere()) return;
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
      if (stillHere()) earlierError = loadErrorText(e);
    } finally {
      if (!destroyed) loadingEarlier = false;
    }
  }
  async function showEarlierWindow(): Promise<void> {
    if (winStart <= 0) return;
    const el = scroller;
    const prevHeight = el?.scrollHeight ?? 0;
    const prevTop = el?.scrollTop ?? 0;
    // winStart follows windowStart as soon as tail-following is off.
    windowStart = Math.max(0, winStart - TURN_WINDOW_STEP);
    followTail = false;
    await tick();
    if (el) el.scrollTop = prevTop + (el.scrollHeight - prevHeight);
  }
  function resumeTail(): void {
    followTail = true;
    if (tailDeferred) {
      tailDeferred = false;
      lastKey = '';
      wake();
    }
  }
  function showLaterWindow(): void {
    const next = winStart + TURN_WINDOW_STEP;
    if (next + TURN_WINDOW >= items.length) {
      resumeTail();
    } else {
      followTail = false;
      windowStart = next;
    }
  }
  async function jumpToLatest(): Promise<void> {
    resumeTail();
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
    const p = untrack(() => pagePollWhileVisible((signal) => refresh(signal), { get ms() { return cadence.ms; }, immediate: true }, pageActive));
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
    const text = composer.draft.trim();
    if (!text || grantEpoch === null || composer.sending) return;
    composer.sending = true;
    composer.sendError = '';
    try {
      await roomPrompt(origin, credential, grantEpoch, text, true);
      if (composer.draft.trim() === text) composer.draft = '';
      if (!destroyed) { cadence.active(); scheduleWake(); }
    } catch (e) {
      composer.sendError = loadErrorText(e);
    } finally {
      composer.sending = false;
    }
  }
  async function interrupt(): Promise<void> {
    if (grantEpoch === null || composer.stopping) return;
    composer.stopping = true;
    try { await roomPrompt(origin, credential, grantEpoch, '\u001b', false); if (!destroyed) wake(); }
    catch (e) { composer.sendError = loadErrorText(e); }
    finally { composer.stopping = false; }
  }
  function onKey(e: KeyboardEvent) {
    if (e.isComposing || e.keyCode === 229 || e.defaultPrevented) return;
    if (e.key === 'Escape' && !e.repeat && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) {
      e.preventDefault();
      e.stopPropagation();
      void interrupt();
    } else if (e.key === 'Enter' && !isImeComposing(e) && !e.shiftKey) {
      e.preventDefault();
      void submit();
    }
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
      <textarea class="grow" style:--min-rows={3} dir={detectBlockDirection(composer.draft)} bind:value={composer.draft} onkeydown={onKey} placeholder="Message the agent (Enter to send, Shift+Enter for a new line)" aria-label="Message the agent" disabled={composer.sending}></textarea>
      <div class="actions">
        <button type="button" class="btn small" disabled={composer.stopping} onclick={interrupt} title="Interrupt the agent (Esc)">{composer.stopping ? 'Stopping…' : 'Stop'}</button>
        <button type="submit" class="btn small primary" disabled={composer.sending || !composer.draft.trim()}>{composer.sending ? 'Sending…' : 'Send'}</button>
      </div>
      {#if composer.sendError}<p class="error" use:announceShown={{ text: composer.sendError, assertive: true }}>{composer.sendError}</p>{/if}
    </form>
  {:else}
    <p class="muted hint">Take control of the terminal to message the agent.</p>
  {/if}
</section>

<style>
  .room-conv { display: flex; flex-direction: column; min-height: 0; height: 100%; }
  .turns { flex: 1; min-height: 0; overflow-y: auto; padding: 12px 16px; display: flex; flex-direction: column; gap: 8px; }
  .composer { border-top: 1px solid var(--border); padding: 8px 12px; display: grid; gap: 6px; }
  textarea { width: 100%; font: inherit; unicode-bidi: plaintext; text-align: start; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .muted { color: var(--text-dim); font-size: var(--fs-s); }
  .hint { padding: 8px 12px; border-top: 1px solid var(--border); margin: 0; }
  .error { color: var(--danger); font-size: var(--fs-s); margin: 0; }
  .earlier-row { display: flex; align-items: center; justify-content: center; gap: 8px; padding-block-end: 8px; }
</style>
