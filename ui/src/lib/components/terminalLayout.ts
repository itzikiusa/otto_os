import type { Terminal } from '@xterm/xterm';
import type { Grid } from './termGridSync';

/** A stable minimum prevents line rewrap when desktop panes split. */
export const MIN_FIT_COLS = 80;

export interface FitGrid extends Grid {
  fitCols: number;
  cellWidth: number;
  cellHeight: number;
}

/** Use the same measured cell metrics as FitAddon. DOM bounds lag the
 * renderer by a frame, so deriving these from new column counts oscillates.
 * The ownership strip disappears on desktop takeover. Its 36px belong to
 * the requested grid, not to the currently displayed mirror. */
export function measureTerminalGrid(term: Terminal, host: HTMLElement, dims: Grid, phone: boolean): FitGrid {
  const cell = (term as unknown as {
    _core: { _renderService: { dimensions: { css: { cell: { width: number; height: number } } } } };
  })._core._renderService.dimensions.css.cell;
  const strip = host.classList.contains('remote') && !phone ? 36 : 0;
  const rows = Math.floor((host.clientHeight + strip) / cell.height);
  return {
    cols: phone ? dims.cols : Math.max(MIN_FIT_COLS, dims.cols),
    rows: Number.isFinite(rows) && rows >= 3 ? rows : dims.rows,
    fitCols: dims.cols,
    cellWidth: cell.width,
    cellHeight: cell.height,
  };
}

/** Scale a mirror as one viewport. Resizing xterm to a different cell count
 * would clip cursor-addressed rows and corrupt snapshot history. Local split
 * panes retain their readable font floor and horizontal scroll. */
export function fitTerminalScreen(term: Terminal, host: HTMLElement, fit: FitGrid, g: Grid, mirror: boolean): boolean {
  const el = term.element;
  if (!el) return false;
  const scrollbar = term.options.scrollback === 0 ? 0 : (term.options.overviewRuler?.width || 15);
  const width = Math.ceil(g.cols * fit.cellWidth + scrollbar);
  const height = Math.ceil(g.rows * fit.cellHeight);
  const scale = mirror ? Math.min(1, host.clientWidth / width, host.clientHeight / height) : 1;
  const wide = !mirror && g.cols > fit.fitCols;
  el.style.width = mirror || wide ? width + 'px' : '100%';
  el.style.height = mirror ? height + 'px' : '';
  el.style.transformOrigin = 'top left';
  el.style.transform = scale < 1 ? 'scale(' + scale + ')' : '';
  if (mirror) { host.scrollLeft = 0; host.scrollTop = 0; }
  return wide;
}
