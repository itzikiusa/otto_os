// Menus of the open note: its path (right-click), the back / forward history,
// and the note's own ⋯.
import { copyWithToast } from '../../lib/clipboard';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { VAULT_INT_FMT } from './graphTruncation';
import { noteCard } from './noteCard.svelte';
import { buildHistoryMenuItems } from './noteViewHelpers';
import { noteKind } from './structuredNote';
import { vault } from './vault.svelte';

function pathItems(path: string): MenuItem[] {
  return [
    { label: 'Copy wikilink', icon: 'link', action: () => void copyWithToast(`[[${path.replace(/\.md$/i, '')}]]`, 'wikilink') },
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(path, 'path') },
    { label: 'Reveal in files', icon: 'folder', action: () => void vault.revealInTree(path) },
  ];
}

export function openNotePathMenu(e: MouseEvent, path: string): void {
  if (!path) return;
  e.preventDefault();
  ctxMenu.show(e, pathItems(path));
}

export function openHistoryMenu(e: MouseEvent, dir: 'back' | 'forward'): void {
  e.preventDefault();
  const stack = dir === 'back' ? vault.backStack : vault.forwardStack;
  if (stack.length === 0) return;
  const items = buildHistoryMenuItems(stack, (i) => void (dir === 'back' ? vault.navigateBackTo(i) : vault.navigateForwardTo(i)));
  ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'start' });
}

/** The key `noteCard` knows the open note by. */
export const openNoteKey = (): string => `${vault.current?.id}:${vault.notePath}`;

export interface NoteActions {
  detailsShown: boolean;
  refineShown: boolean;
  ondetails: () => void;
  onbacklinks: () => void;
  onrefine: () => void;
}

export function noteMenuItems(a: NoteActions): MenuItem[] {
  const path = vault.notePath ?? '';
  const typed = vault.viewMode === 'read' && !!vault.note && !vault.note.meta.reserved && noteKind(vault.note.meta.okf_type) !== null;
  return [
    { label: 'Note details', icon: 'info', hint: '⌥⌘B', checked: a.detailsShown, action: a.ondetails },
    ...(typed ? [{ label: noteCard.isOpen(openNoteKey()) ? 'Hide structured panels' : 'Show structured panels', icon: 'layout', action: () => noteCard.remember(openNoteKey()) }] : []),
    { label: 'Backlinks', icon: 'link', hint: VAULT_INT_FMT.format(vault.backlinksTotal), action: a.onbacklinks },
    { label: 'Note edit history', icon: 'clock', action: () => void vault.openHistory(path) },
    { label: a.refineShown ? 'Hide Refine with Otto' : 'Refine with Otto', icon: 'sparkle', action: a.onrefine },
    { separator: true },
    ...pathItems(path),
  ];
}
