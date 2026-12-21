import { reading } from '../../../lib/reading.svelte';
import { conversationScope, initialPosition } from '../../../lib/conversationPosition';
import { tick, untrack } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { PAGE_TURNS, type Conversation } from '../../../lib/stores/transcript.svelte';
import { captureReadingAnchor, restoreReadingAnchor, type ReadingAnchor } from '../../../lib/readingAnchor';
import { countUnread, stableGroupTurns, type RenderItem } from './format';
import { captureFirstTurnAnchor, restoreFirstTurnAnchor } from './conversationScrollHelpers';

// The transcript store already scopes conversations to a daemon and identity.
// Let its LRU evict reading positions too, without retaining any DOM nodes.
type ChatPosition = { head: string; limit: number; anchor: ReadingAnchor };
type ChatPane = { position?: ChatPosition | null; details: SvelteMap<string, boolean> };
const panes = new WeakMap<Conversation, Map<string, ChatPane>>();

function paneFor(conv: Conversation, scope: string): ChatPane {
  const group = panes.get(conv) ?? new Map<string, ChatPane>();
  const pane = group.get(scope) ?? { details: new SvelteMap<string, boolean>() };
  group.delete(scope);
  group.set(scope, pane);
  if (group.size > 8) group.delete(group.keys().next().value!);
  panes.set(conv, group);
  return pane;
}

export function conversationWindow(host: {
  readonly conv: Conversation;
  readonly scope: { workspaceId: string; surface: 'agents' | 'threads' };
  readonly listEl: HTMLDivElement | null;
  readonly colEl: HTMLDivElement | null;
}) {
  const conv = $derived(host.conv);
  const t = $derived(conv.transcript);
  const listEl = $derived(host.listEl);
  const colEl = $derived(host.colEl);
  const scope = $derived(conversationScope([host.scope.workspaceId], listEl, host.scope.surface));
  const pane = $derived(paneFor(conv, scope));
  // Mounted window: sized to the viewport height (bounded 24–80 turns) so long
  // variable-height chats never mount 300+ Markdown trees into the DOM at once.
  // An on-screen keyboard can cut the limit in half. While reading, hold
  // both ends of the current window so it cannot evict the visible turn.
  let listHeight = $state(0);
  let heldLimit = $state<number | null>(null);
  const mountedLimit = $derived.by(() => {
    if (heldLimit !== null) return heldLimit;
    const fit = Math.max(24, Math.min(80, Math.ceil(((listHeight || 720) / 48) * 3)));
    // An entire page may be one folded reply (e.g. a burst of 60 reads).
    // Hiding its first half leaves a single unscrollable row, no way to
    // trigger earlier paging, and the wrong tool count.
    const turns = conv.turns;
    if (fit < PAGE_TURNS && turns.length > fit && turns.slice(-PAGE_TURNS).every(t => t.role === 'assistant')) return PAGE_TURNS;
    return fit;
  });
  const stepSize = $derived(Math.max(12, Math.floor(mountedLimit / 2)));
  const FIRST_MOUNT = 12;
  let mountAll = $state(false);
  let mountedFor: Conversation | null = null;
  let mountRaf = 0;
  // Depend on "a transcript is here" and the conversation — NOT the
  // transcript object: a live delta replaces it every append, and re-running
  // (with a cleanup that cancelled the pending widen) left a working agent's
  // chat stuck at the newest FIRST_MOUNT turns.
  const hasTranscript = $derived(!!conv.transcript);
  $effect(() => {
    const source = conv;
    const list = listEl;
    if (!list || !hasTranscript || mountedFor === source) return;
    mountedFor = source;
    touchedAt = -Infinity; // A gesture in the previous chat belongs to its own scroll position.
    cancelAnimationFrame(mountRaf);
    const saved = pane.position === undefined
      ? initialPosition(panes.get(source), scope, p => p.position)
      : pane.position;
    const start = saved ? untrack(() => source.turns.findIndex((turn) => turn.id === saved.head)) : -1;
    if (saved && start >= 0) {
      mountAll = true;
      atBottom = followTail = false;
      manualStart = start;
      heldLimit = saved.limit;
      anchor = saved.anchor;
      void tick().then(() => {
        if (source === conv && list === listEl) restoreReadingAnchor(list, anchor);
      });
      return;
    }
    heldLimit = null;
    atBottom = followTail = true;
    anchor = null;
    mountAll = false;
    void tick().then(scrollToBottom);
    mountRaf = requestAnimationFrame(() => {
      mountRaf = requestAnimationFrame(() => {
        mountRaf = 0;
        const pinned = untrack(() => atBottom);
        mountAll = true;
        // The older turns land ABOVE the viewport (WebKit has no scroll
        // anchoring, and re-lays them over the next frames with scroll events
        // of its own): stay at the bottom until the reader scrolls.
        if (pinned) {
          settleUntil = performance.now() + SETTLE_MS;
          void tick().then(scrollToBottom);
        }
      });
    });
  });
  $effect(() => () => cancelAnimationFrame(mountRaf));
  let followTail = $state(true);
  let manualStart = $state(0);
  const winStart = $derived(
    followTail
      ? Math.max(0, conv.turns.length - (mountAll ? mountedLimit : FIRST_MOUNT))
      : Math.min(manualStart, Math.max(0, conv.turns.length - mountedLimit)),
  );
  const winEnd = $derived(Math.min(conv.turns.length, winStart + mountedLimit));
  const hasLater = $derived(winEnd < conv.turns.length);
  // Stable items: unchanged responses keep their object across live deltas; clear on session switch.
  const itemCache = new Map<string, RenderItem>();
  let itemCacheSession = '';
  $effect(() => {
    if (conv.key !== itemCacheSession) {
      itemCacheSession = conv.key;
      itemCache.clear();
    }
  });
  const items = $derived(stableGroupTurns(conv.turns.slice(winStart, winEnd), itemCache));
  // The store drops the oldest turns of a very long live chat (TURN_CAP); keep
  // a pinned window on the same turns when the head shifts under it.
  let droppedSeen = { key: '', n: 0 };
  $effect(() => {
    const key = conv.key;
    const n = conv.headDropped;
    const prev = untrack(() => droppedSeen);
    droppedSeen = { key, n };
    if (prev.key !== key || n <= prev.n) return;
    if (!untrack(() => followTail)) manualStart = Math.max(0, untrack(() => manualStart) - (n - prev.n));
  });
  async function loadLater(): Promise<void> {
    if (steppingWindow || !hasLater) return;
    steppingWindow = true;
    const el = listEl, next = manualStart + stepSize, toTail = next + mountedLimit >= conv.turns.length;
    const nextStart = toTail ? Math.max(0, conv.turns.length - mountedLimit) : next;
    let anchorEl: HTMLElement | null = null, anchorOffset = 0;
    if (el) {
      const keepIds = new Set(conv.turns.slice(nextStart, winEnd).map((t) => t.id)), top = el.getBoundingClientRect().top;
      for (const n of el.querySelectorAll<HTMLElement>('.turn[data-turn-id]')) {
        if (!n.dataset.turnId || !keepIds.has(n.dataset.turnId)) continue;
        anchorEl = n; anchorOffset = n.getBoundingClientRect().top - top;
        if (n.getBoundingClientRect().bottom >= top) break;
      }
    }
    try {
      if (toTail) { conv.followLive(); followTail = true; } else manualStart = next;
      await tick();
      if (!el?.isConnected || el !== listEl) return;
      if (anchorEl?.isConnected) {
        const d = anchorEl.getBoundingClientRect().top - el.getBoundingClientRect().top - anchorOffset;
        if (Math.abs(d) >= 0.5) el.scrollTop += d;
      }
      // Another page of the same folded reply can shrink the list below the
      // viewport. No further downward scroll event can reach the live turn.
      if (el.scrollHeight <= el.clientHeight && items.length === 1 &&
          items[0].role === 'assistant' && conv.turns.slice(winEnd).every(t => t.role === 'assistant')) {
        scrollToBottomAll();
      }
    } finally { steppingWindow = false; }
  }
  // ---- scroll: follow the tail unless the reader scrolled up ------------------
  let atBottom = $state(true);
  let lastTop = 0;
  let anchor: ReadingAnchor | null = null;
  function rememberReading(el: HTMLElement): void {
    lastTop = el.scrollTop;
    if (atBottom && !hasLater) {
      pane.position = null;
      anchor = null;
      return;
    }
    const head = conv.turns[winStart]?.id;
    anchor = captureReadingAnchor(el);
    if (!head || !anchor) return;
    pane.position = { head, limit: mountedLimit, anchor };
  }
  let unseen = $state(0);
  // Unread = render items that arrived after the last one seen at the bottom.
  let lastSeenId = $state<string | null>(null);
  $effect(() => {
    if (atBottom && !hasLater) lastSeenId = items[items.length - 1]?.id ?? null;
  });
  const unread = $derived(atBottom ? 0 : countUnread(items.map((i) => i.id), lastSeenId));
  const showPill = $derived(hasLater || !atBottom);
  const pillText = $derived(
    hasLater ? 'Jump to latest' : unread > 0 ? `${unread} new ${unread === 1 ? 'message' : 'messages'}` : unseen > 0 ? 'New activity' : 'Jump to latest',
  );
  // After the first-mount widen: layout-made scroll events must not unpin a
  // reader who never touched the list.
  const SETTLE_MS = 1000;
  const INPUT_MS = 600;
  let settleUntil = 0;
  let touchedAt = -Infinity;
  const touched = (): void => {
    touchedAt = performance.now();
  };
  const bottomGap = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight;
  // The browser can scroll before it delivers the scroll event. A queued
  // bottom pin or a resize restoring the previous anchor would undo that
  // movement. A shorter layout can also clamp scrollTop to a new maximum
  // above the old position. That case still needs anchor restoration.
  const pendingMovement = (el: HTMLElement) => {
    if (performance.now() - touchedAt >= INPUT_MS || el.scrollTop === lastTop) return false;
    return el.scrollTop > lastTop || bottomGap(el) >= 1;
  };
  let scrollRaf = 0;
  let bottomRaf = 0;
  $effect(() => () => {
    cancelAnimationFrame(scrollRaf);
    cancelAnimationFrame(bottomRaf);
  });
  // While reading, freeze the mounted window as well as the scroll offset.
  // Otherwise a long transcript can evict the first visible turn on append.
  $effect(() => {
    if (!reading.pause || !listEl || !mountAll || !followTail) return;
    const list = listEl;
    untrack(() => {
      manualStart = winStart;
      heldLimit = mountedLimit;
      atBottom = followTail = false;
      rememberReading(list);
    });
  });
  function handleScroll(): void {
    const el = listEl;
    if (!el?.isConnected || !el.clientHeight) return;
    const gap = bottomGap(el);
    const now = performance.now();
    if (!reading.pause && gap >= 48 && now < settleUntil && touchedAt < settleUntil - SETTLE_MS) {
      scrollToBottom();
      return;
    }
    // Even an intentional small upward swipe releases follow. Do not
    // re-arm it until the reader actually reaches the end of the message.
    atBottom = !reading.pause && !hasLater && gap < (atBottom && now - touchedAt >= INPUT_MS ? 48 : 1);
    if (atBottom) {
      unseen = 0;
      heldLimit = null;
      followTail = true;
      conv.followLive();
    } else if (followTail && mountAll) {
      manualStart = winStart;
      heldLimit = mountedLimit;
      followTail = false;
    }
    rememberReading(el);
    if (el.scrollHeight <= el.clientHeight) return;
    if (mountAll && !atBottom && el.scrollTop < 220) {
      if (winStart > 0) void stepEarlierWindow();
      else if (t?.has_earlier && !conv.loadingEarlier) void loadEarlier();
    } else if (mountAll && hasLater && gap < 220) {
      void loadLater();
    }
  }
  function onScroll(): void {
    // A tail event can already have queued a pin in this same frame.
    if (bottomRaf && performance.now() - touchedAt < INPUT_MS && listEl && bottomGap(listEl) >= 1) {
      cancelAnimationFrame(bottomRaf);
      bottomRaf = 0;
      atBottom = false;
    }
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      handleScroll();
    });
  }
  function scrollToBottom(): void {
    if (!atBottom || reading.pause) return;
    unseen = 0;
    if (bottomRaf) return;
    bottomRaf = requestAnimationFrame(() => {
      bottomRaf = 0;
      const el = listEl;
      if (!el || !atBottom || reading.pause) return;
      if (pendingMovement(el) && bottomGap(el) >= 1) {
        atBottom = false;
        return;
      }
      el.scrollTop = el.scrollHeight;
      lastTop = el.scrollTop;
    });
  }
  // Live appends: follow when at the bottom, else count them for the pill.
  // (`unseen += 1` would READ `unseen` inside the effect and re-trigger it —
  // an effect loop the app answers with a reload, exactly when you had
  // scrolled up to read while the agent streamed.)
  $effect(() => {
    void conv.tailTick;
    if (untrack(() => atBottom)) void tick().then(scrollToBottom);
    else unseen = untrack(() => unseen) + 1;
  });
  // Stay pinned while the tail grows for any other reason (a highlighted code
  // block, an image loading, the live line appearing) — unless the reader just
  // clicked something (expanding a step at the bottom must not yank the view).
  let lastPointer = 0;
  $effect(() => {
    const col = colEl, list = listEl;
    if (!col || !list || typeof ResizeObserver === 'undefined') return;
    // Measure the viewport and its column together. Updating the window
    // limit inside a resize callback re-sized the column during delivery.
    let measureFrame = 0;
    let viewportChanged = false;
    listHeight = list.clientHeight;
    const ro = new ResizeObserver((entries) => {
      viewportChanged ||= entries.some(e => e.target === list);
      const following = untrack(() => atBottom);
      if (!measureFrame && (viewportChanged || !following)) {
        measureFrame = requestAnimationFrame(() => {
          measureFrame = 0;
          if (viewportChanged && list.clientHeight) listHeight = list.clientHeight;
          viewportChanged = false;
          // Restoring the anchor can reveal a new set of variable-height
          // turns. Do that outside resize delivery and respect new input.
          if (!atBottom && !scrollRaf && !pendingMovement(list)) restoreReadingAnchor(list, anchor);
        });
      }
      if (following && performance.now() - lastPointer > 600) scrollToBottom();
    });
    ro.observe(list);
    ro.observe(col);
    return () => { cancelAnimationFrame(measureFrame); ro.disconnect(); };
  });
  let steppingWindow = false;
  async function stepEarlierWindow(): Promise<void> {
    if (steppingWindow || winStart <= 0) return;
    steppingWindow = true;
    const el = listEl;
    const beforeH = el?.scrollHeight ?? 0;
    const beforeTop = el?.scrollTop ?? 0;
    const anchor = captureFirstTurnAnchor(el);
    try {
      followTail = false;
      manualStart = Math.max(0, winStart - stepSize);
      await tick();
      restoreFirstTurnAnchor(el, anchor, beforeH, beforeTop);
    } finally {
      steppingWindow = false;
    }
  }
  async function loadEarlier(): Promise<void> {
    const el = listEl;
    const beforeH = el?.scrollHeight ?? 0;
    const beforeTop = el?.scrollTop ?? 0;
    const anchor = captureFirstTurnAnchor(el);
    const source = conv;
    const head = source.turns[winStart];
    const oldFirst = source.turns[0];
    await source.loadEarlier();
    if (conv !== source || listEl !== el || source.turns[0] === oldFirst) return;
    // A page is 60 turns, but a phone can mount just 24. Retain half the
    // previous window instead of dropping the reference turn altogether.
    const start = source.turns.findIndex((turn) => turn.id === head?.id);
    if (start < 0) return;
    atBottom = followTail = false;
    heldLimit = mountedLimit;
    manualStart = !el || beforeH <= el.clientHeight ? 0 : Math.max(0, start - stepSize);
    await tick();
    if (el && beforeH > el.clientHeight) restoreFirstTurnAnchor(el, anchor, beforeH, beforeTop);
  }
  function scrollToBottomAll(): void {
    touchedAt = -Infinity;
    conv.followLive();
    heldLimit = null;
    atBottom = followTail = true;
    const list = listEl;
    if (list) rememberReading(list);
    void tick().then(() => {
      if (!reading.pause) return scrollToBottom();
      if (!list || list !== listEl) return;
      list.scrollTop = list.scrollHeight;
      unseen = 0;
      lastSeenId = items[items.length - 1]?.id ?? null;
      rememberReading(list);
    });
  }

  function bindScrollTouch(node: HTMLElement): { destroy(): void } {
    node.tabIndex = 0;
    const onDown = () => { lastPointer = performance.now(); touched(); };
    node.addEventListener('scroll', onScroll, { passive: true });
    node.addEventListener('pointerdown', onDown);
    node.addEventListener('wheel', touched, { passive: true });
    node.addEventListener('touchstart', touched, { passive: true });
    node.addEventListener('keydown', touched);
    return { destroy: () => { node.removeEventListener('scroll', onScroll); node.removeEventListener('pointerdown', onDown); node.removeEventListener('wheel', touched); node.removeEventListener('touchstart', touched); node.removeEventListener('keydown', touched); } };
  }

  return {
    detail(id: string) { return pane.details.get(id); },
    setDetail(id: string, open: boolean) {
      pane.details.set(id, open);
      if (pane.details.size > 256) pane.details.delete(pane.details.keys().next().value!);
    },
    get items() { return items; },
    get hasLater() { return hasLater; },
    get limit() { return mountedLimit; },
    get start() { return winStart; },
    get end() { return winEnd; },
    get unread() { return unread; },
    get showPill() { return showPill; },
    get pillText() { return pillText; },
    release() { atBottom = false; },
    reveal(at: number) {
      if (at < 0 || (at >= winStart && at < winEnd)) return;
      followTail = false;
      heldLimit = mountedLimit;
      manualStart = Math.max(0, at - Math.floor(mountedLimit / 2));
    },
    loadEarlier, loadLater, scrollToBottomAll, bindScrollTouch,
  };
}
