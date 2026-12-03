<script lang="ts">
  // Follow the bottom of a runtime thread's timeline while the reader is
  // there (T3's scroll anchoring); scrolled up, new messages are counted
  // into a "N new messages" pill that jumps back down — the terminal
  // conversation view's pill (agents/conversation/ConversationView.svelte),
  // ported for the runtime timeline. Rendered between the scroller and the
  // composer, in the flow: it takes its own short row at the timeline's
  // bottom edge instead of floating over the text it would cover. A request
  // waiting on the person names itself ("Approval needed").
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { didScrollUpByUser, END_BAND, followAfterScroll, followPillText, unreadSince } from './follow';
  import { runtimeViews } from './runtimeView.svelte';

  interface Props {
    sessionId?: string;
    scroller: HTMLDivElement | null;
    /** The projection's last applied sequence: any change is new activity. */
    seq: number | undefined;
    /** The timeline's message ids, oldest first. */
    messageIds: string[];
    /** Key of the first rendered row (follow.ts `timelineRowKey`). */
    firstRow?: string | null;
    /** Set to `firstRow` while the reader is scrolled up, null at the end:
     *  the host renders `renderWindow(rows, cap, holdFrom, …)`. */
    holdFrom?: string | null;
    /** Something waits on the person (attentionDock.ts `attentionPillText`). */
    needs?: string | null;
  }
  let { sessionId, scroller, seq, messageIds, firstRow = null, holdFrom = $bindable(null), needs = null }: Props = $props();

  /** Pinned to the end. Only the reader's own scroll lets go (follow.ts). */
  let atBottom = $state(true);
  /** Scrolled up by more than a screen: the pill offers the way back even with nothing new. */
  let farUp = $state(false);
  let unseen = $state(0);
  let lastSeenId = $state<string | null>(null);

  $effect(() => {
    if (atBottom) lastSeenId = messageIds[messageIds.length - 1] ?? null;
    if (scroller) scroller.dataset.atBottom = atBottom ? '1' : '0';
  });
  // Scrolled up: hold the render window's start where the reader left it.
  $effect(() => {
    const pinned = atBottom;
    untrack(() => {
      const next = pinned ? null : (holdFrom ?? firstRow);
      if (next !== holdFrom) holdFrom = next;
    });
  });
  const unread = $derived(atBottom ? 0 : unreadSince(messageIds, lastSeenId));
  const text = $derived(atBottom ? null : followPillText(unread, unseen, farUp, needs));

  function pin(): void {
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  }
  // A stream lands many events per frame: follow once per frame, from the
  // frame callback (the layout the browser does anyway), never per event —
  // reading scrollHeight after each event forced a layout every time.
  let pinFrame = 0;
  function pinNextFrame(): void {
    if (pinFrame) return;
    pinFrame = requestAnimationFrame(() => {
      pinFrame = 0;
      if (untrack(() => atBottom)) pin();
    });
  }
  $effect(() => () => cancelAnimationFrame(pinFrame));

  $effect(() => {
    const el = scroller;
    const sid = sessionId;
    if (!el) return;
    const savedState = sid ? untrack(() => runtimeViews.getSavedScrollState(sid)) : null;
    // Restore either bottom-trailing (`atBottom`) or the exact scrolled-up offset.
    // If rows haven't laid out yet at mount time (`scrollHeight <= clientHeight`),
    // keep `pendingRestore` armed until ResizeObserver sees real scrollable height.
    let pendingRestore: 'bottom' | number | null =
      savedState === null || savedState.atBottom ? 'bottom' : savedState.scrollTop;
    let hasValidScroll = savedState !== null;
    let lastValidTop = savedState?.scrollTop ?? 0;
    let lastValidAtBottom = savedState?.atBottom ?? true;

    let saveTimer = 0;
    const scheduleSave = (top: number, pinned: boolean): void => {
      if (!sid) return;
      lastValidTop = top;
      lastValidAtBottom = pinned;
      hasValidScroll = true;
      if (saveTimer) clearTimeout(saveTimer);
      saveTimer = window.setTimeout(() => {
        saveTimer = 0;
        runtimeViews.saveScroll(sid, lastValidTop, lastValidAtBottom);
      }, 250);
    };
    const flushSave = (): void => {
      if (saveTimer) {
        clearTimeout(saveTimer);
        saveTimer = 0;
      }
      if (!sid) return;
      if (el.isConnected && el.clientHeight > 0 && el.scrollHeight > el.clientHeight && pendingRestore === null) {
        runtimeViews.saveScroll(sid, el.scrollTop, untrack(() => atBottom));
      } else if (hasValidScroll) {
        runtimeViews.saveScroll(sid, lastValidTop, lastValidAtBottom);
      }
    };

    const applyPendingRestore = (): boolean => {
      if (pendingRestore === null) return false;
      if (!el.isConnected || el.clientHeight === 0 || el.scrollHeight <= el.clientHeight) return false;
      const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
      if (pendingRestore === 'bottom') {
        el.scrollTop = el.scrollHeight;
        atBottom = true;
        farUp = false;
        pendingRestore = null;
      } else {
        const target = Math.min(pendingRestore, maxTop);
        el.scrollTop = target;
        const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
        atBottom = gap < END_BAND;
        farUp = gap > el.clientHeight;
        // Keep armed if content is still expanding toward a deeper saved offset.
        if (maxTop >= pendingRestore) pendingRestore = null;
      }
      scheduleSave(el.scrollTop, untrack(() => atBottom));
      return true;
    };

    if (savedState !== null) {
      atBottom = savedState.atBottom;
    }
    applyPendingRestore();
    el.dataset.atBottom = untrack(() => (atBottom ? '1' : '0'));
    // The reader's input; a scroll within this window of it is theirs
    // (iOS momentum keeps scrolling after the finger lifts).
    let gestureAt = -Infinity;
    const gesture = (): void => {
      gestureAt = performance.now();
      pendingRestore = null;
    };
    let lastTop = el.scrollTop;
    let lastScrollHeight = el.scrollHeight;
    let lastClientHeight = el.clientHeight;
    const onScroll = (): void => {
      // Ignore synthetic scroll=0 events emitted while detached or hidden (`display: none`).
      if (!el.isConnected || el.clientHeight === 0) return;
      const byUser = performance.now() - gestureAt < 600;
      if (pendingRestore !== null && !byUser) {
        if (applyPendingRestore()) {
          lastTop = el.scrollTop;
          lastScrollHeight = el.scrollHeight;
          lastClientHeight = el.clientHeight;
        }
        return;
      }
      const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
      const up = didScrollUpByUser(el.scrollTop, lastTop, el.scrollHeight, lastScrollHeight);
      lastTop = el.scrollTop;
      lastScrollHeight = el.scrollHeight;
      lastClientHeight = el.clientHeight;
      atBottom = followAfterScroll(atBottom, gap, byUser, up);
      farUp = gap > el.clientHeight;
      if (gap < END_BAND) unseen = 0;
      if (el.scrollHeight > el.clientHeight) {
        scheduleSave(el.scrollTop, atBottom);
      }
    };
    // Observe both `.rt-scroll` (viewport height changes when `.rt-dock` banners
    // mount/unmount) and `.rt-stream` (all streaming rows, images, and folds
    // added after mount) so bottom-following never misses late layout growth.
    const grown = new ResizeObserver(() => {
      if (!el.isConnected || el.clientHeight === 0) return;
      const sh = el.scrollHeight;
      const ch = el.clientHeight;
      const changed = sh !== lastScrollHeight || ch !== lastClientHeight;
      lastScrollHeight = sh;
      lastClientHeight = ch;
      if (performance.now() - gestureAt < 600) {
        onScroll();
      } else if (pendingRestore !== null && applyPendingRestore()) {
        lastTop = el.scrollTop;
      } else if (changed && untrack(() => atBottom)) {
        // Single rAF scroll pin without read-after-write synchronous reflow.
        const nextTop = Math.max(0, sh - ch);
        lastTop = nextTop;
        pinNextFrame();
        if (sh > ch) scheduleSave(nextTop, true);
      }
    });
    grown.observe(el);
    const stream = el.querySelector('[data-runtime-stream]') ?? el.firstElementChild;
    if (stream) grown.observe(stream);
    const keys = (e: KeyboardEvent): void => {
      if (['PageUp', 'PageDown', 'Home', 'End', 'ArrowUp', 'ArrowDown', ' '].includes(e.key)) gesture();
    };
    const opts = { passive: true } as const;
    el.addEventListener('scroll', onScroll, opts);
    el.addEventListener('wheel', gesture, opts);
    el.addEventListener('touchmove', gesture, opts);
    el.addEventListener('pointerdown', gesture, opts);
    el.addEventListener('keydown', keys);
    return () => {
      flushSave();
      grown.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('wheel', gesture);
      el.removeEventListener('touchmove', gesture);
      el.removeEventListener('pointerdown', gesture);
      el.removeEventListener('keydown', keys);
    };
  });

  // New events: follow when pinned, else count them for the pill
  // (read untracked — `unseen += 1` here would re-trigger this effect).
  $effect(() => {
    void seq;
    if (untrack(() => atBottom)) pinNextFrame();
    else unseen = untrack(() => unseen) + 1;
  });

  function jump(): void {
    pin();
    atBottom = true;
    farUp = false;
    unseen = 0;
    if (scroller) {
      if (sessionId) runtimeViews.saveScroll(sessionId, scroller.scrollTop, true);
      if (!scroller.hasAttribute('tabindex')) scroller.setAttribute('tabindex', '-1');
      scroller.focus({ preventScroll: true });
    }
  }

  /** Jump straight to the latest message (⌘↓ shortcut). */
  export function jumpToLatest(): void {
    jump();
  }

  /** Unpin bottom-following before prepending older history above the viewport. */
  export function releaseBottom(): void {
    atBottom = false;
    if (scroller) scroller.dataset.atBottom = '0';
  }
</script>

{#if text}
  <div class="rt-follow">
    <button type="button" class="rt-pill" class:needs data-testid="runtime-new-pill" data-unread={unread} title="Jump to the latest message" onclick={jump}>
      <Icon name="arrowDown" size={12} />
      {text}
    </button>
  </div>
{/if}

<style>
  .rt-follow {
    display: flex;
    justify-content: center;
    flex: none;
    padding-block: 4px;
    padding-inline: 12px;
  }
  .rt-pill {
    inline-size: max-content;
    max-inline-size: calc(100% - 24px);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 10px 12px;
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-xs);
    font-weight: 600;
    white-space: nowrap;
    box-shadow: var(--glass-shadow);
    cursor: pointer;
    z-index: var(--z-sticky);
  }
  .rt-pill:hover {
    background: var(--hover);
  }
  .rt-pill.needs {
    border-color: color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
    color: var(--warning);
  }
  @media (pointer: coarse) {
    .rt-pill {
      min-block-size: var(--hit-min);
    }
  }
  .rt-pill:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
</style>
