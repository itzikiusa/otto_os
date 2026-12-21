// Context-aware "Select All" for the app's own widgets.
//
// WHY this exists: the native macOS Edit ▸ Select All used to be a
// `PredefinedMenuItem`, whose ⌘A key equivalent is resolved by AppKit BEFORE
// the key event ever reaches the webview. That native action runs `selectAll:`
// straight on the focused contenteditable — and both of our text surfaces are
// VIRTUALIZED: CodeMirror only renders the lines inside its viewport, xterm
// only the visible rows. The result was the bug users saw: ⌘A in a long query
// selected (and copied) just the on-screen part of the document.
//
// The menu item is now a custom one that emits `select-all`, which lands here,
// so the selection is made against the real MODEL (CM's document, xterm's
// buffer) instead of the rendered DOM subset.

// No static `@codemirror/view` import: this module is in the shell's boot
// closure (lib/menu.ts), and CodeMirror (~380 KB) belongs to the pages that
// mount an editor. A `.cm-editor` on screen means it is already loaded, so
// the dynamic import below resolves from the module cache.

/** Returns true when it handled the select-all for its element. */
type Handler = () => boolean;

const owners = new Map<HTMLElement, Handler>();

/**
 * Register a widget that owns its own text model (xterm, canvas-backed views).
 * `fn` is called when focus is inside `el`; returning false falls through to
 * the generic handling below. Returns an unregister fn for teardown.
 */
export function registerSelectAll(el: HTMLElement, fn: Handler): () => void {
  owners.set(el, fn);
  return () => owners.delete(el);
}

const SCOPE = '[data-select-scope]';

/**
 * The reading surface Select All belongs to. A read-only surface (a
 * conversation's transcript) marks itself `data-select-scope`, so ⌘A while the
 * reader is in it selects that surface and not every label in the window.
 */
export function selectScope(doc: Pick<Document, 'activeElement' | 'getSelection'> = document): HTMLElement | null {
  const el = doc.activeElement as HTMLElement | null;
  const own = surfaceOf(el);
  if (own) return own;
  // A click on plain text leaves focus on the nearest focusable ancestor (or
  // the body) and the caret where the reader clicked. Follow the caret, but
  // only while focus still surrounds it: a caret left behind in the
  // conversation must not claim a press made in the sidebar.
  const anchor = doc.getSelection()?.anchorNode ?? null;
  const at = anchor?.nodeType === 1 ? (anchor as HTMLElement) : (anchor?.parentElement ?? null);
  const scope = surfaceOf(at);
  // A kept-alive page keeps its caret while hidden: never select what is off screen.
  if (!scope || scope.closest?.('[inert]')) return null;
  return !el || el.contains(scope) ? scope : null;
}

/** The surface around `node`. A dialog opened from inside one (a message's
 *  attachment) is what the reader is looking at, not the transcript behind it. */
function surfaceOf(node: HTMLElement | null): HTMLElement | null {
  const scope = node?.closest?.<HTMLElement>(SCOPE) ?? null;
  const dialog = scope ? (node?.closest?.<HTMLElement>('[role="dialog"]') ?? null) : null;
  return dialog && scope!.contains(dialog) ? dialog : scope;
}

/**
 * ⌘A as a key press, for a browser tab (the desktop menu arrives through
 * `selectAllInFocus`). True when a reading surface took it; fields, editors
 * and terminals keep their own select-all.
 */
export function selectAllInScope(): boolean {
  const el = document.activeElement as HTMLElement | null;
  if (el?.matches?.('input, textarea, select, [contenteditable="true"]') || el?.closest?.('.cm-editor, .xterm')) return false;
  const scope = selectScope();
  if (!scope) return false;
  document.getSelection()?.selectAllChildren(scope);
  return true;
}

/** Select everything in whatever currently has focus. */
export function selectAllInFocus(): void {
  const el = (document.activeElement as HTMLElement | null) ?? null;

  // Registered model-owning widgets (terminals) come FIRST: xterm keeps focus
  // in a hidden helper <textarea>, so the form-field branch below would
  // otherwise "select" that empty proxy instead of the scrollback.
  if (el) {
    for (const [owner, fn] of owners) {
      if (owner.contains(el) && fn()) return;
    }
  }

  // Plain form fields select their whole value natively.
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    // `select()` throws on input types that have no text selection (number,
    // color…); those simply have nothing to select.
    try {
      el.select();
    } catch {
      /* not a selectable input */
    }
    return;
  }

  // CodeMirror: ask the view, so the selection covers the whole document and
  // not just the lines the viewport happens to have rendered.
  const cm = el?.closest?.('.cm-editor') as HTMLElement | null;
  if (cm) {
    void import('@codemirror/view').then(
      ({ EditorView }) => {
        const view = EditorView.findFromDOM(cm);
        if (!view) return void document.execCommand('selectAll');
        view.dispatch({ selection: { anchor: 0, head: view.state.doc.length } });
        view.focus();
      },
      () => document.execCommand('selectAll'),
    );
    return;
  }

  // A reading surface (a conversation): that surface, not the whole window.
  const scope = selectScope();
  if (scope) return void document.getSelection()?.selectAllChildren(scope);

  // Anything else (read-only panes, plain markup): the native behavior.
  document.execCommand('selectAll');
}
