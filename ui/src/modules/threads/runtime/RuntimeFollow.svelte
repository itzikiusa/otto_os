<script lang="ts">
  // Follow the bottom of a runtime thread's timeline while the reader is
  // there (T3's scroll anchoring); scrolled up, new messages are counted
  // into a "N new messages" pill that jumps back down — the terminal
  // conversation view's pill (agents/conversation/ConversationView.svelte),
  // ported for the runtime timeline. The pill overlays the scroller so its
  // appearance leaves the timeline's height and visible lines in place.
  import { captureReadingAnchor, restoreReadingAnchor, revealReadingAnchor, type ReadingAnchor } from '../../../lib/readingAnchor';
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { didScrollUpByUser, END_BAND, layoutPosition, followAfterScroll, followPillText, unreadSince } from './follow';
  import { runtimeViews } from './runtimeView.svelte';

  interface Props {
    sessionId?: string;
    readingScope: string;
    onlatest: () => void;
    scroller: HTMLDivElement | null;
    hasNewer?: boolean;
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
  let { sessionId, readingScope, onlatest, scroller, seq, hasNewer = false, messageIds, firstRow = null, holdFrom = $bindable(null), needs = null }: Props = $props();

  /** Pinned to the end. Only the reader's own scroll lets go (follow.ts). */
  let atBottom = $state(true);
  let unseen = $state(0);
  let lastSeenId = $state<string | null>(null);

  $effect(() => {
    if (atBottom) lastSeenId = messageIds[messageIds.length - 1] ?? null;
    if (scroller) {
      scroller.dataset.atBottom = atBottom ? '1' : '0';
      if (atBottom) delete scroller.dataset.paged;
    }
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
  // On a tablet a whole screen can be most of the history. Make the
  // return control available as soon as the reader leaves the live end.
  const text = $derived(atBottom ? null : followPillText(unread, unseen, true, needs));

  function pin(): void {
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  }
  // A stream lands many events per frame: follow once per frame, from the
  // frame callback (the layout the browser does anyway), never per event —
  // reading scrollHeight after each event forced a layout every time.
  let pinFrame = 0;
  let lastTop = 0;
  let consumePendingScroll = (): void => {};
  let anchor: ReadingAnchor | null = null;
  let cancelRestore = (): void => {};
  function pinNextFrame(): void {
    if (pinFrame) return;
    pinFrame = requestAnimationFrame(() => {
      pinFrame = 0;
      consumePendingScroll();
      if (untrack(() => atBottom)) pin();
    });
  }
  $effect(() => () => cancelAnimationFrame(pinFrame));

  $effect(() => {
    const el = scroller;
    const sid = sessionId;
    if (!el) return;
    const scope = readingScope;
    const savedState = sid ? untrack(() => layoutPosition(scope, key => runtimeViews.getSavedScrollState(sid, key))) : null;
    anchor = savedState?.anchor ?? null;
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
        runtimeViews.saveScroll(sid, lastValidTop, lastValidAtBottom, scope, anchor);
      }, 250);
    };
    const flushSave = (): void => {
      if (saveTimer) {
        clearTimeout(saveTimer);
        saveTimer = 0;
      }
      if (!sid) return;
      if (el.isConnected && el.clientHeight > 0 && el.scrollHeight > el.clientHeight && pendingRestore === null) {
        runtimeViews.saveScroll(sid, el.scrollTop, untrack(() => atBottom), scope, anchor);
      } else if (hasValidScroll) {
        runtimeViews.saveScroll(sid, lastValidTop, lastValidAtBottom, scope, anchor);
      }
    };

    const applyPendingRestore = (): boolean => {
      if (pendingRestore === null) return false;
      if (!el.isConnected || el.clientHeight === 0 || el.scrollHeight <= el.clientHeight) return false;
      const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
      if (pendingRestore === 'bottom') {
        el.scrollTop = el.scrollHeight;
        atBottom = true;
        pendingRestore = null;
      } else if (restoreReadingAnchor(el, anchor)) {
        atBottom = false;
        pendingRestore = null;
      } else {
        const target = Math.min(pendingRestore, maxTop);
        el.scrollTop = target;
        const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
        atBottom = gap < END_BAND;
        // Keep armed if content is still expanding toward a deeper saved offset.
        if (maxTop >= pendingRestore) pendingRestore = null;
      }
      scheduleSave(el.scrollTop, untrack(() => atBottom));
      return true;
    };

    atBottom = savedState?.atBottom ?? true;
    if (anchor) el.dataset.paged = '1';
    const releaseRow = anchor ? revealReadingAnchor(el, anchor) : null;
    applyPendingRestore();
    // content-visibility first lays out offscreen rows at an estimated height.
    // Keep the original anchor across the first layout and its scroll clamp,
    // until expanded code and the real row heights have reached the DOM.
    let restoreFrame = 0;
    if (anchor) {
      restoreFrame = requestAnimationFrame(() => {
        restoreReadingAnchor(el, anchor);
        restoreFrame = requestAnimationFrame(() => {
          restoreFrame = 0;
          restoreReadingAnchor(el, anchor);
          releaseRow?.();
        });
      });
    }
    cancelRestore = () => {
      if (restoreFrame) releaseRow?.();
      cancelAnimationFrame(restoreFrame);
      restoreFrame = 0;
      pendingRestore = null;
    };
    el.dataset.atBottom = untrack(() => (atBottom ? '1' : '0'));
    // The reader's input; a scroll within this window of it is theirs
    // (iOS momentum keeps scrolling after the finger lifts).
    let gestureAt = -Infinity;
    let gestureTop: number | null = null;
    let scrollbarPointer: number | null = null;
    const gesture = (event?: Event): void => {
      gestureAt = performance.now();
      gestureTop = el.scrollTop;
      cancelRestore();
      // A pin queued by the stream can race the first scroll event. Give the
      // browser one frame to report movement. If an inner block consumed the
      // gesture the timeline is still following and the deferred pin runs.
      if (pinFrame && (event?.type === 'touchmove' || (event instanceof WheelEvent && event.deltaY < 0))) {
        cancelAnimationFrame(pinFrame);
        pinFrame = requestAnimationFrame(() => {
          pinFrame = 0;
          if (untrack(() => atBottom)) pinNextFrame();
        });
      }
    };
    lastTop = el.scrollTop;
    let lastScrollHeight = el.scrollHeight;
    let lastClientHeight = el.clientHeight;
    let lastClientWidth = el.clientWidth;
    const onScroll = (): void => {
      // Ignore synthetic scroll=0 events emitted while detached or hidden (`display: none`).
      if (!el.isConnected || el.clientHeight === 0) return;
      if (restoreFrame) return;
      gestureTop = null;
      // WebKit can clamp scrollTop and fire scroll before ResizeObserver
      // when a rotation halves the wrapped source's height. Do not replace
      // the saved line with whichever line now occupies its old pixel.
      const resized = el.clientWidth !== lastClientWidth || el.clientHeight !== lastClientHeight;
      const clamped = el.scrollHeight < lastScrollHeight && el.scrollTop < lastTop &&
        el.scrollHeight - el.clientHeight - el.scrollTop < 1;
      if (!atBottom && anchor && (resized || clamped) && restoreReadingAnchor(el, anchor)) {
        lastTop = el.scrollTop;
        lastScrollHeight = el.scrollHeight;
        lastClientHeight = el.clientHeight;
        lastClientWidth = el.clientWidth;
        return;
      }
      const byUser = scrollbarPointer !== null || performance.now() - gestureAt < 600;
      if (pendingRestore !== null && !byUser) {
        if (applyPendingRestore()) {
          lastTop = el.scrollTop;
          lastScrollHeight = el.scrollHeight;
          lastClientHeight = el.clientHeight;
        }
        return;
      }
      const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
      // Paging and resize record the corrected scrollTop before the browser
      // delivers its scroll event. That echo isn't a step back toward the end,
      // even inside END_BAND on the first few pixels of a trackpad gesture.
      if (!atBottom && anchor && el.scrollTop === lastTop && gap >= 1) {
        scheduleSave(lastTop, false);
        return;
      }
      const up = didScrollUpByUser(el.scrollTop, lastTop, el.scrollHeight, lastScrollHeight);
      lastTop = el.scrollTop;
      lastScrollHeight = el.scrollHeight;
      lastClientHeight = el.clientHeight;
      atBottom = !hasNewer && followAfterScroll(atBottom, gap, byUser, up);
      anchor = atBottom ? null : captureReadingAnchor(el);
      if (gap < END_BAND) unseen = 0;
      if (el.scrollHeight > el.clientHeight) {
        scheduleSave(el.scrollTop, atBottom);
      }
    };
    // Compositor input can land after scroll dispatch and before ResizeObserver
    // or a queued pin. Never undo that first movement using the previous line.
    consumePendingScroll = () => {
      if (gestureTop !== null && el.scrollTop !== gestureTop && performance.now() - gestureAt < 600) onScroll();
    };
    // Observe both `.rt-scroll` (viewport height changes when `.rt-dock` banners
    // mount/unmount) and `.rt-stream` (all streaming rows, images, and folds
    // added after mount) so bottom-following never misses late layout growth.
    const grown = new ResizeObserver(() => {
      if (!el.isConnected || el.clientHeight === 0) return;
      consumePendingScroll();
      const sh = el.scrollHeight;
      const ch = el.clientHeight;
      const changed = sh !== lastScrollHeight || ch !== lastClientHeight;
      lastScrollHeight = sh;
      lastClientHeight = ch;
      lastClientWidth = el.clientWidth;
      if (pendingRestore === 'bottom' && sh > ch) {
        // Setting scrollTop while WebKit is delivering the first resize
        // can lay out virtual rows and resize this stream a second time.
        pendingRestore = null;
        lastTop = sh - ch;
        pinNextFrame();
      } else if (pendingRestore !== null && applyPendingRestore()) {
        lastTop = el.scrollTop;
      } else if (!untrack(() => atBottom)) {
        // A reflow is not a scroll gesture. Keep the visible text in place
        // even if it happened during touch momentum, before the next paint.
        restoreReadingAnchor(el, anchor);
        lastTop = el.scrollTop;
      } else if (changed) {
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
    const pointerDown = (e: PointerEvent): void => {
      if (e.target !== el || e.pointerType === 'touch' || el.scrollHeight <= el.clientHeight) return;
      const x = e.clientX - el.getBoundingClientRect().left;
      if (x >= el.clientLeft && x < el.clientLeft + el.clientWidth) return;
      scrollbarPointer = e.pointerId;
      gesture();
    };
    const endDrag = (e: PointerEvent): void => {
      if (e.pointerId !== scrollbarPointer) return;
      scrollbarPointer = null;
      gesture();
    };
    const keys = (e: KeyboardEvent): void => {
      if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey) return;
      if (e.target instanceof Element && e.target.closest('button, a, input, textarea, select, summary, [contenteditable]')) return;
      if (['PageUp', 'PageDown', 'Home', 'End', 'ArrowUp', 'ArrowDown', ' '].includes(e.key)) gesture();
    };
    const opts = { passive: true } as const;
    el.addEventListener('scroll', onScroll, opts);
    el.addEventListener('wheel', gesture, opts);
    el.addEventListener('touchmove', gesture, opts);
    el.addEventListener('pointerdown', pointerDown, opts);
    window.addEventListener('pointerup', endDrag, opts);
    window.addEventListener('pointercancel', endDrag, opts);
    el.addEventListener('keydown', keys);
    return () => {
      flushSave();
      cancelRestore();
      consumePendingScroll = () => {};
      grown.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('wheel', gesture);
      el.removeEventListener('touchmove', gesture);
      el.removeEventListener('pointerdown', pointerDown);
      window.removeEventListener('pointerup', endDrag);
      window.removeEventListener('pointercancel', endDrag);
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
    cancelRestore();
    pin();
    atBottom = true;
    unseen = 0;
    if (scroller) {
      if (sessionId) runtimeViews.saveScroll(sessionId, scroller.scrollTop, true, readingScope);
      if (!scroller.hasAttribute('tabindex')) scroller.setAttribute('tabindex', '-1');
      scroller.focus({ preventScroll: true });
    }
  }

  /** Preserve the first retained visible message when paging newer rows. */
  export function capturePageAnchor(keep: ReadonlySet<string>): () => void {
    const el = scroller;
    if (!el) return () => {};
    let current = captureReadingAnchor(el);
    if (!current || !keep.has(current.id)) {
      current = null;
      const top = el.getBoundingClientRect().top;
      for (const node of el.querySelectorAll<HTMLElement>('[data-rt-msg],[data-rt-work]')) {
        const attribute = node.hasAttribute('data-rt-msg') ? 'data-rt-msg' : 'data-rt-work';
        const id = node.getAttribute(attribute);
        if (!id || !keep.has(id)) continue;
        const rect = node.getBoundingClientRect();
        current = { attribute, id, rowTop: rect.top - top };
        if (rect.bottom >= top) break;
      }
    }
    return () => {
      if (restoreReadingAnchor(el, current)) {
        anchor = current;
        lastTop = el.scrollTop;
      }
    };
  }

  /** Jump straight to the latest message (⌘↓ shortcut). */
  export function jumpToLatest(): void {
    jump();
  }

  /** The prepend already compensated for inserted rows. Its scroll event
   *  must keep the original reading anchor, even if a newly inserted row
   *  now peeks above it and is still at its estimated height. */
  export function recordPrepend(before: ReadingAnchor | null): void {
    if (!scroller || atBottom) return;
    anchor ??= before;
    lastTop = scroller.scrollTop;
  }

  /** Unpin bottom-following before prepending older history above the viewport. */
  export function releaseBottom(): void {
    cancelRestore();
    atBottom = false;
    if (scroller) scroller.dataset.atBottom = '0';
  }
</script>

{#if text}
  <div class="rt-follow">
    <!-- Keep the tight keyboard layout until click. Blurring at mousedown
         moves the button above the finger before mouseup on short screens. -->
    <button type="button" onmousedown={(e) => e.preventDefault()} class="rt-pill" class:needs data-testid="runtime-new-pill" data-unread={unread} title="Jump to the latest message" onclick={onlatest}>
      <Icon name="arrowDown" size={12} />
      {text}
    </button>
  </div>
{/if}

<style>
  .rt-follow {
    display: flex;
    justify-content: center;
    position: absolute;
    inset-inline: 0;
    inset-block-end: 4px;
    z-index: var(--z-sticky);
    pointer-events: none;
    padding-block: 4px;
    padding-inline: max(12px, env(safe-area-inset-left), env(safe-area-inset-right));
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
    pointer-events: auto;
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
