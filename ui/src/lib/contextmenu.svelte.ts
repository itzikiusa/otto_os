// Context menu store — show a native-feeling right-click menu anywhere in the app.
//
// Two ways in:
//   • `ctxMenu.show(e, items)` — from an event. A right-click (`contextmenu`)
//     opens at the cursor. A CLICK on a button (a "⋯" / "New ▾" trigger) or a
//     keyboard activation anchors the menu UNDER that control instead, exactly
//     like `showAt(e.currentTarget, …)`.
//   • `ctxMenu.showAt(el, items, { align })` — anchored to an element: below
//     it, its start edge (`align: 'start'`, default) or end edge (`'end'`)
//     aligned with the trigger's, mirrored in RTL. ContextMenu.svelte measures
//     the real menu, flips above only when that fits, and clamps into the
//     viewport otherwise.
// Either way focus moves into the menu (item 0) and returns to the trigger —
// or to whatever had focus — when it closes. A menu never outlives its
// screen: a route change (a deep link, a notification, Back) closes it.

import { dialogFocusReturn } from './dialogFocus';

export interface MenuItem {
  label?: string;       // omit for a separator
  icon?: string;        // Icon name
  danger?: boolean;
  disabled?: boolean;
  /** A checkable row (sort mode, view, zoom…): `true` draws a check mark in
   *  the icon slot, `false` keeps the slot empty so labels stay aligned. */
  checked?: boolean;
  separator?: boolean;  // true → render a divider
  /** Dim trailing text on the row: a shortcut (⌘\\, ⌥-click) or a short
   *  qualifier. Not part of the accessible name's verb. */
  hint?: string;
  /** Additional text a filter can match, e.g. the address beside an alias. */
  searchText?: string;
  /** Tooltip for the row — most useful on a DISABLED row, to say why (a
   *  disabled row is still hoverable, so the reason isn't lost). */
  title?: string;
  /** In a filterable menu: always visible, never filtered or capped (use for
   *  the fixed action rows above a long data-driven list). */
  pinned?: boolean;
  /** Optional cascading flyout submenu (clamped into the viewport). */
  children?: MenuItem[];
  action?: () => void;
}

export interface MenuOptions {
  /** Show a search input pinned at the top; typing filters non-pinned items. */
  filter?: boolean;
  filterPlaceholder?: string;
  /** Max non-pinned items shown at once (0 = unlimited). The rest collapse
   *  into a "+N more" hint until the query narrows the list. */
  maxVisible?: number;
  /** A wider menu (to 360 px) for rows whose words must all show. */
  wide?: boolean;
}

export interface AnchorOptions extends MenuOptions {
  /** Which trigger edge the menu lines up with (logical: mirrored in RTL). */
  align?: 'start' | 'end';
}

/** The trigger's box, captured when the menu opens. */
export interface AnchorRect {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

const TRIGGER = 'button, a[href], [role="button"], [aria-haspopup], summary';

function visibleRect(el: Element | null | undefined): DOMRect | null {
  if (!el || !el.isConnected) return null;
  const r = el.getBoundingClientRect();
  return r.width > 0 || r.height > 0 ? r : null;
}

class ContextMenuStore {
  open = $state(false);
  x = $state(0);
  y = $state(0);
  /** Set for an anchored menu (showAt / button click); null → open at x/y. */
  anchor: AnchorRect | null = $state(null);
  align: 'start' | 'end' = $state('start');
  items: MenuItem[] = $state.raw([]);
  filter = $state(false);
  filterPlaceholder = $state('Filter…');
  maxVisible = $state(0);
  wide = $state(false);
  query = $state('');
  /** Bumped on every open, so a menu re-opened in the same tick (a ⋯ row
   *  whose action opens another menu) is re-measured and re-focused. */
  seq = $state(0);

  /** Where focus goes back to on close (not reactive). */
  private returnTo: (() => void) | null = null;
  /** The last trigger — the fallback anchor for a menu opened by a control
   *  that is itself hidden (a button collapsed into PageHeader's ⋯ menu).
   *  Held WEAKLY: this store is an app-lifetime singleton, and a strong ref
   *  pinned the last trigger's whole detached page subtree (and every
   *  component closure reachable from it) after the user navigated away. */
  private lastTrigger: WeakRef<HTMLElement> | null = null;

  /** Use the current position while the trigger survives a viewport change. */
  anchorRect(): AnchorRect | null {
    return this.anchor ? visibleRect(this.liveTrigger()) ?? this.anchor : null;
  }

  private routeHooked = false;
  /** The route path (hash without its query) the open menu belongs to. */
  private routePath = '';

  /** Close the open menu on navigation (a deep link, a notification, Back): its
   *  items act on the screen it was opened on. Only a change of the route PATH
   *  counts — a page that rewrites its own query (the IDE syncing `?file=`)
   *  must not take a menu away under the pointer. The trigger being redrawn or
   *  removed does not close it either: headers and rows re-render under an open
   *  menu all the time. */
  private guard(): void {
    if (typeof window === 'undefined') return;
    const pathNow = (): string => window.location.hash.split('?')[0];
    this.routePath = pathNow();
    if (this.routeHooked) return;
    this.routeHooked = true;
    const onRoute = (): void => {
      if (pathNow() !== this.routePath) this.close();
    };
    window.addEventListener('hashchange', onRoute);
    window.addEventListener('popstate', onRoute);
  }

  private liveTrigger(): HTMLElement | null {
    const el = this.lastTrigger?.deref() ?? null;
    if (el && el.isConnected) return el;
    this.lastTrigger = null;
    return null;
  }

  private reset(items: MenuItem[], opts?: MenuOptions): void {
    this.items = items;
    this.filter = opts?.filter ?? false;
    this.filterPlaceholder = opts?.filterPlaceholder ?? 'Filter…';
    this.maxVisible = opts?.maxVisible ?? 0;
    this.wide = opts?.wide ?? false;
    this.query = '';
  }

  private rememberFocus(trigger: HTMLElement | null): void {
    // WebKit does not focus a clicked button, so prefer the trigger itself.
    const active = document.activeElement;
    const inMenu = active instanceof HTMLElement && !!active.closest('.ctx-menu');
    if (trigger && !trigger.closest('.ctx-menu')) this.returnTo = dialogFocusReturn(trigger);
    else if (!inMenu) this.returnTo = dialogFocusReturn(active instanceof HTMLElement ? active : null);
  }

  show(e: MouseEvent | KeyboardEvent, items: MenuItem[], opts?: MenuOptions): void {
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
    const keyboard = !('clientX' in e) || (e.type === 'click' && (e as MouseEvent).detail === 0);
    // A button-opened menu belongs under its button, not at the pointer. (A
    // tall clickable card keeps the pointer position: "under it" is far away.)
    const small = !!el && el.getBoundingClientRect().height <= 48;
    if (el && (keyboard || (e.type === 'click' && small && el.matches(TRIGGER)))) {
      this.showAt(el, items, opts);
      return;
    }
    this.reset(items, opts);
    this.anchor = null;
    this.x = (e as MouseEvent).clientX ?? 0;
    this.y = (e as MouseEvent).clientY ?? 0;
    this.rememberFocus(null);
    this.guard();
    this.seq++;
    this.open = true;
  }

  showAt(el: Element | null | undefined, items: MenuItem[], opts?: AnchorOptions): void {
    const trigger = el instanceof HTMLElement ? el : null;
    let target: HTMLElement | null = trigger;
    let r = visibleRect(trigger);
    if (!r) {
      // Hidden trigger (e.g. clicked from PageHeader's ⋯ menu): anchor to the
      // control that opened the previous menu instead.
      const last = this.liveTrigger();
      r = visibleRect(last);
      target = r ? last : null;
    }
    this.reset(items, opts);
    this.align = opts?.align ?? 'start';
    if (r) {
      this.anchor = { top: r.top, bottom: r.bottom, left: r.left, right: r.right };
    } else {
      // Nothing visible to hang it on: centre-top of the window.
      this.anchor = null;
      this.x = Math.round(window.innerWidth / 2 - 100);
      this.y = Math.round(window.innerHeight / 4);
    }
    if (target) this.lastTrigger = new WeakRef(target);
    this.rememberFocus(target);
    this.guard();
    this.seq++;
    this.open = true;
  }

  close(): void {
    if (!this.open) return;
    this.open = false;
    // Hand focus back only when it is still ours to give: in the menu (about
    // to unmount) or nowhere. An action that focused something else keeps it.
    const active = document.activeElement;
    const ours = !active || active === document.body || (active instanceof HTMLElement && !!active.closest('.ctx-menu'));
    const back = this.returnTo;
    this.returnTo = null;
    // The rows' `action` closures capture whichever component opened the
    // menu; don't keep them (and that component) alive while closed. The
    // clicked item was already taken by the caller, which runs it after this.
    this.items = [];
    if (ours) back?.();
  }
}

export const ctxMenu = new ContextMenuStore();
