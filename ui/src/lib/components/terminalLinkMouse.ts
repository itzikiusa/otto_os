import { oscTerminalLink, type TerminalLink } from './terminalLinks';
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

export type VerifiedTerminalLink = TerminalLink & { resolvedPath?: string; isDir?: boolean; matches?: string[] };

interface LinkOwner {
  allowFiles(): boolean;
  activate(event: MouseEvent, hit: VerifiedTerminalLink): void;
  hover(hit: VerifiedTerminalLink | null): void;
}

// xterm retains OSC 8 callbacks and the most recent row of text links across
// tab changes. Dispatch both through the engine's current component. Otherwise
// hover updates the parked owner while the new one forwards the press to the PTY.
const owners = new WeakMap<Terminal, LinkOwner>();

export function bindLinkOwner(term: Terminal, owner: LinkOwner) {
  owners.set(term, owner);
  term.options.linkHandler = {
    allowNonHttpProtocols: true,
    activate(event, target) {
      const current = owners.get(term);
      if (!current) return;
      const hit = oscTerminalLink(target, current.allowFiles());
      if (hit) current.activate(event, hit);
    },
    hover(_event, target) {
      const current = owners.get(term);
      current?.hover(oscTerminalLink(target, current.allowFiles()));
    },
    leave() { owners.get(term)?.hover(null); },
  };
  return { dispose() { if (owners.get(term) === owner) owners.delete(term); } };
}

export function textLinkHandlers(term: Terminal, hit: VerifiedTerminalLink) {
  return {
    activate: (event: MouseEvent) => owners.get(term)?.activate(event, hit),
    hover: () => owners.get(term)?.hover(hit),
    leave: () => owners.get(term)?.hover(null),
  };
}
