import type { IBuffer, Terminal } from '@xterm/xterm';

/** A saved point within a logical line, in terminal cells. Wrapped rows
 * change when a different viewer takes control. A physical Y alone cannot
 * identify the same line after replay. */
interface Point {
  text: string;
  cells: number;
  distance: number;
}

function point(b: IBuffer, cols: number, y: number, x = 0): Point {
  let first = y;
  while (first > 0 && b.getLine(first)?.isWrapped) first--;
  let text = b.getLine(first)?.translateToString(true) ?? '';
  for (let i = first + 1; i < b.length && b.getLine(i)?.isWrapped; i++) {
    text += b.getLine(i)?.translateToString(true);
  }
  return { text, cells: (y - first) * cols + x, distance: b.length - first };
}

function locate(b: IBuffer, cols: number, p: Point) {
  const guess = Math.max(0, b.length - p.distance);
  for (let d = 0; d < b.length; d++) {
    for (const y of d ? [guess + d, guess - d] : [guess]) {
      if (y < 0 || y >= b.length || b.getLine(y)?.isWrapped) continue;
      if (point(b, cols, y).text === p.text) {
        return { y: y + Math.floor(p.cells / cols), x: p.cells % cols };
      }
    }
  }
  return null;
}

export function captureReading(t: Terminal) {
  const b = t.buffer.active;
  if (b.type !== 'normal') return null;
  const top = b.viewportY < b.baseY ? point(b, t.cols, b.viewportY) : null;
  const sel = t.getSelectionPosition();
  if (!top && !sel) return null;
  const start = sel && point(b, t.cols, sel.start.y, sel.start.x);
  const end = sel && point(b, t.cols, sel.end.y, sel.end.x);
  const text = sel && t.getSelection();
  return () => {
    const next = t.buffer.active;
    if (next.type !== 'normal') return;
    if (top) {
      const found = locate(next, t.cols, top);
      t.scrollToLine(found?.y ?? Math.max(0, next.length - top.distance));
    }
    if (start && end && text) {
      const a = locate(next, t.cols, start);
      const z = locate(next, t.cols, end);
      if (a && z) {
        const length = (z.y - a.y) * t.cols + z.x - a.x;
        if (length > 0) {
          t.select(a.x, a.y, length);
          if (text !== t.getSelection()) t.clearSelection();
        }
      }
    }
  };
}

/** Read explicitly on opening the phone reader, never on the output path.
 * This is a static copy so selecting a paragraph is stable during bursts. */
export function terminalText(t: Terminal): string {
  const b = t.buffer.active;
  let text = '';
  for (let y = 0; y < b.length; y++) {
    const row = b.getLine(y);
    if (!row) continue;
    if (y && !row.isWrapped) text += '\n';
    text += row.translateToString(true);
  }
  return text.trimEnd();
}

/** OSC 133 is opt-in shell integration. Guessing prompts from text would
 * make the command controls lie for full-screen programs and ordinary logs. */
export function commandMarks(t: Terminal, change: (available: boolean) => void) {
  const marks: { kind: string; marker: ReturnType<Terminal['registerMarker']> }[] = [];
  const subscription = t.parser.registerOscHandler(133, (data) => {
    const kind = data.split(';', 1)[0];
    if ((kind === 'A' || kind === 'D') && t.buffer.active.type === 'normal') {
      const marker = t.registerMarker();
      if (marker) {
        marks.push({ kind, marker });
        marker.onDispose(() => {
          const i = marks.findIndex((m) => m.marker === marker);
          if (i !== -1) marks.splice(i, 1);
          if (!marks.length) change(false);
        });
        if (marks.length > 256) marks[0].marker.dispose();
        change(true);
      }
    }
    return false;
  });
  let last: number | undefined;
  let viewport: number | undefined;
  return {
    jump(kind: 'A' | 'D') {
      const b = t.buffer.active;
      const y = last !== undefined && viewport === b.viewportY ? last : b.viewportY;
      const hit = kind === 'A'
        ? marks.findLast((m) => m.kind === kind && m.marker.line < y)
        : marks.find((m) => m.kind === kind && m.marker.line > y);
      if (!hit) return false;
      last = hit.marker.line;
      t.scrollToLine(last);
      viewport = b.viewportY;
      return true;
    },
    dispose() {
      subscription.dispose();
      for (const m of [...marks]) m.marker.dispose();
      change(false);
    },
  };
}

/** Installed only for browser tests, alongside the existing render probe. */
export function readingProbe(term: Terminal | null) {
  return {
    grid: () => ({ cols: term?.cols, rows: term?.rows, x: term?.buffer.active.cursorX, y: term?.buffer.active.cursorY }),
    history: () => term && terminalText(term),
    selectLine: (text: string) => {
      if (!term) return;
      const b = term.buffer.active;
      for (let y = 0; y < b.length; y++) {
        if (b.getLine(y)?.translateToString(true) !== text) continue;
        term.scrollToLine(y);
        term.select(0, y, text.length);
        return;
      }
    },
    selected: () => term?.getSelection(),
  };
}
