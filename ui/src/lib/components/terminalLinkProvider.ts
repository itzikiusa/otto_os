// Which of a row's possible links the terminal marks. The scanner
// (terminalLinks.ts) reads the text; the daemon knows what exists. A row is
// asked about when the pointer reaches it, so a marked path opens and one that
// exists nowhere is plain text, instead of a link that answers "not found".
import type { ILink, ILinkProvider } from '@xterm/xterm';
import type { BatchResolveResult } from '../pathLinks/resolve.ts';
import type { TerminalBufferLink } from './terminalLinks.ts';
import type { VerifiedTerminalLink } from './terminalLinkMouse.ts';

export type RowLink = VerifiedTerminalLink & Pick<TerminalBufferLink, 'range'>;
/** The daemon's answer for a printed path; null while it has none. */
export type KnownPath = (path: string) => BatchResolveResult | null;

/** How long a row with sure links waits for the answer before they are marked
 *  anyway, and one that only may have links. */
export const SURE_WAIT_MS = 250;
export const MAYBE_WAIT_MS = 2_000;

/** The links to mark: what exists, what is a path but got no answer, and of
 *  readings that overlap (a wrapped path and its halves) the longest one that
 *  exists. */
export function chooseLinks(hits: readonly TerminalBufferLink[], known: KnownPath): RowLink[] {
  const picked: { link: RowLink; sure: boolean }[] = [];
  for (const hit of hits) {
    if (hit.kind === 'url' || !hit.path) {
      picked.push({ link: hit, sure: true });
      continue;
    }
    const answer = known(hit.path);
    if (answer?.exists && answer.path) {
      const { matches } = answer;
      picked.push({ link: { ...hit, resolvedPath: answer.path, isDir: answer.is_dir, ...(matches?.length ? { matches } : {}) }, sure: true });
    } else if (!answer && !hit.weak) picked.push({ link: hit, sure: false });
  }
  picked.sort((a, b) => Number(b.sure) - Number(a.sure) || b.link.text.length - a.link.text.length);
  const out: RowLink[] = [];
  for (const { link } of picked) {
    const { start, end } = link.range;
    const clash = out.some(({ range: r }) =>
      (start.y < r.end.y || (start.y === r.end.y && start.x <= r.end.x)) && (end.y > r.start.y || (end.y === r.start.y && end.x >= r.start.x)));
    if (!clash) out.push(link);
  }
  return out.sort((a, b) => a.range.start.y - b.range.start.y || a.range.start.x - b.range.start.x);
}

interface ProviderHost {
  hits(row: number): TerminalBufferLink[];
  known: KnownPath;
  /** Ask the daemon; afterwards `known` has the answers. */
  verify(paths: string[]): Promise<unknown>;
  /** Output is pouring in: don't add requests to it. */
  busy(): boolean;
  handlers(link: RowLink): Pick<ILink, 'activate' | 'hover' | 'leave'>;
}

export function createLinkProvider(host: ProviderHost): ILinkProvider {
  return {
    provideLinks(row, callback) {
      const hits = host.hits(row);
      const answer = () => {
        const links = chooseLinks(hits, host.known);
        callback(links.length ? links.map((link) => ({
          text: link.text, range: link.range, decorations: { pointerCursor: true, underline: true }, ...host.handlers(link),
        })) : undefined);
      };
      const open = hits.filter((h) => h.kind === 'file' && h.path && !host.known(h.path));
      if (!open.length || host.busy()) return answer();
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        answer();
      };
      const timer = setTimeout(finish, open.some((h) => !h.weak) ? SURE_WAIT_MS : MAYBE_WAIT_MS);
      void host.verify([...new Set(open.map((h) => h.path!))]).then(finish, finish);
    },
  };
}
