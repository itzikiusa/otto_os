import type { Terminal } from '@xterm/xterm';

// xterm's link handler listens on .xterm-screen and activates on mouseup.
// Its parent forwards mousedown to the CLI and then registers a document
// mouseup listener. A mouse-aware CLI can open the same URL a second time.
// Claim only the press for a URL that Otto is already handling.
export function claimUrlPress(term: Terminal, overUrl: () => boolean): () => void {
  const screen = term.element?.querySelector<HTMLElement>('.xterm-screen');
  const press = (event: MouseEvent) => {
    if (event.button !== 0 || event.shiftKey || event.altKey || term.modes.mouseTrackingMode === 'none' || !overUrl()) return;
    event.preventDefault();
    event.stopPropagation();
    term.focus();
  };
  screen?.addEventListener('mousedown', press);
  return () => screen?.removeEventListener('mousedown', press);
}
