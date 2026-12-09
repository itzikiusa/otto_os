// Global keyboard map (spec §7.4). One window-level keydown listener which
// translates chords into named actions; App.svelte supplies the dispatcher.
//
// ⌘K palette (focuses the floating bar when it's mounted) · ⌘I ask Otto (plain English) · ⌘⇧B broadcast · ⌘⇧R hard reload · ⌘1 rail ·
// ⌘J right panel · ⌘T new session · ⌘W close tab (⌃⇧T / ⌃⇧W in a browser tab,
// which reserves the ⌘ pair for itself) ·
// ⌃Tab / ⌃⇧Tab cycle tabs · ⌘[ / ⌘] prev/next session · ⌃1…⌃9 jump to session N ·
// ⌘D / ⌘⇧D splits · ⌘F find (terminal) ·
// ⌘+ / ⌘- / ⌘0 zoom (app zoom, or terminal font-size when a terminal is focused) ·
// ⌘\ side-by-side pane (open a picker / close)

export type KeyAction =
  | 'palette'
  | 'askOtto'
  | 'triage'
  | 'broadcast'
  | 'hardReload'
  | 'settings'
  | 'updateCLIs'
  | 'toggleRail'
  | 'toggleRight'
  | 'newSession'
  | 'closeTab'
  | 'reopenTab'
  | 'nextTab'
  | 'prevTab'
  | 'nextSession'
  | 'prevSession'
  | 'jumpSession'
  | 'splitVertical'
  | 'splitHorizontal'
  | 'find'
  | 'appZoomIn'
  | 'appZoomOut'
  | 'appZoomReset'
  | 'termZoomIn'
  | 'termZoomOut'
  | 'termZoomReset'
  | 'navBack'
  | 'navForward'
  | 'toggleSidePane'
  | 'snip';

/** Mutable context the Terminal component updates on focus/blur. */
export const keyContext: {
  terminalFocused: boolean;
  /** focused terminal (or its find input) / CodeEditor registers its find
   *  opener here — see routeFind below */
  openFind: (() => void) | null;
  /** The in-app floating bar has focus: ⌃1–⌃4 switch ITS spaces. */
  barFocused: boolean;
  /** A mounted page may claim ⌘-chords (and ⌃Tab / ⌃1–9) before the global map
   *  sees them (the API client's ⌘T / ⌘D, Threads' / Git's tab chords). Return
   *  true when handled; the page clears it on unmount. */
  pageChords: ((e: KeyboardEvent) => boolean) | null;
  /** Page-level ⌘F handler (e.g. Git's GraphSearchBar), consulted by `routeFind`
   *  before falling back to `FindInPage`. Return true when handled. */
  pageFind: (() => boolean) | null;
  /** ⌘B / ⌥⌘B: the page's list pane / Detail pane toggle, when it has one
   *  (lib/components/side/pageNav.svelte.ts sets these). */
  listPaneToggle: () => (() => void) | null;
  detailPaneToggle: () => (() => void) | null;
} = {
  terminalFocused: false,
  openFind: null,
  barFocused: false,
  pageChords: null,
  pageFind: null,
  listPaneToggle: () => null,
  detailPaneToggle: () => null,
};

// ── ⌘F routing ────────────────────────────────────────────────────────────
// Focus-owned find (`keyContext.openFind`: a focused terminal, its own find
// input, a focused CodeEditor) wins. Otherwise the active session pane's
// terminal still owns ⌘F while it is on screen: a click on the pane header,
// a side panel or empty chrome moves focus off the xterm, and the page-wide
// FindInPage walks DOM text — a WebGL terminal has none, a DOM one only its
// visible rows. Only then does ⌘F fall back to the page.
//
// "Still owns" is scoped to where the user last WAS: a session embedded next
// to other content (a loop's timeline, a swarm board, the Agents right panel)
// must not steal ⌘F from a click on that content — clicking plain text moves
// focus to <body>, so focus alone can't tell. The last pointerdown / focusin
// target (capture phase, installKeyMap) must lie inside the owner's pane; no
// interaction yet counts as "in the active pane".

/** A terminal that takes ⌘F without holding focus (Terminal `findRank`). */
export interface FindOwner {
  /** > 0 while it can take ⌘F (mounted, bound, visible); highest wins —
   *  the focused split pane over another view of the same session. */
  rank(): number;
  /** Its pane (header included): the last interaction must be inside it. */
  pane(): Element | null;
  open(): void;
}

const findOwners = new Set<FindOwner>();

/** Target of the last pointerdown / focusin anywhere in the document. */
let lastInteraction: Element | null = null;

/** Record where the user last pointed or focused (exported for the tests). */
export function noteInteraction(target: EventTarget | null): void {
  const el = target && typeof (target as Element).closest === 'function' ? (target as Element) : null;
  // Chrome that only relays ⌘F (the phone quick-action bar) keeps the last
  // real interaction.
  if (el?.closest('[data-find-neutral]')) return;
  lastInteraction = el;
}

/** The last interaction allows a pane owner inside `pane` to take ⌘F. */
function interactedIn(pane: Element | null): boolean {
  if (!lastInteraction) return true;
  if (!pane || lastInteraction.closest('.rpanel')) return false;
  return pane.contains(lastInteraction);
}

function shown(el: Element): boolean {
  const check = (el as Element & { checkVisibility?: (o?: object) => boolean }).checkVisibility;
  if (typeof check === 'function') return check.call(el, { visibilityProperty: true });
  return (el as HTMLElement).offsetParent !== null;
}

/** Register a pane find owner; returns the unregister (an `$effect` cleanup). */
export function registerFindOwner(o: FindOwner): () => void {
  findOwners.add(o);
  return () => {
    findOwners.delete(o);
  };
}

/** Focus sits where ⌘F means "search HERE", not the session pane: a text
 *  field / editor outside any terminal, or anything under an open modal. */
function focusClaimsFind(): boolean {
  // Visible ones only: the compact right-panel Drawer stays mounted, hidden,
  // with role=dialog + aria-modal (shell/Drawer.svelte).
  for (const d of document.querySelectorAll('[role="dialog"][aria-modal="true"], dialog[open]')) {
    if (shown(d)) return true;
  }
  const el = document.activeElement as HTMLElement | null;
  if (!el || el.closest('.xterm')) return false;
  return (
    el.tagName === 'INPUT' ||
    el.tagName === 'TEXTAREA' ||
    el.tagName === 'SELECT' ||
    el.isContentEditable ||
    !!el.closest('.cm-editor')
  );
}

/** ⌘F / the phone toolbar's find: focused owner → active session pane's
 *  terminal → `fallback` (the page-wide find). */
export function routeFind(fallback: () => void): void {
  if (keyContext.openFind) {
    keyContext.openFind();
    return;
  }
  if (!focusClaimsFind()) {
    let best: FindOwner | null = null;
    let bestRank = 0;
    for (const o of findOwners) {
      const r = o.rank();
      if (r > bestRank && interactedIn(o.pane())) {
        best = o;
        bestRank = r;
      }
    }
    if (best) {
      best.open();
      return;
    }
  }
  if (keyContext.pageFind?.()) return;
  fallback();
}

/** Minimal shape of the focused element `editorOwnsChord` needs (kept
 *  structural so the unit test can pass a stub instead of a DOM node). */
export interface FocusLike {
  tagName?: string;
  isContentEditable?: boolean;
  closest?: (selector: string) => unknown;
}

/** True when a ⌘-chord belongs to the focused text editor rather than the
 *  global map: inside a CodeMirror `.cm-editor`, ⌘D, ⌘[ / ⌘], ⌘U / ⌘⇧U and
 *  ⌘I are CM's own commands; ⌘U / ⌘⇧U are also left alone in any plain
 *  input/textarea/contenteditable (a global install is never what a typist
 *  meant). ⌘K, ⌘W, ⌘T, ⌘J, ⌘1, ⌘F and zoom keep working everywhere. */
export function editorOwnsChord(
  e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'altKey'>,
  focused: FocusLike | Element | null | undefined,
): boolean {
  if (!focused || e.altKey) return false;
  const el = focused as FocusLike;
  const k = e.key.toLowerCase();
  const inEditor = !!el.closest?.('.cm-editor');
  if (k === 'u') {
    return (
      inEditor ||
      el.tagName === 'INPUT' ||
      el.tagName === 'TEXTAREA' ||
      el.isContentEditable === true
    );
  }
  if (!inEditor) return false;
  if (k === 'd' || k === 'i') return !e.shiftKey;
  return e.key === '[' || e.key === ']';
}

/** True on a Mac (or iPhone/iPad) client — where ⌘ exists and ⌃ chords
 *  belong to the text system (⌃K kill-line, ⌃T transpose, ⌃F/⌃B/⌃D/⌃W emacs
 *  motion & delete in every NSTextView-backed field). */
export function isMacPlatform(
  nav: { platform?: string; userAgent?: string } | undefined = typeof navigator !== 'undefined'
    ? navigator
    : undefined,
): boolean {
  if (!nav) return false;
  return /Mac|iPhone|iPad|iPod/.test(nav.platform || nav.userAgent || '');
}

/** Whether a keydown carries the app's command modifier. ⌘ always does. ⌃
 *  stands in for ⌘ ONLY on a non-Mac client (Windows/Linux remote browsers have
 *  no ⌘) and never in a focused terminal, where ⌃D/⌃K/⌃B/⌃F/… are the
 *  shell's (EOF, kill-line, readline motion). On a Mac ⌃K/⌃T/⌃F/⌃D/⌃W are text
 *  editing chords in every field — treating them as ⌘ hijacked typing and let
 *  ⌃W close (end) the active session. */
export function appModifier(
  e: Pick<KeyboardEvent, 'metaKey' | 'ctrlKey'>,
  term: boolean,
  mac: boolean,
): boolean {
  return e.metaKey || (e.ctrlKey && !term && !mac);
}

/** What a window chord does while a dialog (Modal / confirm) is open: the
 *  window behind it must not change under the user. ⌘W closes the TOP dialog
 *  (like a macOS sheet), and anything that would open, switch, split or reload
 *  behind it is dropped. View-only chords (zoom, find, sidebar) still run. */
export type ModalKeyVerdict = 'run' | 'drop' | 'dismiss';

const DROP_UNDER_MODAL = new Set<string>([
  'palette', 'askOtto', 'triage', 'broadcast', 'hardReload', 'settings', 'updateCLIs',
  'newSession', 'reopenTab', 'nextTab', 'prevTab', 'nextSession', 'prevSession',
  'jumpSession', 'splitVertical', 'splitHorizontal', 'navBack', 'navForward',
  'toggleSidePane',
  // native menu ids (lib/menu.ts)
  'new-session', 'new-workspace', 'session-restart', 'session-kill', 'settings',
]);

export function modalKeyVerdict(action: string, modalOpen: boolean): ModalKeyVerdict {
  if (!modalOpen) return 'run';
  if (action === 'closeTab' || action === 'close-tab') return 'dismiss';
  return DROP_UNDER_MODAL.has(action) ? 'drop' : 'run';
}

/** Close the top dialog the way Esc does — Modal.svelte only lets the TOP
 *  sheet react, and honours `dismissable={false}` (a busy form stays). */
export function dismissTopDialog(): void {
  const target = (document.activeElement as HTMLElement | null) ?? document.body;
  target.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
}

/** Whether the mounted page claims the ⌘`key` chord a browser-tab alias
 *  (⌃⇧T / ⌃⇧W) stands for: the claim sees a plain ⌘`key` keydown, so a page
 *  handles the alias exactly like the chord (digit chords match on `code`). */
export function pageClaimsAlias(key: string): boolean {
  const claim = keyContext.pageChords;
  return !!claim && claim(new KeyboardEvent('keydown', { key, code: /^\d$/.test(key) ? `Digit${key}` : '', metaKey: true, cancelable: true }));
}

/** `index` is the 1-based session number for the `jumpSession` action. */
export type KeyDispatcher = (action: KeyAction, e: KeyboardEvent, index?: number) => void;

/** Install the global key map. Returns an uninstall fn. */
export function installKeyMap(dispatch: KeyDispatcher): () => void {
  const mac = isMacPlatform();
  const handler = (e: KeyboardEvent) => {
    // O(1) fast-path: skip ordinary unmodified keystrokes without DOM queries.
    if (!e.metaKey && !e.ctrlKey && !e.altKey && e.key !== 'Backspace' && e.key !== 'Escape' && e.key !== '?') {
      return;
    }
    // Ask the DOM too: a Terminal that focuses itself on mount does so before
    // its focus listener exists, so the flag alone can miss a focused xterm.
    const term =
      keyContext.terminalFocused ||
      !!(document.activeElement as HTMLElement | null)?.closest?.('.xterm');
    const mod = appModifier(e, term, mac);

    // Bare Backspace outside an editable element: WKWebView's legacy default
    // is "navigate back", which silently loses page state when the user just
    // missed a text field (or a grid/canvas owns the key). Kill the default;
    // component handlers (canvas node delete, chip removal…) still run.
    if (e.key === 'Backspace' && !mod && !e.altKey && !term) {
      const el = document.activeElement as HTMLElement | null;
      const editable =
        !!el &&
        (el.tagName === 'INPUT' ||
          el.tagName === 'TEXTAREA' ||
          el.tagName === 'SELECT' ||
          el.isContentEditable ||
          !!el.closest('.cm-editor, .xterm'));
      if (!editable) e.preventDefault();
      return;
    }

    // ⌃Tab cycling (ctrl specifically, also when meta absent; shift = previous).
    if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Tab') {
      if (!term && keyContext.pageChords?.(e)) return;
      e.preventDefault();
      dispatch(e.shiftKey ? 'prevTab' : 'nextTab', e);
      return;
    }

    // ⌃⇧T / ⌃⇧W → new session / close tab. These are ALIASES for ⌘T / ⌘W,
    // which a browser TAB reserves for itself (new tab / close tab) at a level
    // above the page: the keydown never reaches us, so preventDefault can't
    // help. The ⌘ chords stay bound — they do arrive in the desktop shell and
    // in an installed PWA / `--app=` window — and these give a keyboard route
    // when Otto is just a tab, which is how it's reached remotely.
    // (macOS browsers leave ⌃⇧T / ⌃⇧W free. On Windows/Linux Chrome, Ctrl+Shift+T
    // is "reopen closed tab" — the same reservation, and no chord escapes it
    // there; Otto's own shell is macOS-only.)
    // A page's own ⌘T / ⌘W claim (keyContext.pageChords) wins for the alias
    // too, exactly as for the chord it stands in for.
    if (e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey) {
      const k = e.key.toLowerCase();
      if (k === 't' || k === 'w') {
        e.preventDefault();
        if (!term && pageClaimsAlias(k)) return;
        dispatch(k === 't' ? 'newSession' : 'closeTab', e);
        return;
      }
    }

    // ⌃1…⌃9 → jump straight to the Nth session tab (ctrl specifically, so it
    // doesn't collide with ⌘1 = toggle rail). Handled before the meta switch.
    if (e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey && e.key >= '1' && e.key <= '9') {
      // Inside the floating bar ⌃1–⌃4 pick a space (the bar's own handler).
      if (keyContext.barFocused && e.key <= '4') return;
      if (!term && keyContext.pageChords?.(e)) return;
      e.preventDefault();
      dispatch('jumpSession', e, Number(e.key));
      return;
    }

    if (!mod) return;
    // A focused CodeMirror owns ⌘D / ⌘[ / ⌘] / ⌘U / ⌘I (select next match,
    // indent, undo selection, select parent syntax). CM skips keydowns that
    // are already defaultPrevented, so the global map must not even touch
    // them — otherwise ⌘U in an editor launched "Update all CLIs".
    if (!term && editorOwnsChord(e, document.activeElement)) return;
    // Page-scoped chords (e.g. the API client's ⌘D or the IDE's ⌥⌘R / ⌥⌘L /
    // ⌥⌘O / ⌥⌘S) win over the global map while that page is mounted — outside
    // a terminal, which owns its keys.
    if (!term && keyContext.pageChords?.(e)) return;
    // ⌥⌘B → the page's Detail pane (lib/components/side/DetailPane). `code`:
    // ⌥ turns the key into "∫" on a Mac.
    if (!term && e.altKey && !e.shiftKey && e.code === 'KeyB') {
      const toggle = keyContext.detailPaneToggle();
      if (toggle) {
        e.preventDefault();
        toggle();
      }
      return;
    }
    // No global chord uses ⌥ as a modifier — match exactly so an ⌥-augmented
    // combo never triggers the plain-⌘ action (e.g. ⌥⌘T must not fire ⌘T's
    // "new session"; the DB editor binds ⌥⌘T for a new query tab).
    if (e.altKey) return;

    // ⌘⇧← / ⌘⇧→ → navigate back / forward through page history. Skip when an
    // editable element (input/textarea/contenteditable/CodeMirror) is focused,
    // since that chord selects text there.
    if (e.shiftKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      const el = document.activeElement as HTMLElement | null;
      const editable =
        !!el &&
        (el.tagName === 'INPUT' ||
          el.tagName === 'TEXTAREA' ||
          el.isContentEditable ||
          !!el.closest('.cm-editor'));
      if (editable) return;
      e.preventDefault();
      dispatch(e.key === 'ArrowLeft' ? 'navBack' : 'navForward', e);
      return;
    }

    switch (e.key.toLowerCase()) {
      case 'k':
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('palette', e);
        return;
      case ',':
        // ⌘, → Settings (works even if the native menu bridge isn't attached)
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('settings', e);
        return;
      case 'i':
        // ⌘I → straight to the plain-English "Ask Otto" box.
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('askOtto', e);
        return;
      case 'u':
        // ⌘U / ⌘⇧U → update all agent CLIs (spawns the Update CLIs session).
        // Both chords intentionally: ⌘⇧U predates the exact-modifier pass and
        // stays supported; nothing else binds it.
        e.preventDefault();
        dispatch('updateCLIs', e);
        return;
      case 'a':
        if (e.shiftKey) {
          // ⌘⇧A → cross-workspace triage bar (approvals + waiting sessions).
          // Plain ⌘A stays native select-all.
          e.preventDefault();
          dispatch('triage', e);
          return;
        }
        return;
      case 'b':
        if (e.shiftKey) {
          // ⌘⇧B → plain-English box pre-filled to broadcast.
          e.preventDefault();
          dispatch('broadcast', e);
          return;
        }
        // ⌘B → hide / show the page's list pane (ListDetail); nothing on a
        // page without one, so a field's own ⌘B is untouched there.
        {
          const toggle = term ? null : keyContext.listPaneToggle();
          if (toggle) {
            e.preventDefault();
            toggle();
          }
        }
        return;
      case 's':
        if (e.shiftKey) {
          // ⌘⇧S → snip: interactive screen capture → annotation editor.
          // (Plain ⌘S stays free — browsers claim it for "save page".)
          e.preventDefault();
          dispatch('snip', e);
          return;
        }
        return;
      case '1':
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('toggleRail', e);
        return;
      case 'j':
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('toggleRight', e);
        return;
      case 't':
        // ⌘T → new session · ⌘⇧T → reopen closed tab (browser convention; only
        // reaches us in the desktop shell / PWA — a browser TAB reserves it).
        // ⌥⌘T is NOT ours (the DB editor uses it).
        e.preventDefault();
        dispatch(e.shiftKey ? 'reopenTab' : 'newSession', e);
        return;
      case 'w':
        if (e.shiftKey) return;
        e.preventDefault();
        dispatch('closeTab', e);
        return;
      case 'd':
        // ⌘D vertical split, ⌘⇧D horizontal split — both intended.
        e.preventDefault();
        dispatch(e.shiftKey ? 'splitHorizontal' : 'splitVertical', e);
        return;
      case 'f':
        // ⌘F → find. ⇧⌘F is NOT find (the DB editor uses it for Format), nor
        // ⌃⌘F (the native View ▸ Enter Full Screen).
        if (e.shiftKey || (e.ctrlKey && e.metaKey)) return;
        e.preventDefault();
        dispatch('find', e);
        return;
      case 'r':
        // ⌘⇧R → hard-reload the UI (like a browser refresh). All sessions live
        // in the daemon, so they survive — this just re-fetches fresh state and
        // clears any stale in-memory UI. Requires Shift (plain ⌘R is left alone).
        if (e.shiftKey) {
          e.preventDefault();
          dispatch('hardReload', e);
        }
        return;
    }

    // ⌘\ → open the side-by-side pane (a module picker) or close it.
    if (e.key === '\\' && !e.shiftKey) {
      e.preventDefault();
      dispatch('toggleSidePane', e);
      return;
    }

    // ⌘[ / ⌘] → previous / next session tab.
    if (e.key === '[' || e.key === ']') {
      e.preventDefault();
      dispatch(e.key === '[' ? 'prevSession' : 'nextSession', e);
      return;
    }

    // zoom chords — '=' is the unshifted '+' key
    if (e.key === '=' || e.key === '+') {
      e.preventDefault();
      dispatch(term ? 'termZoomIn' : 'appZoomIn', e);
      return;
    }
    if (e.key === '-') {
      e.preventDefault();
      dispatch(term ? 'termZoomOut' : 'appZoomOut', e);
      return;
    }
    if (e.key === '0') {
      e.preventDefault();
      dispatch(term ? 'termZoomReset' : 'appZoomReset', e);
    }
  };

  const note = (e: Event) => noteInteraction(e.target);
  window.addEventListener('keydown', handler, { capture: true });
  window.addEventListener('pointerdown', note, { capture: true });
  window.addEventListener('focusin', note, { capture: true });
  return () => {
    window.removeEventListener('keydown', handler, { capture: true });
    window.removeEventListener('pointerdown', note, { capture: true });
    window.removeEventListener('focusin', note, { capture: true });
  };
}

// ---------------------------------------------------------------------------
// Cheat-sheet data — the single source of truth for the `?` overlay
// (ShortcutsOverlay.svelte). Keep these rows in sync with the chords handled
// above so the overlay stays accurate; the overlay derives entirely from this.
// The Help guide's tables (modules/help/sections/keyboard-shortcuts.md) carry
// the SAME groups and rows — unit/keymapHelp.test.ts fails on any drift, so
// add a chord in both places (md: `⌃1` – `⌃4` ranges, backticked keys).
// ---------------------------------------------------------------------------

export interface ShortcutBinding {
  /** display chord, e.g. "⌘K" or "⌃1…⌃9" */
  keys: string;
  /** what it does */
  label: string;
}

export interface ShortcutGroup {
  category: string;
  bindings: ShortcutBinding[];
}

export const KEYMAP: ShortcutGroup[] = [
  {
    category: 'App and navigation',
    bindings: [
      { keys: '⌘K', label: 'Floating bar — commands and Ask Otto (the palette sheet on phone, tablet, in a pop-out or with the bar hidden)' },
      { keys: '⌘I', label: 'Ask Otto in plain English (not in a code editor)' },
      { keys: '⌘,', label: 'Open Settings' },
      { keys: '?', label: 'Show the keyboard shortcut sheet' },
      { keys: '⌘1', label: 'Show or hide the sidebar' },
      { keys: '⌘B', label: 'Hide or show this page\'s list (Threads, Files, Tables …)' },
      { keys: '⌥⌘B', label: 'Hide or show this page\'s details pane' },
      { keys: '⌘J', label: 'Show or hide the Side panel' },
      { keys: '⌘⇧← / ⌘⇧→', label: 'Go back / forward through the pages you visited (not while typing in a field)' },
      { keys: '⌘\\', label: 'Open or close the side-by-side pane' },
      { keys: '⌥-click', label: 'On a sidebar item: open it side by side' },
      { keys: '⌥↑ / ⌥↓', label: 'In the sidebar: move a Favorite up / down (any row while customizing)' },
      { keys: '⌘F', label: 'Find: in the focused terminal or query editor, else in the active session\'s terminal, otherwise on the page' },
      { keys: '⌘⇧R', label: 'Reload the UI. Sessions keep running in the daemon' },
      { keys: '⌘U / ⌘⇧U', label: 'Update all installed agent CLIs (asks first; not in a text field)' },
      { keys: '⌘⇧S', label: 'Take a snip: capture a screen region and annotate it' },
      { keys: '⌘⇧B', label: 'Broadcast a message to your sessions' },
      { keys: '⌘⇧A', label: 'Open the cross-workspace triage bar (approvals and waiting sessions)' },
    ],
  },
  {
    category: 'Command bar',
    bindings: [
      { keys: '↑ / ↓', label: 'Move through the results' },
      { keys: '↵', label: 'Run the selected row' },
      { keys: '⌘↵', label: 'Ask Otto with what you typed' },
      { keys: '⌃1…⌃4', label: 'Switch space (while the bar has focus)' },
      { keys: 'Esc', label: 'Close space settings, clear the text, then close the bar' },
      { keys: '⇥', label: 'In the palette sheet: switch between Commands and Plain English' },
      { keys: '⌘↵', label: 'In Plain English mode: plan the request' },
    ],
  },
  {
    category: 'Sessions and tabs',
    bindings: [
      { keys: '⌘T', label: 'New session' },
      { keys: '⌃⇧T', label: 'New session, when Otto runs in a browser tab (the browser keeps ⌘T)' },
      { keys: '⌘W', label: 'Close the current tab' },
      { keys: '⌃⇧W', label: 'Close the current tab, when Otto runs in a browser tab' },
      { keys: '⌘⇧T', label: 'Reopen the last closed tab' },
      { keys: '⌃⇥ / ⌃⇧⇥', label: 'Next / previous tab' },
      { keys: '⌘] / ⌘[', label: 'Next / previous session (not in a code editor)' },
      { keys: '⌃1…⌃9', label: 'Jump to session tab 1–9' },
      { keys: '⌥⌘N', label: 'Jump to the next session that needs you' },
      { keys: '← / →', label: 'Move between tabs when a tab has focus (Home / End for the first / last)' },
      { keys: '⌥⇧← / ⌥⇧→', label: 'Move the focused tab left / right (also in the tab\'s right-click menu)' },
      { keys: '⌫', label: 'Close the focused tab' },
    ],
  },
  {
    category: 'New session dialog',
    bindings: [
      { keys: '← / →', label: 'Choose a provider' },
      { keys: '+ / -', label: 'Add or remove one more session of the selected provider' },
      { keys: '⌘↵', label: 'Create the sessions' },
    ],
  },
  {
    category: 'Split panes',
    bindings: [
      { keys: '⌘D', label: 'Split vertically (not in a code editor)' },
      { keys: '⌘⇧D', label: 'Split horizontally' },
      { keys: '⌘⌥← / ⌘⌥→', label: 'Move the focused pane left / right' },
      { keys: '⌘⌥↑ / ⌘⌥↓', label: 'Move the focused pane up / down' },
      { keys: '⌘⌥S', label: 'Swap the focused pane with the next one' },
    ],
  },
  {
    category: 'Terminal',
    bindings: [
      { keys: '⇧↵', label: 'New line in an agent\'s prompt instead of sending it' },
      { keys: '⌘C', label: 'Copy the selected terminal text (⌃C still interrupts)' },
      { keys: '⌘V', label: 'Paste' },
      { keys: '⌘F', label: 'Search the scrollback (also the pane header\'s search button)' },
      { keys: '↵ / ⇧↵', label: 'In terminal search: older / newer match' },
      { keys: '↑ / ↓', label: 'In terminal search: step through the full-scrollback results list' },
      { keys: '⌘+ / ⌘- / ⌘0', label: 'Terminal font bigger / smaller / reset (while the terminal has focus)' },
    ],
  },
  {
    category: 'Find on page',
    bindings: [
      { keys: '↵ / ⇧↵', label: 'Next / previous match' },
      { keys: 'Esc', label: 'Close find' },
    ],
  },
  {
    category: 'Zoom',
    bindings: [
      { keys: '⌘+', label: 'Zoom in (the terminal font when a terminal has focus)' },
      { keys: '⌘-', label: 'Zoom out' },
      { keys: '⌘0', label: 'Reset zoom' },
    ],
  },
  {
    category: 'Desktop app menus',
    bindings: [
      { keys: '⌘⇧N', label: 'New window' },
      { keys: '⌘Q', label: 'Quit Otto and remember your windows for next launch' },
      { keys: '⌘H', label: 'Hide Otto' },
      { keys: '⌘M', label: 'Minimise the window' },
      { keys: '⌃⌘F', label: 'Enter or exit full screen' },
      { keys: '⌘A', label: 'Select all' },
      { keys: '⌃⌘Space', label: 'Emoji & Symbols picker' },
    ],
  },
  {
    category: 'System-wide (desktop app, work in any app)',
    bindings: [
      { keys: '⌥Space', label: 'Show or hide the Otto bar over any app' },
      { keys: '⌘⌃⇧2', label: 'Take a snip' },
    ],
  },
  {
    category: 'Threads',
    bindings: [
      { keys: '⌘T', label: 'New thread (instead of a terminal session)' },
      { keys: '⌥⌘↓ / ⌥⌘↑', label: 'Next / previous thread in the list' },
      { keys: '⌥⌘N', label: 'Open the next thread that needs you' },
      { keys: '⌘K', label: 'Threads first: ↵ opens one, ⌘↵ opens it beside the current one' },
      { keys: 'F2', label: 'Rename the thread (or double-click its title)' },
      { keys: '⌘Z', label: 'Undo the last pin, Move to History or side-chat dismiss (outside a text field)' },
      { keys: '↵ / ⌘↵', label: 'Send; while the agent works, the default delivery (Queue or Steer) / the other one' },
      { keys: 'Esc / ⌘.', label: 'Stop the agent (Esc twice when the composer has text)' },
      { keys: '⌘↵ / ⌘⌫', label: 'With an approval waiting and the composer empty: Allow once / Deny' },
      { keys: '⇧⇥', label: 'Turn Plan mode on or off' },
      { keys: '↑ / ↓', label: 'In an empty composer: earlier / later prompts you sent in this thread' },
      { keys: '⌥↑ / ⌥↓', label: 'In a long thread: previous / next message of yours (not while typing)' },
      { keys: '⌘F', label: 'Find in the thread, older loaded messages included' },
    ],
  },
  {
    category: 'Page shortcuts',
    bindings: [
      { keys: '⌘S', label: 'Save what you are editing: a Vault note, a skill, a Design Hall artifact, a brand kit, an API request or a database query' },
      { keys: '⌘E', label: 'In a Vault note: switch between editing and reading' },
      { keys: '⌘O / ⌘N', label: 'On the Vault page: open or switch vault / new note' },
      { keys: '⌘F', label: 'In the Git graph: search commits instead of the page' },
      { keys: '⌘⇧F', label: 'On the Git page: fetch' },
      { keys: '⌘⇧L', label: 'On the Git page: pull' },
      { keys: '⌘⇧P', label: 'On the Git page: push (or publish) the branch' },
      { keys: '⌥⌘S', label: 'On the Git page: stash the working changes' },
      { keys: '⌘⇧O', label: 'On the Git page: switch branch (type to filter)' },
      { keys: '⌘B', label: 'In a Database query: collapse or restore the schema sidebar' },
      { keys: '⌥⌘V', label: 'In a Database query: paste from the clipboard ring (copies made in Otto)' },
      { keys: '⌘R', label: 'In a live browser tab: reload the page instead of Otto' },
      { keys: '⌘↵', label: 'On the API page: send the request' },
      { keys: '⌘T', label: 'On the API page: new request tab instead of a new session' },
      { keys: '⌘D', label: 'On the API page: duplicate the request instead of splitting' },
      { keys: '⌘⌥← / ⌘⌥→', label: 'In a Database pane: previous / next query tab instead of moving the pane' },
      { keys: '?', label: 'In a Kubernetes cluster view: that view\'s own key hints instead of this sheet' },
    ],
  },
];
