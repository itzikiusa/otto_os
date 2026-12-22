<script lang="ts">
  // Sheet-style modal: centered card, dimmed backdrop, Esc / backdrop click to
  // close. `dismissable={false}` (a busy form mid-submit) blocks Esc, the
  // backdrop and the header ✕ — the caller closes it when the work settles.
  import type { Snippet } from 'svelte';
  import { untrack } from 'svelte';
  import { ui } from '../stores/ui.svelte';
  import Icon from './Icon.svelte';
  import { dialogFocusReturn, trapDialogTab } from '../dialogFocus';
  import { backCloses } from '../backCloses';
  import { confirmer } from '../confirm.svelte';

  interface Props {
    title: string;
    width?: number;
    /** Preferred fixed height for forms whose fields change; capped to the backdrop. */
    height?: number;
    onclose: () => void;
    children: Snippet;
    footer?: Snippet;
    /** false blocks Esc / backdrop / ✕ close while the form is busy. */
    dismissable?: boolean;
    /** When true (and no custom `onbeforeclose` is given), asks before discarding changes. */
    dirty?: boolean;
    /** Optional async/sync guard called before closing; return false to keep open. */
    onbeforeclose?: () => boolean | Promise<boolean>;
    /** On a phone the sheet rises from the bottom edge, full width, with
     *  44 px actions — for one decision made with a thumb (an approval). */
    bottom?: boolean;
    /** Full-size viewer. The caller provides its own visible toolbar and close button. */
    fullBleed?: boolean;
  }
  let {
    title,
    width = 460,
    height,
    onclose,
    children,
    footer,
    dismissable = true,
    dirty = false,
    onbeforeclose,
    bottom = false,
    fullBleed = false,
  }: Props = $props();
  const titleId = $props.id();

  let closingGuard = false;
  let closeAccepted = false;
  async function requestClose(): Promise<void> {
    if (!dismissable || closingGuard) return;
    closeAccepted = false;
    if (onbeforeclose) {
      closingGuard = true;
      try {
        if (!(await onbeforeclose())) return;
      } finally {
        closingGuard = false;
      }
    } else if (dirty) {
      closingGuard = true;
      try {
        const ok = await confirmer.ask('Changes in this dialog have not been saved.', {
          title: 'Discard unsaved changes?',
          confirmLabel: 'Discard',
          danger: true,
        });
        if (!ok) return;
      } finally {
        closingGuard = false;
      }
    }
    closeAccepted = true;
    onclose();
  }

  // A drag that starts inside the sheet (selecting text) and ends on the
  // backdrop fires `click` on the backdrop — only a press that BEGAN on the
  // backdrop may close.
  let downOnBackdrop = false;

  let sheetEl = $state<HTMLElement | null>(null);
  // Text-only confirmations need a keyboard stop for their scrolling body.
  // Keep ordinary short sheets out of the Tab order.
  // Observe only the outer body and a single `.sheet-body-inner` wrapper via
  // one ResizeObserver — no subtree MutationObserver({ characterData: true }).
  function scrollableBody(node: HTMLElement) {
    const update = () => {
      if (node.scrollHeight > node.clientHeight + 1) node.tabIndex = 0;
      else node.removeAttribute('tabindex');
    };
    let raf = 0;
    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(() => ((raf = 0), update()));
    };
    const resize = new ResizeObserver(schedule);
    resize.observe(node);
    const inner = node.firstElementChild;
    if (inner) resize.observe(inner);
    // An image that arrives late makes the content taller without resizing
    // either box: the scrollbar's room is always kept.
    node.addEventListener('load', schedule, true);
    update();
    return {
      destroy() {
        if (raf) cancelAnimationFrame(raf);
        resize.disconnect();
        node.removeEventListener('load', schedule, true);
      },
    };
  }
  // `[contenteditable]` covers CodeMirror's content node: without it, focus
  // inside an editor counts as "outside" the list and Tab jumps to the ✕.
  // Native disclosures participate in tab order even without a tabindex.
  // Otherwise Tab from an expanded summary jumps back to the first control.
  const FOCUSABLE =
    'a[href], details > summary:first-of-type, button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [contenteditable="true"], [contenteditable=""], [tabindex]:not([tabindex="-1"])';

  function focusables(): HTMLElement[] {
    if (!sheetEl) return [];
    // offsetParent filters display:none/collapsed elements (a fixed-position
    // sheet still gives its children an offsetParent).
    return Array.from(sheetEl.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
      (el) => el.tabIndex >= 0 && !el.closest('[inert]') && (el.offsetParent !== null || el === document.activeElement),
    );
  }

  // Register as an open overlay so the native browser webview (which paints
  // above the HTML) hides while this modal is up.
  //
  // `untrack` is essential: `pushModal()` does `modalCount += 1`, which READS
  // modalCount. Without untrack the effect would depend on the very state it
  // mutates → it re-runs on every change → infinite push/pop loop
  // (`effect_update_depth_exceeded`), which wedges Svelte's flush and makes the
  // whole UI unclickable (Cancel/Save/✕ all dead). We only want push-on-mount
  // / pop-on-unmount, so the effect must have no reactive dependencies.
  $effect(() => {
    untrack(() => ui.pushModal());
    return () => untrack(() => ui.popModal());
  });

  // Move focus into the sheet on open and hand it back to whatever had it
  // when the modal closes. An explicit `data-autofocus` / `autofocus` control
  // wins (the default button of a confirm, a prompt's field), else the first
  // body control, else the close button.
  // Focusing dispatches synchronous focusin handlers in other components.
  // Keep their reactive reads out of this mount-only lifecycle, or a shell
  // breakpoint can rerun it and queue the old trigger restoration mid-edit.
  $effect(() => untrack(() => {
    const restoreFocus = dialogFocusReturn();
    const els = focusables();
    (
      els.find((el) => el.hasAttribute('data-autofocus') || el.hasAttribute('autofocus')) ??
      els.find((el) => !el.closest('header') && !el.classList.contains('sheet-body')) ??
      els[0]
    )?.focus({ preventScroll: true });
    // Only hand focus back if it is still ours to give: in the sheet (now
    // detached) or dropped on <body>. A sheet whose action moved focus on
    // purpose — New Session's launched terminal takes the keyboard on mount —
    // must not have it yanked back to the trigger as the sheet unmounts.
    const sheet = sheetEl;
    return () =>
      queueMicrotask(() => {
        const active = document.activeElement;
        if (!active || active === document.body || sheet?.contains(active)) restoreFocus();
      });
  }));

  // A phone's Back closes the sheet like Escape (lib/backCloses.ts). Returning
  // false when busy or declined re-arms the history entry for the next Back press.
  $effect(() =>
    untrack(() =>
      backCloses(() => {
        if (!dismissable || closingGuard) return false;
        return requestClose().then(() => closeAccepted);
      }),
    ),
  );

  // Keep focus inside busy sheets when all controls become disabled.
  $effect(() => {
    if (dismissable || !sheetEl) return;
    if (focusables().length === 0 && !sheetEl.contains(document.activeElement)) {
      sheetEl.focus({ preventScroll: true });
    }
  });

  function onKeydown(e: KeyboardEvent) {
    // Fast-path: ignore ordinary typing before touching the DOM.
    if (e.key !== 'Escape' && e.key !== 'Tab' && !(e.metaKey && e.key === '.')) return;
    // A key something inside already handled — CodeMirror closing its
    // completion popup or search panel on Escape, a nested picker — bubbles
    // here with defaultPrevented set. Closing the sheet on top of that throws
    // away the user's edit (same rule as lib/dialogFocus.ts).
    if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
    // Nested pickers are separate sheets. Only the top sheet may trap keys;
    // otherwise an underlying New Session modal steals focus on every Tab.
    const sheets = document.querySelectorAll<HTMLElement>('.sheet[role="dialog"][aria-modal="true"]');
    if (sheets[sheets.length - 1] !== sheetEl) return;
    if (e.key === 'Escape' || (e.metaKey && e.key === '.')) {
      if (e.metaKey && e.key === '.') e.preventDefault();
      e.stopPropagation();
      if (!dismissable) return;
      if (typeof requestClose === 'function') void requestClose();
      else onclose();
    } else if (e.key === 'Tab') {
      // Trap Tab inside the sheet: wrap at the ends, and pull focus back in if
      // it somehow escaped (e.g. a click on the backdrop).
      const els = focusables();
      if (els.length === 0) {
        e.preventDefault();
        sheetEl?.focus?.({ preventScroll: true });
        return;
      }
      trapDialogTab(e, els);
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<div
  class="backdrop"
  class:bottom
  class:fullBleed
  role="presentation"
  onpointerdown={(e) => {
    downOnBackdrop = e.target === e.currentTarget;
  }}
  onclick={(e) => {
    const closes = downOnBackdrop && e.target === e.currentTarget;
    downOnBackdrop = false;
    if (closes && dismissable) void requestClose();
  }}
>
  <!-- Named twice on purpose: aria-labelledby ties the dialog to its visible
       <h2> (what AT announces), and aria-label carries the same text so specs
       and tools that locate a sheet by [aria-label] keep working. -->
  <div
    bind:this={sheetEl}
    class="sheet"
    role="dialog"
    aria-modal="true"
    aria-labelledby={titleId}
    aria-label={title}
    tabindex="-1"
    style:width={fullBleed ? '100%' : `min(${width}px, calc(100vw - 24px))`}
    style:height={height === undefined ? undefined : `${height}px`}
  >
    {#if fullBleed}
      <h2 class="sr-only" id={titleId}>{title}</h2>
    {:else}
    <header>
      <h2 id={titleId} dir="auto">{title}</h2>
      <button class="icon-btn sheet-close" onclick={() => void requestClose()} disabled={!dismissable} aria-label="Close" title="Close" aria-keyshortcuts="Escape">
        <Icon name="x" size={14} />
      </button>
    </header>
    {/if}
    <div class="sheet-body" use:scrollableBody>
      <div class="sheet-body-inner">{@render children()}</div>
    </div>
    {#if footer}
      <footer>{@render footer()}</footer>
    {/if}
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: var(--z-modal);
    background: var(--scrim);
    display: grid;
    /* One track exactly the window's size: an `auto` track grows to a tall
       sheet's own height (a `height` prop of 800 on a 740px phone), and the
       sheet's percentage max-height then resolves against that grown track —
       so the footer was pushed below the window instead of the body scrolling. */
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
    place-items: center;
    animation: otto-fade-in var(--dur-fast) var(--ease-out);
  }
  .sheet {
    /* Size relative to the backdrop (which is `inset:0` → window height), NOT
       100vh — in the transparent overlay-titlebar WKWebView, 100vh resolves to
       the full SCREEN height, making tall modals overflow the window and clip
       the footer/bottom off-screen. */
    max-width: calc(100% - 48px);
    max-height: calc(100% - 64px);
    display: flex;
    flex-direction: column;
    min-height: 0;
    /* The sheet holds forms, so it is OPAQUE (never glass — foundations §7);
       it shares the floating-glass edge + elevation tokens so every floating
       layer reads as one family. */
    background: var(--surface);
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
    animation: otto-pop-in var(--dur-enter) var(--ease-out);
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 12px 16px;
  }
  h2 {
    margin: 0;
    min-width: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    /* A title carrying a path / branch / session name wraps instead of
       pushing the close button out of the sheet. */
    overflow-wrap: anywhere;
  }
  .sheet-body {
    padding: 4px 16px 16px;
    overflow-y: auto;
    flex: 1 1 auto;
    min-height: 0;
    /* Scrolling a field into view keeps its focus ring clear of the edges. */
    scroll-padding-block: 8px;
  }
  .sheet-body-inner {
    min-width: 0;
  }
  /* Focus rings draw inside the control: the scrolling body would clip one drawn outside. */
  .sheet-body :global(:focus-visible) {
    outline-offset: -2px;
  }
  footer {
    display: flex;
    flex-wrap: wrap;
    flex-shrink: 0;
    justify-content: flex-end;
    gap: 8px;
    padding: 12px 16px;
    border-top: 1px solid var(--separator);
  }
  /* Phone & short landscape: maximize usable form area while keeping a clear backdrop rim. */
  @media (max-width: 640px), (max-height: 500px) {
    .backdrop {
      padding-block: var(--safe-top) var(--safe-bottom);
      padding-inline: var(--safe-start) var(--safe-end);
    }
    .sheet {
      max-width: calc(100% - 16px);
      max-height: calc(100% - 16px);
    }
    header {
      padding: 10px 14px;
    }
    .sheet-body {
      padding: 4px 14px 14px;
    }
    footer {
      padding: 10px 14px;
    }
  }
  /* WebKit doesn't lay the content out again when the vertical scrollbar appears:
     the last 10px of every field sat under it, over a false horizontal scrollbar.
     With a mouse the bar's 10px are always kept (inside the 16px padding; an idle
     track is invisible), so the fields never move either. */
  @media (pointer: fine) {
    .sheet-body {
      overflow-y: scroll;
      padding-inline-end: 6px;
    }
  }
  /* Keyboard up on a short screen (a phone on its side keeps ~70 px): the title row steps
     aside, and on a wide screen the body and its actions sit side by side, so the field being
     typed in and the primary action stay in view together (lib/viewportFit.ts sets
     html[data-kb-short]). */
  :global(html[data-kb-short]) .backdrop {
    padding: 4px;
  }
  :global(html[data-kb-short]) .sheet {
    max-block-size: 100%;
    max-inline-size: 100%;
  }
  :global(html[data-kb-short]) header {
    display: none;
  }
  :global(html[data-kb-short]) .sheet-body {
    padding-block: 4px;
  }
  :global(html[data-kb-short]) footer {
    padding-block: 4px;
  }
  @media (min-width: 641px) {
    :global(html[data-kb-short]) .sheet {
      flex-direction: row;
    }
    :global(html[data-kb-short]) footer {
      flex-wrap: nowrap;
      align-items: center;
      border-block-start: 0;
      border-inline-start: 1px solid var(--separator);
    }
  }
  /* `bottom`: a phone sheet docked to the bottom edge, full width. */
  @media (max-width: 640px) {
    .backdrop.bottom {
      place-items: end stretch;
      padding: 0;
    }
    .backdrop.bottom .sheet {
      min-inline-size: 100%;
      max-inline-size: none;
      max-block-size: 85%;
      border-end-start-radius: 0;
      border-end-end-radius: 0;
      padding-block-end: var(--safe-bottom);
    }
    .backdrop.bottom .sheet :global(.btn) {
      min-block-size: 44px;
    }
  }
  /* Touch: a dialog's actions are its primary controls, so they get a finger-sized
     box you can see (the app-wide coarse rule only grows an invisible hit area). */
  @media (pointer: coarse) {
    .sheet :global(.btn) {
      min-block-size: 40px;
    }
    .sheet-close {
      inline-size: 40px;
      block-size: 40px;
      margin-inline-end: -8px;
    }
    .sheet .sheet-body :global(textarea) {
      resize: none; /* a desktop drag grabber, useless under a finger */
    }
  }
  .backdrop.fullBleed .sheet {
    max-width: 100%;
    max-height: 100%;
    height: 100%;
    border: 0;
    border-radius: 0;
    animation: none;
  }
  .backdrop.fullBleed .sheet-body, .backdrop.fullBleed .sheet-body-inner {
    min-height: 0;
    height: 100%;
    overflow: hidden;
    padding: 0;
  }
</style>
