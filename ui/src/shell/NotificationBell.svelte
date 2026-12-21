<script lang="ts">
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { effectiveCssZoom } from '../lib/anchorPlace';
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
  import { notifications } from '../lib/stores/notifications.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { copyWithToast } from '../lib/clipboard';
  import type { Notice } from '../lib/api/types';

  let { placement = 'side' }: { placement?: 'side' | 'below' } = $props();

  const panel = lazyComponent(() => import('./NotificationPanel.svelte'));
  let open = $state(false);
  let btnEl = $state<HTMLButtonElement | null>(null);
  let panelEl = $state<HTMLElement | null>(null);
  let panelH = $state(0);
  /** Notice IDs actually viewed in the visible viewport while the panel was open. */
  const viewedIds = new Map<string, string>();
  /** `anchor` = the bell's centre along the caret edge, in panel coordinates. */
  let pos = $state({ top: 0, left: 0, width: 360, maxHeight: 400, anchor: 20 });
  /** Which panel edge carries the caret (physical, so RTL just flips it). */
  let caretSide = $state<'left' | 'right' | 'top'>('left');
  /** Last failed notification mutation (dismiss/read/clear) with inline Retry. */
  let actionError = $state<{ message: string; retry: () => void } | null>(null);

  const PANEL_W = 360;
  const EDGE = 8;
  /** Room between the anchor edge and the panel — the caret sits in it. */
  const GAP = 10;
  /** Keep the caret's centre this far along its edge, so the whole caret (a
   *  14px square → ~20px base) stays clear of the 12px rounded corners. */
  const CARET_MIN = 22;
  // Clamp the panel into the viewport (never flip without a floor) and cap its
  // height to the room left below its top, so the list always scrolls in view.
  function place(): void {
    if (!btnEl) return;
    const z = effectiveCssZoom(btnEl), r = btnEl.getBoundingClientRect();
    const rLeft = r.left / z, rRight = r.right / z, rTop = r.top / z, rBottom = r.bottom / z, rWidth = r.width / z, rHeight = r.height / z;
    const vw = window.innerWidth / z, vh = window.innerHeight / z;
    const width = Math.max(160, Math.min(PANEL_W, vw - EDGE * 2));
    const rtl = getComputedStyle(btnEl).direction === 'rtl';
    let left: number, top: number;
    if (placement === 'side') {
      const edge = btnEl.closest('nav')?.getBoundingClientRect() ?? r;
      left = rtl ? edge.left / z - GAP - width : edge.right / z + GAP;
      top = rTop + rHeight / 2 - 24;
      caretSide = rtl ? 'right' : 'left';
    } else {
      left = rtl ? rLeft : rRight - width;
      top = rBottom + GAP;
      caretSide = 'top';
    }
    left = Math.min(Math.max(left, EDGE), Math.max(EDGE, vw - width - EDGE));
    const minTop = caretSide === 'top' ? EDGE : Math.max(2, Math.min(EDGE, rTop + rHeight / 2 - CARET_MIN));
    top = Math.min(Math.max(top, minTop), Math.max(minTop, vh - EDGE - 200));
    const maxHeight = Math.max(40, Math.min(vh * 0.72, vh - top - EDGE));
    const anchor = caretSide === 'top' ? rLeft + rWidth / 2 - left : rTop + rHeight / 2 - top;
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

  // Focus follows the open dialog through loading, Retry and first paint.
  // Closing before the import resolves must leave focus on the bell.
  $effect(() => {
    if (!open) return;
    void panel.component;
    void panel.error;
    void tick().then(() => {
      if (!open || !panelEl || !isTopLayer()) return;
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

  function toggle(): void {
    if (open) close();
    else {
      if (panel.error) panel.retry();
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

  const pending = $derived(lightMode.active ? 0 : approvalFeed.inWorkspace(ws.currentId).length);
  const unreadCount = $derived(notifications.unreadRows + pending);
  const label = $derived(['Notifications', notifications.unreadRows ? notifications.unreadRows + ' unread' : '',
    pending ? plural(pending, 'approval') : ''].filter(Boolean).join(', '));
  const badge = $derived(unreadCount > 99 ? '99+' : String(unreadCount));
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
          {#if panel.component}
            <panel.component
              {pending} {close} {actionError} {runMarkRead} {runDismiss} {openMore} {copyDetail}
              onview={(id, createdAt) => viewedIds.set(id, createdAt)}
            />
          {:else}
            <div class="panel-status">
              {#if panel.error}
                <LoadState what="notifications" variant="compact" error="Check your connection and try again." empty onretry={() => panel.retry()} />
              {:else}
                <div class="panel-skeleton"><Skeleton rows={2} height={28} label="notifications" /></div>
              {/if}
              <button type="button" class="btn ghost small" onclick={() => close()}>Close</button>
            </div>
          {/if}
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
  .panel-skeleton { flex: 1; }
  .panel-status { display: flex; gap: 8px; align-items: center; justify-content: space-between; overflow: auto; padding: 12px; font-size: var(--fs-s); }
</style>
