// ⌘F over a whole runtime thread (T3 Code #10439), through the shared
// find-in-page bar (lib/findProviders.ts): next/prev, the match count and
// the highlight are FindInPage's. Search all loaded messages and shift
// the bounded window to reveal a hit. Use the DOM walk if all rows fit.
import { tick } from 'svelte';
import type { FindProvider } from '../../../lib/findProviders';
import type { TimelineRow } from './timeline';

/** The searchable text of a timeline row: a message's text, else nothing. */
export function rowFindText(row: TimelineRow | undefined): string {
  return row?.kind === 'message' ? row.item.text : '';
}

export function threadFindProvider(o: {
  root: () => HTMLElement | null;
  rows: () => TimelineRow[];
  cap: () => number;
  reveal: (i: number) => void;
}): FindProvider {
  const rowElement = (i: number) => {
    const row = o.rows()[i];
    if (row?.kind !== 'message') return null;
    return o.root()?.querySelector(`[data-rt-msg="${CSS.escape(row.item.id)}"]`) ?? null;
  };
  return {
    root: o.root,
    active: () => o.rows().length > o.cap(),
    count: () => o.rows().length,
    text: (i) => rowFindText(o.rows()[i]),
    reveal: async (i) => {
      o.reveal(i);
      await tick();
      // Find resolves the text range next frame. Put the new window at the
      // matching row before scroll or resize can page it away.
      rowElement(i)?.scrollIntoView({ block: 'center', behavior: 'instant' });
    },
    rowElement,
  };
}
