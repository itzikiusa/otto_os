import type { IBuffer, IBufferCell, IBufferLine, ITheme, Terminal } from '@xterm/xterm';

// xterm leaves one null cell before a double-width glyph that wouldn't
// fit. It occupies a column on screen but no space in the logical line.
function wrapPadding(line: IBufferLine | undefined, next: IBufferLine | undefined): number {
  if (!line || !next?.isWrapped || next.getCell(0)?.getWidth() !== 2) return 0;
  const last = line.getCell(line.length - 1);
  return last?.getWidth() === 1 && last.getCode() === 0 ? 1 : 0;
}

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
  let cells = x;
  for (let i = first + 1; i < b.length && b.getLine(i)?.isWrapped; i++) {
    if (i <= y) cells += cols - wrapPadding(b.getLine(i - 1), b.getLine(i));
    text += b.getLine(i)?.translateToString(true);
  }
  return { text, cells, distance: b.length - first };
}

function locate(b: IBuffer, cols: number, p: Point) {
  const guess = Math.max(0, b.length - p.distance);
  for (let d = 0; d < b.length; d++) {
    for (const y of d ? [guess + d, guess - d] : [guess]) {
      if (y < 0 || y >= b.length || b.getLine(y)?.isWrapped) continue;
      if (point(b, cols, y).text === p.text) {
        let row = y, x = p.cells;
        while (b.getLine(row + 1)?.isWrapped) {
          const width = cols - wrapPadding(b.getLine(row), b.getLine(row + 1));
          if (x < width) break;
          x -= width;
          row++;
        }
        return { y: row, x };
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

const ansi = [
  'black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white',
  'brightBlack', 'brightRed', 'brightGreen', 'brightYellow', 'brightBlue', 'brightMagenta', 'brightCyan', 'brightWhite',
] as const;

function color(theme: ITheme, value: number, rgb: boolean) {
  if (rgb) return `rgb(${value >> 16},${value >> 8 & 255},${value & 255})`;
  if (value < 16) return theme[ansi[value]];
  if (value >= 232) {
    const gray = 8 + 10 * (value - 232);
    return `rgb(${gray},${gray},${gray})`;
  }
  const channel = (n: number) => n ? 55 + 40 * n : 0;
  const i = value - 16;
  return `rgb(${channel(Math.floor(i / 36))},${channel(Math.floor(i / 6) % 6)},${channel(i % 6)})`;
}

// CSS is constructed solely from xterm's numeric attributes and the local
// theme. Terminal output itself always goes through a text node.
function attributes(c: IBufferCell, theme: ITheme): string {
  let fg = c.isFgDefault() ? undefined : color(theme, c.getFgColor(), c.isFgRGB());
  let bg = c.isBgDefault() ? undefined : color(theme, c.getBgColor(), c.isBgRGB());
  if (c.isInverse()) [fg, bg] = [bg ?? theme.background, fg ?? theme.foreground];
  return (fg ? `color:${fg};` : '') + (bg ? `background-color:${bg};` : '') +
    (c.isBold() ? 'font-weight:bold;' : '') + (c.isItalic() ? 'font-style:italic;' : '') +
    (c.isUnderline() ? 'text-decoration:underline;' : '') + (c.isDim() ? 'opacity:0.75;' : '');
}

/** Project parsed cells into locally wrapped text. Only soft wraps join.
 * Bound both the live tail and the number of styles a stream can create. */
export function readingRuns(t: Terminal, limit: number, styled = true) {
  const b = t.buffer.active;
  const cell = b.getNullCell();
  const theme = t.options.theme ?? {};
  const runs: { style: string; text: string }[] = [];
  function append(style: string, text: string) {
    const last = runs.at(-1);
    if (last?.style === style) last.text += text;
    else runs.push({ style, text });
  }
  const start = Math.max(0, b.length - limit);
  for (let y = start; y < b.length; y++) {
    const row = b.getLine(y);
    if (!row) continue;
    if (y > start && !row.isWrapped) append('', '\n');
    let end = row.length - wrapPadding(row, b.getLine(y + 1));
    if (!b.getLine(y + 1)?.isWrapped) {
      while (end && !row.getCell(end - 1, cell)?.getChars()) end--;
    }
    for (let x = 0; x < end; x++) {
      const c = row.getCell(x, cell);
      if (!c?.getWidth()) continue;
      const text = c.isInvisible() ? ' '.repeat(Math.max(0, c.getWidth())) : c.getChars() || ' ';
      append(styled && runs.length < 2000 ? attributes(c, theme) : '', text);
    }
  }
  while (runs.length) {
    const last = runs[runs.length - 1];
    last.text = last.text.trimEnd();
    if (last.text) break;
    runs.pop();
  }
  return runs;
}

/** Static copy for the phone reader. */
export function terminalText(t: Terminal): string {
  return readingRuns(t, Infinity, false).map(run => run.text).join('');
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
