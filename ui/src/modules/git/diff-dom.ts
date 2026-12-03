// Event helpers DiffViewer hands its DOM events to: keyboard file stepping,
// the touch line-tap that opens a comment, keeping the composer above the
// soft keyboard, and the stage/discard error toasts. Kept out of the
// renderer so DiffViewer.svelte stays about the windowed row model.
import { scrollBehavior } from '../../lib/motion';
import { loadErrorText } from '../../lib/loadError';
import { ApiError } from '../../lib/api/client';
import { toasts } from '../../lib/toast.svelte';
import { isComposerSubmitKey } from './gitUiHelpers';

/** Keyboard file navigation: ] / n = next file, [ / N = previous, 0 = not
 *  ours. Never while typing in a field, and bare keys only (⌘[ / ⌘] are
 *  back / forward, Ctrl+N and friends are not ours either). */
export function fileNavDelta(e: KeyboardEvent): -1 | 0 | 1 {
  const tag = (e.target as HTMLElement).tagName.toLowerCase();
  if (tag === 'input' || tag === 'textarea' || tag === 'select') return 0;
  if (e.metaKey || e.ctrlKey || e.altKey) return 0;
  if (e.key === ']' || e.key === 'n') return 1;
  if (e.key === '[' || e.key === 'N') return -1;
  return 0;
}

/** Touch: a tap on a diff line opens the comment composer for that line —
 *  the line-number gutter is a 30 px × 20 px target, too small for a thumb,
 *  and making every row 44 px tall would halve how much code fits a phone.
 *  Returns the tapped line row when the click is such a tap: a coarse
 *  pointer, nothing selected (a long-press selection never counts) and not
 *  on a control. A pan or fling fires no click, so scrolling never opens a
 *  composer. */
export function lineTapRow(e: Event): Element | null {
  if (typeof matchMedia !== 'function' || !matchMedia('(pointer: coarse)').matches) return null;
  const sel = window.getSelection();
  if (sel && !sel.isCollapsed) return null;
  const t = e.target instanceof Element ? e.target : null;
  if (!t || t.closest('button, a, input, textarea, select, label, .ai-overlay-slot')) return null;
  return t.closest('.vrow.dline');
}

/** Bring the whole composer (buttons too) into view, clear of the pinned PR
 *  toolbar: its `scroll-margin-top` is the toolbar's height (diff-pr.css).
 *  Touch used to CENTRE the textarea — which ignored the toolbar, and on a
 *  landscape phone (~120 px of code under it) put the box under the toolbar;
 *  the soft keyboard is handled by the browser itself, which scrolls a
 *  focused field above it. Mouse: at once — a smooth scroll on each focus
 *  slid Comment away under the pointer. */
export function revealComposer(e: FocusEvent): void {
  const el = e.currentTarget as HTMLElement | null;
  if (!el) return;
  const touch = matchMedia('(pointer: coarse)').matches;
  const box = el.closest('.composer') ?? el;
  requestAnimationFrame(() => box.scrollIntoView({ block: 'nearest', behavior: touch ? scrollBehavior() : 'auto' }));
}

/** The toast for a failed stage / unstage / discard of a hunk or lines. */
export function stageErrorToast(e: unknown): void {
  const raw = (e as { message?: unknown } | null)?.message;
  const msg = typeof raw === 'string' ? raw : '';
  const status = e instanceof ApiError ? e.status : 0;
  if (status === 400 && msg.includes('stage the whole file')) {
    toasts.error(
      'Partial staging unavailable',
      "This hunk can’t be staged partially (renamed/binary file) — stage the whole file.",
    );
  } else if (status === 409 && msg.includes('changed since the diff')) {
    toasts.error(
      'Hunk out of date',
      'The hunk no longer applies — the file changed since the diff was shown; refresh and retry.',
    );
  } else {
    toasts.error('Couldn’t stage', loadErrorText(e));
  }
}

export function composerDraftKey(stateKey: string | undefined, c: { path: string; side: string; line: number }): string {
  return `${stateKey ?? ''}\0${c.path}\0${c.side}\0${c.line}`;
}

export function onComposerKeydown(
  e: KeyboardEvent,
  busy: boolean,
  onClose: () => void,
  onSubmit: () => void,
): void {
  if (e.key === 'Escape') {
    e.preventDefault();
    e.stopPropagation();
    if (!busy) onClose();
  } else if (isComposerSubmitKey(e)) {
    e.preventDefault();
    onSubmit();
  }
}

export function findNextHunkRow(rows: readonly { kind: string }[], cur: number, delta: 1 | -1): number {
  if (delta > 0) {
    for (let i = cur + 1; i < rows.length; i++) if (rows[i].kind === 'hunk') return i;
  } else {
    for (let i = cur - 1; i >= 0; i--) if (rows[i].kind === 'hunk') return i;
  }
  return -1;
}

export function findNextUnresolvedCommentRow(
  rows: readonly { kind: string; comments?: readonly { resolved: boolean }[] }[],
  cur: number,
): number {
  const hit = (r: { kind: string; comments?: readonly { resolved: boolean }[] }): boolean =>
    (r.kind === 'comment' || r.kind === 'fcomments') && !!r.comments?.some((c) => !c.resolved);
  for (let i = cur + 1; i < rows.length; i++) if (hit(rows[i])) return i;
  for (let i = 0; i <= cur && i < rows.length; i++) if (hit(rows[i])) return i;
  return -1;
}

export function dispatchDiffKeydown(
  e: KeyboardEvent,
  h: {
    prMode: boolean;
    isMobile: boolean;
    canIgnoreWs: boolean;
    currentPath: string | null;
    navFile: (delta: -1 | 1) => void;
    navHunk: (delta: -1 | 1) => void;
    navComment: () => void;
    toggleSplit: () => void;
    toggleWrap: () => void;
    toggleWs: () => void;
    toggleViewed: (path: string) => void;
  },
): void {
  const target = e.target as HTMLElement | null;
  if (target?.closest('input, textarea, select, [contenteditable]')) return;
  const d = fileNavDelta(e);
  if (d !== 0) { e.preventDefault(); h.navFile(d); return; }
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  switch (e.key) {
    case '}': e.preventDefault(); h.navHunk(1); break;
    case '{': e.preventDefault(); h.navHunk(-1); break;
    case 'c': if (h.prMode) { e.preventDefault(); h.navComment(); } break;
    case 's': if (!h.isMobile) { e.preventDefault(); h.toggleSplit(); } break;
    case 'w': if (h.prMode && !h.isMobile) { e.preventDefault(); h.toggleWrap(); } break;
    case 'i': if (h.prMode && h.canIgnoreWs) { e.preventDefault(); h.toggleWs(); } break;
    case 'v': if (h.prMode && h.currentPath) { e.preventDefault(); h.toggleViewed(h.currentPath); } break;
  }
}
