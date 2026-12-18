<script lang="ts">
  import { getDateTimeFormat } from '../lib/intlCache';
  import ApprovalShortcut from '../lib/components/ApprovalShortcut.svelte';
  import { approvalFeed } from '../lib/stores/approvalFeed.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { lightMode } from '../lib/lightMode.svelte';
  import { plural } from '../lib/plural';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  // Notification center bell: unread badge + an anchored popover of notices.
  //
  // It lives in the Navigator header / collapsed Rail (`side`: the panel opens
  // beside the sidebar edge, a caret pointing back at the bell) and in the
  // phone top bar (`below`: caret on top). The panel is portalled to <body>
  // and positioned `fixed` from the button's rect: the sidebar's
  // `backdrop-filter` makes it the containing block for fixed descendants, so
  // an in-place panel would be clipped to the sidebar.
  //
  // Unread survives OPENING: rows keep their unread dot while the panel is up
  // and are marked read when it closes (you've now seen them). Session notices
  // arrive grouped per session (`notifications.rows`); a row is one button
  // that runs the notice's action.
  import { tick, untrack } from 'svelte';
  import { dialogControls, trapDialogTab } from '../lib/dialogFocus';
  import Icon from '../lib/components/Icon.svelte';
  import ProviderIcon from '../lib/components/ProviderIcon.svelte';
  import { notifications, type NoticeRow } from '../lib/stores/notifications.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { copyWithToast } from '../lib/clipboard';
  import type { Notice } from '../lib/api/types';
  import { rel } from '../lib/stores/now.svelte';

  const NB_TIME_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function fmtNoticeTime(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : NB_TIME_FMT.format(d);
  }

  let { placement = 'side' }: { placement?: 'side' | 'below' } = $props();

  let open = $state(false);
  let btnEl = $state<HTMLButtonElement | null>(null);
  let panelEl = $state<HTMLElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);
  let panelH = $state(0);
  /** Notice IDs actually viewed in the visible viewport while the panel was open. */
  const viewedIds = new Map<string, string>();
  /** `anchor` = the bell's centre along the caret edge, in panel coordinates. */
  let pos = $state({ top: 0, left: 0, width: 360, maxHeight: 400, anchor: 20 });
  /** Which panel edge carries the caret (physical, so RTL just flips it). */
  let caretSide = $state<'left' | 'right' | 'top'>('left');
  /** Notice ids whose full detail is expanded. */
  let expanded = $state<Set<string>>(new Set());
  /** Grouped row keys whose older notices are disclosed. */
  let expandedGroups = $state<Set<string>>(new Set());
  /** Notice ids whose body is visually clamped at current panel width. */
  let clipped = $state<Set<string>>(new Set());
  /** Last failed notification mutation (dismiss/read/clear) with inline Retry. */
  let actionError = $state<{ message: string; retry: () => void } | null>(null);

  const PANEL_W = 360;
  const EDGE = 8;
  /** Room between the anchor edge and the panel — the caret sits in it. */
  const GAP = 10;
  /** Keep the caret's centre this far along its edge, so the whole caret (a
   *  14px square → ~20px base) stays clear of the 12px rounded corners. */
  const CARET_MIN = 22;
  /** Bodies longer than this get a clamped preview + "Show details". */
  const LONG_BODY = 140;
  /** Minimum visible dwell (ms) at >=50% intersection before a row counts as read. */
  const VIEW_DWELL_MS = 600;

  // Clamp the panel into the viewport (never flip without a floor) and cap its
  // height to the room left below its top, so the list always scrolls in view.
  function place(): void {
    if (!btnEl) return;
    const r = btnEl.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const width = Math.min(PANEL_W, vw - EDGE * 2);
    const rtl = getComputedStyle(btnEl).direction === 'rtl';
    let left: number;
    let top: number;
    if (placement === 'side') {
      // Beside the sidebar's edge (not the button's) so the panel never covers
      // the Navigator it was opened from; the caret bridges the short gap back
      // to the bell, which sits at the header's inline-end.
      const edge = btnEl.closest('nav')?.getBoundingClientRect() ?? r;
      left = rtl ? edge.left - GAP - width : edge.right + GAP;
      // Line the panel's head up with the bell (caret ~24px down).
      top = r.top + r.height / 2 - 24;
      caretSide = rtl ? 'right' : 'left';
    } else {
      left = rtl ? r.left : r.right - width;
      top = r.bottom + GAP;
      caretSide = 'top';
    }
    left = Math.min(Math.max(left, EDGE), vw - width - EDGE);
    // A bell near the window top (the Navigator header) may pull the panel a
    // few px above the usual edge margin, so the caret can still meet the
    // bell's centre without landing on the rounded corner.
    const minTop =
      caretSide === 'top' ? EDGE : Math.max(2, Math.min(EDGE, r.top + r.height / 2 - CARET_MIN));
    top = Math.min(Math.max(top, minTop), Math.max(minTop, vh - EDGE - 200));
    const maxHeight = Math.max(40, Math.min(vh * 0.72, vh - top - EDGE));
    const anchor =
      caretSide === 'top' ? r.left + r.width / 2 - left : r.top + r.height / 2 - top;
    pos = { top, left, width, maxHeight, anchor };
  }

  // Caret offset along its edge, kept clear of the rounded corners (and of the
  // real rendered height, which is often below the max).
  const caretAt = $derived.by(() => {
    const span = caretSide === 'top' ? pos.width : panelH || pos.maxHeight;
    return Math.min(Math.max(pos.anchor, CARET_MIN), Math.max(CARET_MIN, span - CARET_MIN));
  });

  /** ui.modalCount right after we registered — anything above it is a layer
   *  opened on top of this panel. */
  let baseModals = 0;

  function isTopLayer(): boolean {
    return !ctxMenu.open && !confirmer.open && !ui.paletteOpen && ui.modalCount <= baseModals;
  }

  $effect(() => {
    if (!open) return;
    // untracked: place() reads/writes caretSide + pos; this effect keys on `open`.
    untrack(place);
    // Register as an overlay so the live browser's native webview (which
    // paints above the HTML) hides while the panel is up. untrack: pushModal
    // reads modalCount — see Modal.svelte.
    untrack(() => {
      ui.pushModal();
      baseModals = ui.modalCount;
    });
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape' && isTopLayer()) {
        e.preventDefault();
        close();
      } else if (e.key === 'Tab' && panelEl && isTopLayer()) {
        trapDialogTab(e, dialogControls(panelEl));
      }
    };
    window.addEventListener('resize', place);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('keydown', onKey);
      untrack(() => ui.popModal());
    };
  });

  // A sheet opened above us (palette, a Modal) would sit UNDER this panel's
  // layer — step aside instead of covering it.
  $effect(() => {
    if (open && (ui.modalCount > baseModals || ui.paletteOpen)) untrack(() => close(false));
  });

  // Focus the first row (else the first control) once the panel is painted.
  $effect(() => {
    if (!open) return;
    void tick().then(() => {
      if (!panelEl) return;
      const first =
        panelEl.querySelector<HTMLElement>('.nb-row') ??
        panelEl.querySelector<HTMLElement>('button:not([disabled])');
      first?.focus();
    });
  });

  // Move a node to <body> for its lifetime (escapes the sidebar's containing block).
  function portal(node: HTMLElement): { destroy(): void } {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  // Load notices once on mount.
  $effect(() => {
    void notifications.ensureLoaded();
  });

  // Track which unread rows stayed meaningfully visible (>=50% intersection for
  // a brief dwell) so quick open/close or a 1px sliver never marks unseen rows read.
  $effect(() => {
    if (!open || !listEl || typeof IntersectionObserver === 'undefined') return;
    void notifications.rows;
    void expandedGroups;
    const dwellTimers = new Map<Element, ReturnType<typeof setTimeout>>();
    const cancelDwell = (target: Element): void => {
      const timer = dwellTimers.get(target);
      if (timer !== undefined) {
        clearTimeout(timer);
        dwellTimers.delete(target);
      }
    };
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting && entry.intersectionRatio >= 0.5) {
            if (!dwellTimers.has(entry.target)) {
              const target = entry.target as HTMLElement;
              dwellTimers.set(
                target,
                setTimeout(() => {
                  dwellTimers.delete(target);
                  const raw = target.dataset.unreadIds;
                  if (!raw) return;
                  const notice = notifications.displayed.find(n => n.id === raw);
                  if (notice) viewedIds.set(raw, notice.created_at);
                  target.dataset.viewed = 'true';
                }, VIEW_DWELL_MS),
              );
            }
          } else {
            cancelDwell(entry.target);
          }
        }
      },
      { root: listEl, threshold: 0.5 },
    );
    for (const el of listEl.querySelectorAll<HTMLElement>('[data-unread-ids]')) {
      io.observe(el);
    }
    return () => {
      for (const timer of dwellTimers.values()) clearTimeout(timer);
      dwellTimers.clear();
      io.disconnect();
    };
  });

  function toggle(): void {
    if (open) close();
    else {
      expanded = new Set();
      expandedGroups = new Set();
      clipped = new Set();
      actionError = null;
      viewedIds.clear();
      open = true;
    }
  }

  /** Close the panel; only rows actually viewed in the panel viewport are marked
   *  read, keeping the explicit "Mark all read" action meaningful for off-screen
   *  rows. Focus returns to the bell unless a row action navigated away. */
  function close(restoreFocus = true): void {
    if (!open) return;
    open = false;
    if (viewedIds.size > 0) {
      const ids = notifications.displayed.filter(n => viewedIds.get(n.id) === n.created_at).map(n => n.id);
      viewedIds.clear();
      void notifications.markManyRead(ids);
    }
    if (restoreFocus) btnEl?.focus();
  }

  function detectClamp(node: HTMLElement, id: string): { update(next: string): void; destroy(): void } {
    let cur = id;
    const check = (): void => {
      const isClamped = node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1;
      if (isClamped === clipped.has(cur)) return;
      clipped = toggled(clipped, cur);
    };
    const raf = requestAnimationFrame(check);
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(check) : null;
    ro?.observe(node);
    return { update(nextId: string) { cur = nextId; check(); }, destroy() { cancelAnimationFrame(raf); ro?.disconnect(); } };
  }

  function dismissNeighbor(trigger: HTMLElement) {
    const row = trigger.closest('.nb-sub-item, .nb-item');
    if (!row || !panelEl) return;
    const rows = Array.from(panelEl.querySelectorAll(row.matches('.nb-item') ? '.nb-item' : '.nb-sub-item'));
    const i = rows.indexOf(row);
    return rows[i + 1] ?? rows[i - 1];
  }

  // A session can wait again under the same notice ID. A rollback or Retry
  // belongs to the original revision, and only while it is still in the bell.
  function noticeSelection(ids?: string[], unread = false): () => string[] {
    const selected = ids && new Set(ids);
    const versions = new Map(notifications.displayed
      .filter(n => (!selected || selected.has(n.id)) && (!unread || !n.read))
      .map(n => [n.id, n.created_at]));
    return () => notifications.displayed
      .filter(n => versions.get(n.id) === n.created_at && (!unread || !n.read))
      .map(n => n.id);
  }

  async function runDismiss(selection: string[], neighbor?: Element): Promise<void> {
    actionError = null;
    const remaining = noticeSelection(selection);
    const ids = remaining();
    // Retry removes the alert button. Return to the same surviving row
    // immediately, without waiting for the server and moving focus again.
    void tick().then(() => {
      if (!open || !panelEl) return;
      const target =
        (neighbor?.isConnected ? neighbor.querySelector<HTMLElement>('.nb-row, .nb-sub-act, .nb-sub-dismiss') : null) ??
        panelEl.querySelector<HTMLElement>('.nb-row') ??
        panelEl.querySelector<HTMLElement>('.panel-head button:not([disabled])') ??
        panelEl;
      target.focus();
    });
    if (ids.length > 1) await notifications.dismissMany(ids);
    else if (ids.length === 1) await notifications.dismiss(ids[0]);
    if (remaining().length) {
      actionError = {
        message: ids.length > 1 ? 'Couldn’t dismiss all selected notifications.' : 'Couldn’t dismiss notification — it was restored.',
        retry: () => void runDismiss(remaining(), neighbor),
      };
    }
  }

  async function runMarkRead(group?: string[], trigger?: HTMLButtonElement): Promise<void> {
    actionError = null;
    if (!group) viewedIds.clear();
    const remaining = noticeSelection(group, true);
    const ids = remaining();
    if (!ids.length) return;
    // The optimistic update removes this button. Move to the disclosure before
    // a delayed response can take focus away from a different control.
    if (trigger && trigger === document.activeElement) {
      trigger.parentElement?.querySelector<HTMLButtonElement>('.nb-group-toggle')?.focus();
    }
    await notifications.markManyRead(ids);
    if (remaining().length) {
      actionError = { message: 'Some notifications are still unread.', retry: () => void runMarkRead(remaining()) };
    }
  }

  function actionLabel(notice: Notice): string | null {
    switch (notice.action?.type) {
      case 'open_url':
        return 'Open link';
      case 'open_session':
        return 'Go to session';
      case 'reauth':
        return 'Re-authenticate';
      case 'open_route':
        return notice.title.includes('waiting for your approval') ? 'Review' : (notice.source_key ?? '').startsWith('session:') && notice.action.route.startsWith('threads/') ? 'Open thread' : 'Open';
      default:
        return null;
    }
  }

  function isLong(n: Notice): boolean {
    return n.body.length > LONG_BODY || n.body.includes('\n');
  }

  function toggled(current: Set<string>, id: string): Set<string> {
    const next = new Set(current);
    if (!next.delete(id)) next.add(id);
    return next;
  }

  function activateNotice(notice: Notice): void {
    void notifications.markRead(notice.id);
    if (notice.action) {
      close(false);
      void notifications.runAction(notice);
    }
  }

  function activate(row: NoticeRow): void {
    const n = row.latest;
    if (!n.action && row.sessionId === null && (isLong(n) || clipped.has(n.id))) expanded = toggled(expanded, n.id);
    activateNotice(n);
  }

  async function copyDetail(n: Notice): Promise<void> {
    await copyWithToast(n.body, 'the notification');
  }

  function openMore(e: MouseEvent): void {
    // Anchor under the ⋯ button (showAt handles keyboard activation & RTL).
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      {
        label: 'Clear all notifications…',
        icon: 'trash',
        danger: true,
        disabled: notifications.displayed.length === 0,
        action: () => void clearAll(),
      },
    ]);
  }

  let clearing = false;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });

  async function clearAll(): Promise<void> {
    if ((typeof clearing === 'boolean' && clearing) || (typeof destroyed === 'boolean' && destroyed)) return;
    // The confirm sheet renders under this layer — step aside first.
    close();
    // The visible list is capped. Capture the versions the person is confirming,
    // including repeated waiting notifications that reuse an ID.
    const confirmed = noticeSelection();
    const count = confirmed().length;
    if (!count) return;
    if (typeof clearing === 'boolean') clearing = true;
    try {
      const ok = await confirmer.ask(
        `Delete the ${plural(count, 'notification')} in this list? This can’t be undone.`,
        { title: 'Clear all notifications', confirmLabel: 'Clear all', danger: true },
      );
      if (!ok || (typeof destroyed === 'boolean' && destroyed)) return;
      await notifications.dismissMany(confirmed());
      if (!(typeof destroyed === 'boolean' && destroyed) && confirmed().length) {
        toasts.error('Couldn’t clear all notifications', 'Some notifications remain. Open the bell to check them.');
      }
    } finally {
      if (typeof clearing === 'boolean') clearing = false;
    }
  }

  const SECTION: Record<NoticeRow['bucket'], string> = { 0: 'Needs you', 1: 'Alerts', 2: 'Recent' };
  const sections = $derived.by(() => {
    const out: { bucket: NoticeRow['bucket']; rows: NoticeRow[] }[] = [];
    for (const r of notifications.rows) {
      const last = out[out.length - 1];
      if (last && last.bucket === r.bucket) last.rows.push(r);
      else out.push({ bucket: r.bucket, rows: [r] });
    }
    return out;
  });

  const pending = $derived(lightMode.active ? 0 : approvalFeed.inWorkspace(ws.currentId).length);
  const unreadCount = $derived(notifications.unreadRows + pending);
  const label = $derived(['Notifications', notifications.unreadRows ? notifications.unreadRows + ' unread' : '',
    pending ? plural(pending, 'approval') : ''].filter(Boolean).join(', '));
  const badge = $derived(unreadCount > 99 ? '99+' : String(unreadCount));
  const allRead = $derived(notifications.displayed.every((n) => n.read));
</script>

<div class="bell-wrap">
  <button
    bind:this={btnEl}
    class="icon-btn bell-btn"
    class:has-unread={unreadCount > 0}
    onclick={toggle}
    aria-label={label}
    aria-haspopup="dialog"
    aria-expanded={open}
    title={label}
  >
    <Icon name="bell" size={14} />
    {#if unreadCount > 0}
      <span class="count-bubble sev-{notifications.unreadSeverity ?? 'info'}" aria-hidden="true">{badge}</span>
    {/if}
  </button>

  {#if open}
    <div class="bell-layer" use:portal>
      <!-- Backdrop closes the panel on any outside interaction. -->
      <div
        class="bell-backdrop"
        onclick={() => close()}
        oncontextmenu={(e) => { e.preventDefault(); close(); }}
        role="presentation"
      ></div>

      <div
        class="nb-pop"
        style="top:{pos.top}px;left:{pos.left}px;width:{pos.width}px;max-height:{pos.maxHeight}px"
      >
        <span
          class="nb-caret at-{caretSide}"
          style="--caret:{caretAt}px"
          aria-hidden="true"
        ></span>
        <div
          bind:this={panelEl}
          bind:offsetHeight={panelH}
          class="panel glass-raised"
          role="dialog"
          aria-modal="true"
          aria-label="Notifications"
        >
          <header class="panel-head">
            <span class="panel-title">Notifications</span>
            <span class="grow"></span>
            <button
              class="btn ghost small"
              onclick={() => void runMarkRead()}
              disabled={allRead}
            >
              Mark all read
            </button>
            <button
              class="btn ghost small nb-more-btn"
              onclick={openMore}
              aria-label="More notification actions"
              title="More notification actions"
            >
              <Icon name="more" size={13} />
            </button>
          </header>

          {#if actionError}
            <div class="nb-action-err">
              <LoadState
                what="notification update"
                variant="compact"
                errorTitle="Action didn’t complete"
                error={actionError.message}
                empty
                onretry={() => actionError?.retry()}
              />
            </div>
          {/if}

          <div class="panel-list" bind:this={listEl}>
            {#if pending}<div class="nb-section"><ApprovalShortcut close={() => close(false)} /></div>{/if}
            {#if notifications.error && notifications.notices.length === 0}
              <LoadState
                what="notifications"
                variant="compact"
                error={notifications.error}
                empty
                onretry={() => void notifications.load()}
              />
            {:else if !notifications.settled}
              <div class="panel-empty">
                <span class="spinner" style="--spinner-size: 18px" aria-hidden="true"></span>
                <Skeleton rows={3} height={36} label="notifications" />
              </div>
            {:else if notifications.rows.length === 0}
              {#if !pending}
                <div class="panel-empty"><Icon name="bell" size={24} /><p>You’re all caught up</p></div>
              {/if}
            {:else}
              <!-- A refresh failed but rows are here (kept, or ingested live
                   from /ws/events): LoadState shows them under its slim
                   "Couldn’t refresh" bar + Retry (S12-305). -->
              <LoadState
                what="notifications"
                error={notifications.error}
                loading={notifications.loading}
                onretry={() => notifications.load()}
              >
              {#each sections as sec (sec.bucket)}
                {#if sections.length > 1}
                  <div class="nb-section">{SECTION[sec.bucket]}</div>
                {/if}
                {#each sec.rows as row (row.key)}
                  {@const n = row.latest}
                  {@const long = row.sessionId === null && (isLong(n) || clipped.has(n.id))}
                  {@const act = actionLabel(n)}
                  {@const unreadGroupIds = row.notices.filter((x) => !x.read).map((x) => x.id)}
                  <div
                    class="nb-item"
                    class:unread={row.unread}
                    data-unread-ids={!n.read ? n.id : undefined}
                  >
                    <button
                      class="nb-row"
                      onclick={() => activate(row)}
                      title={act ?? (long ? (expanded.has(n.id) ? 'Hide details' : 'Show details') : undefined)}
                    >
                      {#if row.severity !== 'info'}
                        <span class="sr-only">{row.severity === 'error' ? 'Error' : 'Warning'}</span>
                      {/if}
                      <span class="nb-dot" aria-hidden="true"></span>
                      <span class="nb-lead" aria-hidden="true">
                        {#if row.provider}
                          <ProviderIcon provider={row.provider} size={16} />
                        {:else if row.severity === 'error'}
                          <span class="nb-sev err"><Icon name="warning" size={14} /></span>
                        {:else if row.severity === 'warn'}
                          <span class="nb-sev warn"><Icon name="warning" size={14} /></span>
                        {:else if row.sessionId}
                          <Icon name="command" size={14} />
                        {:else}
                          <Icon name={n.kind === 'credential' ? 'key' : 'bell'} size={14} />
                        {/if}
                      </span>
                      <span class="nb-main">
                        <span class="nb-line">
                          <span class="nb-title">{row.title}</span>
                          {#if row.provider && row.severity !== 'info'}
                            <span class="nb-sev {row.severity === 'error' ? 'err' : 'warn'}">
                              <Icon name="warning" size={12} />
                            </span>
                          {/if}
                          {#if row.notices.length > 1}
                            <span class="nb-count">×{row.notices.length}</span>
                            <span class="sr-only">notifications</span>
                          {/if}
                          <time class="nb-time" datetime={n.created_at} title={fmtNoticeTime(n.created_at)}>{rel(n.created_at, { compact: true })}</time>
                        </span>
                        {#if row.text}
                          <span class="nb-text" class:one={row.sessionId !== null} title={row.sessionId ? row.text : undefined} use:detectClamp={n.id}>
                            {row.text}
                          </span>
                        {/if}
                      </span>
                      {#if row.unread}<span class="sr-only">Unread</span>{/if}
                      {#if act}<span class="sr-only">{act}</span>{/if}
                    </button>
                    {#if row.notices.length > 1}
                      {@const older = row.notices.slice(1)}
                      {@const groupOpen = expandedGroups.has(row.key)}
                      <div class="nb-group-controls">
                        <button
                          type="button"
                          class="nb-disclose nb-group-toggle"
                          aria-expanded={groupOpen}
                          onclick={() => { expandedGroups = toggled(expandedGroups, row.key); }}
                        >
                          <Icon name={groupOpen ? 'chevronUp' : 'chevronDown'} size={12} />
                          {groupOpen ? 'Hide earlier notices' : `Show ${plural(older.length, 'earlier notice')}`}
                        </button>
                        {#if unreadGroupIds.length > 0}
                          <button type="button" class="nb-disclose nb-group-read" onclick={e => void runMarkRead(unreadGroupIds, e.currentTarget)}>
                            Mark group read
                          </button>
                        {/if}
                      </div>
                      {#if groupOpen}
                        <div class="nb-group-list" role="region" aria-label={`Earlier notices for ${row.title}`}>
                          {#each older as item (item.id)}
                            {@const itemAct = actionLabel(item)}
                            <div class="nb-sub-item" class:unread={!item.read} data-unread-ids={!item.read ? item.id : undefined}>
                              <span class="nb-sub-dot" aria-hidden="true"></span>
                              <div class="nb-sub-main">
                                <div class="nb-sub-head">
                                  <span class="nb-sub-title">{item.title}</span>
                                  <time class="nb-time" datetime={item.created_at} title={fmtNoticeTime(item.created_at)}>{rel(item.created_at, { compact: true })}</time>
                                </div>
                                {#if item.body && item.body !== item.title}
                                  <div class="nb-sub-body">{item.body}</div>
                                {/if}
                                {#if itemAct}
                                  <div class="nb-sub-actions">
                                    <button type="button" class="btn ghost small nb-sub-act" onclick={() => activateNotice(item)}>
                                      {itemAct}
                                    </button>
                                  </div>
                                {/if}
                              </div>
                              <button
                                type="button"
                                class="nb-sub-dismiss"
                                onclick={(e) => void runDismiss([item.id], dismissNeighbor(e.currentTarget))}
                                aria-label={`Dismiss ${item.title}`}
                                title={`Dismiss ${item.title}`}
                              >
                                <Icon name="x" size={12} />
                              </button>
                            </div>
                          {/each}
                        </div>
                      {/if}
                    {/if}
                    {#if long}
                      <button
                        type="button"
                        class="nb-disclose"
                        aria-expanded={expanded.has(n.id)}
                        onclick={() => { expanded = toggled(expanded, n.id); }}
                      >
                        <Icon name={expanded.has(n.id) ? 'chevronUp' : 'chevronDown'} size={12} />
                        {expanded.has(n.id) ? 'Hide details' : 'Show details'}
                      </button>
                      {#if expanded.has(n.id)}
                        <div class="nb-detail">
                          <pre>{n.body}</pre>
                          <button type="button" class="btn ghost small nb-copy" onclick={() => copyDetail(n)}>
                            <Icon name="copy" size={12} /> Copy
                          </button>
                        </div>
                      {/if}
                    {/if}
                    <button
                      type="button"
                      class="nb-dismiss"
                      onclick={(e) => void runDismiss(row.notices.map(x => x.id), dismissNeighbor(e.currentTarget))}
                      aria-label={row.notices.length > 1 ? `Dismiss all ${row.notices.length} notifications for ${row.title}` : `Dismiss ${row.title}`}
                      title={row.notices.length > 1 ? `Dismiss all ${row.notices.length} notifications for ${row.title}` : `Dismiss ${row.title}`}
                    >
                      <Icon name="x" size={12} />
                    </button>
                  </div>
                {/each}
              {/each}
              </LoadState>
            {/if}
          </div>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .bell-wrap { position: relative; display: flex; align-items: center; }
  .bell-btn { position: relative; width: 28px; height: 28px; }
  .bell-btn.has-unread { color: var(--text); }
  /* Coloured by the most severe UNREAD notice: accent for info, then warning / danger. */
  .count-bubble { position: absolute; top: -2px; inset-inline-end: -3px; min-width: 16px; height: 16px; padding: 0 4px; border-radius: var(--radius-m); background: var(--accent-solid); color: var(--accent-contrast); font-size: var(--fs-xs); font-weight: 600; line-height: 16px; text-align: center; box-shadow: 0 0 0 1.5px var(--bg); }
  .count-bubble.sev-warn { background: var(--warning); color: var(--bg); }
  .count-bubble.sev-error { background: var(--danger); color: var(--bg); }

  /* Below the global context menu (9998/9999) so the ⋯ menu opens on top. */
  .bell-backdrop { position: fixed; inset: 0; z-index: calc(var(--z-popover-backdrop) - 2); }
  .nb-pop { position: fixed; z-index: calc(var(--z-popover-backdrop) - 1); display: flex; flex-direction: column; }
  .nb-pop { --glass-tint-raised: var(--surface); --glass-blur-raised: none; }
  .panel { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; border-radius: var(--radius-l); overflow: hidden; }

  /* The caret: a rotated square matched to the panel's surface/border without a second backdrop-filter. */
  .nb-caret { position: absolute; width: 14px; height: 14px; z-index: 1; background: var(--glass-tint-raised); border: 1px solid var(--glass-border); box-shadow: none; transform: rotate(45deg); }
  .nb-caret.at-left {
    left: -6px; /* ui-guards: allow — physical: --caret and the side come from measured screen geometry */
    top: calc(var(--caret) - 7px); border-width: 0 0 1px 1px; clip-path: polygon(0 0, 0 100%, 100% 100%);
  }
  .nb-caret.at-right {
    right: -6px; /* ui-guards: allow — physical: --caret and the side come from measured screen geometry */
    top: calc(var(--caret) - 7px); border-width: 1px 1px 0 0; clip-path: polygon(0 0, 100% 0, 100% 100%);
  }
  .nb-caret.at-top {
    top: -6px;
    left: calc(var(--caret) - 7px); /* ui-guards: allow — physical: --caret and the side come from measured screen geometry */
    border-width: 1px 0 0 1px; clip-path: polygon(0 0, 100% 0, 0 100%);
  }

  @media (prefers-reduced-motion: no-preference) { .nb-pop { animation: otto-fade-in var(--dur-fast) var(--ease-out); } }
  .panel-head { display: flex; align-items: center; gap: 2px; padding-block: 8px; padding-inline: 14px 8px; border-bottom: 1px solid var(--border); flex-shrink: 0; }
  .nb-action-err { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 12px; font-size: var(--fs-xs); color: var(--danger); background: var(--danger-soft); border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .nb-group-controls { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin: -4px 0 6px; margin-inline-start: 40px; }
  .nb-group-controls .nb-disclose { margin: 0; }
  .nb-item:has(.nb-group-controls) .nb-row { padding-block: 6px; min-height: 44px; }
  .panel-title { font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .nb-more-btn { padding: 0 6px; }
  .panel-list { overflow-y: auto; flex: 1; min-height: 0; padding-block: 4px; }
  .panel-empty { display: flex; flex-direction: column; align-items: center; gap: 8px; padding: 36px 24px; color: var(--text-dim); }
  .panel-empty p { margin: 0; font-size: var(--fs-m); }
  .nb-section { padding: 8px 14px 2px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .nb-item { position: relative; margin: 0 4px; border-radius: var(--radius-m); }
  .nb-row { display: flex; align-items: flex-start; gap: 8px; width: 100%; min-height: 48px; padding-block: 8px; padding-inline: 4px 28px; border: none; border-radius: inherit; background: transparent; color: var(--text); text-align: start; font: inherit; cursor: pointer; }
  .nb-row:hover { background: var(--hover); }
  .nb-row:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .nb-dot { width: 7px; height: 7px; margin-top: 6px; border-radius: 50%; flex-shrink: 0; background: transparent; }
  .nb-item.unread .nb-dot { background: var(--accent); }
  .nb-lead { display: grid; place-items: center; width: 18px; height: 18px; flex-shrink: 0; color: var(--text-dim); }
  .nb-sev { display: inline-grid; place-items: center; flex-shrink: 0; }
  .nb-sev.warn { color: var(--warning); }
  .nb-sev.err { color: var(--danger); }
  .nb-main { display: flex; flex-direction: column; gap: 1px; flex: 1; min-width: 0; }
  .nb-line { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .nb-title { flex: 0 1 auto; min-width: 0; font-size: var(--fs-m); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nb-item.unread .nb-title { color: var(--text); font-weight: 600; }
  .nb-count { flex-shrink: 0; padding: 0 4px; border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); line-height: 16px; }
  .nb-time { margin-inline-start: auto; flex-shrink: 0; padding-inline-start: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .nb-text { font-size: var(--fs-s); color: var(--text-dim); line-height: 1.4; word-break: break-word; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .nb-text.one { -webkit-line-clamp: 1; line-clamp: 1; }
  .nb-disclose { display: inline-flex; align-items: center; gap: 4px; margin: -4px 0 6px; margin-inline-start: 40px; padding: 2px 4px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--accent-text); font-size: var(--fs-xs); cursor: pointer; }
  .nb-disclose:hover { background: var(--hover); }
  .nb-disclose:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .nb-group-list { display: flex; flex-direction: column; gap: 4px; margin: 0 8px 8px; margin-inline-start: 40px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .nb-sub-item { display: flex; align-items: flex-start; gap: 6px; padding: 4px 2px; border-block-start: 1px solid var(--separator); }
  .nb-sub-item:first-child { border-block-start: none; padding-block-start: 0; }
  .nb-sub-dot { width: 6px; height: 6px; margin-block-start: 6px; border-radius: 50%; flex-shrink: 0; background: transparent; }
  .nb-sub-item.unread .nb-sub-dot { background: var(--accent); }
  .nb-sub-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .nb-sub-head { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .nb-sub-title { font-size: var(--fs-xs); font-weight: 500; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nb-sub-body { font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.35; word-break: break-word; }
  .nb-sub-actions { margin-block-start: 2px; }
  .nb-sub-act { padding: 1px 6px; font-size: var(--fs-xs); color: var(--accent-text); }
  .nb-sub-dismiss { display: grid; place-items: center; width: 20px; height: 20px; flex-shrink: 0; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; }
  .nb-sub-dismiss:hover { background: var(--hover); color: var(--text); }
  .nb-sub-dismiss:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .nb-detail { position: relative; margin: 0 8px 8px; margin-inline-start: 40px; }
  .nb-detail pre { margin: 0; max-height: 160px; overflow: auto; padding: 8px 10px; padding-inline-end: 64px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1.45; white-space: pre-wrap; word-break: break-word; }
  .nb-copy { position: absolute; top: 4px; inset-inline-end: 4px; }
  .nb-dismiss { position: absolute; top: 8px; inset-inline-end: 6px; display: grid; place-items: center; width: 20px; height: 20px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; opacity: 0; }
  @media (prefers-reduced-motion: no-preference) {
    .nb-dismiss { transition: opacity var(--dur-fast) ease-out, background var(--dur-fast) ease-out; }
  }
  .nb-item:hover .nb-dismiss, .nb-item:focus-within .nb-dismiss { opacity: 1; }
  .nb-dismiss:hover { background: var(--hover); color: var(--text); }
  .nb-dismiss:focus-visible { opacity: 1; outline: 2px solid var(--accent-text); outline-offset: -1px; }
</style>
