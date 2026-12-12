// Detail panes can share a row (IDE build tools and Agent). Budget the main
// content once. Earlier panes yield enough space for each later pane to fit
// at its minimum, or the later pane opens as a sheet.
import { untrack } from 'svelte';

interface Request {
  readonly min: number;
  readonly wanted: number;
  readonly keep: number;
}

class Row {
  panes = $state.raw<Request[]>([]);
}
const rows = new WeakMap<HTMLElement, Row>();

export function detailRoom(request: Request) {
  let host = $state.raw<Row | null>(null);
  function join(parent: HTMLElement) {
    const row = rows.get(parent) ?? new Row();
    rows.set(parent, row);
    untrack(() => row.panes = [...row.panes, request]);
    host = row;
    return () => {
      row.panes = row.panes.filter(p => p !== request);
      host = null;
    };
  }
  function available(width: number): number {
    if (!width) return width;
    const panes = host?.panes ?? [];
    const keep = Math.max(request.keep, ...panes.map(p => p.keep));
    let room = width - keep;
    let reserved = 0;
    for (const pane of panes) {
      if (reserved + pane.min + 1 > room) break;
      reserved += pane.min + 1; // include each divider's hairline
    }
    for (const pane of panes) {
      if (!reserved) return 1; // measured, with no inline space left
      reserved -= pane.min + 1;
      const max = room - reserved - 1;
      if (pane === request) return max + request.keep;
      room -= Math.min(max, pane.wanted) + 1;
    }
    return Math.max(1, width - 1);
  }
  // Only the most recently requested sheet can own the row's modal edge.
  return { join, available, last: () => !host || host.panes.at(-1) === request };
}
