import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Terminal } from '@xterm/xterm';
import { installRowCache, setRenderPaused } from '../src/lib/components/termRowCache.ts';

const COMBINED = 0x200000, EXTENDED = 0x10000000;
type Line = { _data: Uint32Array; _combined: Record<number, string>; _extendedAttrs: Record<number, { ext: number; urlId: number }> };
const line = (...chars: number[]): Line => ({ _data: new Uint32Array(chars.flatMap((c) => [c, 0, 0])), _combined: {}, _extendedAttrs: {} });

/** The private parts of xterm 6 the cache reads, with a renderer that records
 *  which rows it painted. */
function fake(rows = 4) {
  const signals: Record<string, (() => void)[]> = { colors: [], size: [], option: [] };
  const signal = (name: string) => (cb: () => void) => { signals[name].push(cb); return { dispose() {} }; };
  const makeRenderer = () => {
    const r = {
      painted: [] as number[],
      cleared: 0,
      _rowElements: Array.from({ length: rows }, () => ({ firstChild: null as unknown })),
      _rowFactory: {} as { _selectionStart?: [number, number]; _selectionEnd?: [number, number] },
      dimensions: { css: { cell: { width: 8 } } },
      renderRows(start: number, end: number) {
        for (let y = start; y <= end; y++) { r.painted.push(y); r._rowElements[y].firstChild = {}; }
      },
      clear() { r.cleared++; },
      handleResize() {}, handleCharSizeChanged() {}, handleDevicePixelRatioChange() {},
    };
    return r;
  };
  let renderer = makeRenderer();
  const lines = Array.from({ length: 20 }, (_, i) => line(65 + i, 66, 67));
  const buffer = { ybase: 0, y: 0, x: 0, ydisp: 0, lines: { get: (i: number) => lines[i] } };
  const refreshes: [number, number][] = [];
  const service = {
    _renderer: { value: renderer as unknown }, _isPaused: false,
    setRenderer(v: unknown) { service._renderer.value = v; },
    refreshRows(a: number, b: number) { refreshes.push([a, b]); },
    _handleIntersectionChange(e: { isIntersecting: boolean }) { service._isPaused = !e.isIntersecting; },
  };
  const core = {
    _bufferService: { buffer }, coreService: { decPrivateModes: {}, isCursorHidden: false, isCursorInitialized: true },
    _coreBrowserService: { isFocused: true }, _decorationService: { decorations: [] as { marker: { line: number } }[] },
    _characterJoinerService: { _characterJoiners: [] as unknown[] }, _themeService: { onChangeColors: signal('colors') },
    _charSizeService: { onCharSizeChange: signal('size') }, optionsService: { onOptionChange: signal('option'), rawOptions: {} },
    _renderService: service,
  };
  const term = { _core: core } as unknown as Terminal;
  /** Ask for every row, and say which ones were painted. */
  const paint = (): number[] => {
    renderer.painted = [];
    renderer.renderRows(0, rows - 1);
    return renderer.painted;
  };
  return { term, core, service, lines, buffer, refreshes, paint, makeRenderer,
    get renderer() { return renderer; }, use(r: ReturnType<typeof makeRenderer>) { renderer = r; service.setRenderer(r); },
    fire: (name: string) => signals[name].forEach((cb) => cb()) };
}

test('only the rows whose cells changed are painted again', () => {
  const f = fake();
  installRowCache(f.term);
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
  assert.deepEqual(f.paint(), []);
  f.lines[1]._data[0] = 90;
  f.lines[3]._data[2] = 7; // colour only
  assert.deepEqual(f.paint(), [1, 3]);
  assert.deepEqual(f.paint(), []);
});

test('a cursor move paints the row it left and the row it reached', () => {
  const f = fake();
  installRowCache(f.term);
  f.paint();
  f.buffer.y = 2;
  assert.deepEqual(f.paint(), [0, 2]);
  f.buffer.x = 1;
  assert.deepEqual(f.paint(), [2]);
  f.core._coreBrowserService.isFocused = false;
  assert.deepEqual(f.paint(), [2]);
  f.core.coreService.isCursorHidden = true;
  assert.deepEqual(f.paint(), [2]);
});

test('scrolling compares each row with the line it now shows', () => {
  const f = fake();
  f.lines[2] = f.lines[1];
  installRowCache(f.term);
  f.buffer.y = 19;
  f.paint();
  f.buffer.ydisp = 1; // rows show lines 1,2,3,4 instead of 0,1,2,3
  assert.deepEqual(f.paint(), [0, 2, 3]);
});

test('combined characters and extended attributes count as content', () => {
  const f = fake();
  f.lines[1]._data[0] = COMBINED; f.lines[1]._combined[0] = 'e\u0301';
  f.lines[2]._data[2] = EXTENDED; f.lines[2]._extendedAttrs[0] = { ext: 1, urlId: 0 };
  installRowCache(f.term);
  f.paint();
  assert.deepEqual(f.paint(), []);
  f.lines[1]._combined[0] = 'e\u0300';
  assert.deepEqual(f.paint(), [1]);
  f.lines[2]._extendedAttrs[0].urlId = 4;
  assert.deepEqual(f.paint(), [2]);
});

test('selected and decorated rows, and joined characters, always paint', () => {
  const f = fake();
  installRowCache(f.term);
  f.paint();
  f.renderer._rowFactory._selectionStart = [0, 1];
  f.renderer._rowFactory._selectionEnd = [2, 2];
  assert.deepEqual(f.paint(), [1, 2]);
  f.renderer._rowFactory._selectionStart = f.renderer._rowFactory._selectionEnd = undefined;
  assert.deepEqual(f.paint(), [1, 2], 'the highlight is removed');
  assert.deepEqual(f.paint(), []);
  f.core._decorationService.decorations = [{ marker: { line: 3 } }];
  assert.deepEqual(f.paint(), [3]);
  f.core._decorationService.decorations = [];
  assert.deepEqual(f.paint(), [3]);
  f.core._characterJoinerService._characterJoiners.push({});
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
});

test('a row somebody else painted, a new font, colour or option, and a resize paint again', () => {
  const f = fake();
  installRowCache(f.term);
  f.paint();
  f.renderer._rowElements[2].firstChild = {}; // the linkifier's underline
  assert.deepEqual(f.paint(), [2]);
  for (const name of ['colors', 'size', 'option']) {
    f.fire(name);
    assert.deepEqual(f.paint(), [0, 1, 2, 3], name);
    assert.deepEqual(f.paint(), [], name);
  }
  f.renderer.clear();
  assert.equal(f.renderer.cleared, 1);
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
  f.renderer.dimensions.css.cell.width = 9;
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
});

test('the renderer xterm falls back to after WebGL gets its own cache', () => {
  const f = fake();
  installRowCache(f.term);
  f.paint();
  const webgl = { renderRows() {} };
  const original = webgl.renderRows;
  f.service.setRenderer(webgl);
  assert.equal(webgl.renderRows, original, 'the WebGL renderer has its own model');
  f.use(f.makeRenderer());
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
  assert.deepEqual(f.paint(), []);
});

test('a paused terminal paints nothing, even for a direct selection refresh', () => {
  const f = fake();
  installRowCache(f.term);
  f.paint();
  setRenderPaused(f.term, true);
  f.lines[0]._data[0] = 1;
  assert.deepEqual(f.paint(), []);
  assert.deepEqual(f.refreshes, [[0, 3]], 'xterm is told to paint on return');
  setRenderPaused(f.term, false);
  assert.deepEqual(f.paint(), [0]);
});

test('an xterm without these private parts is left as it is', () => {
  const f = fake();
  f.core._characterJoinerService = {} as never;
  installRowCache(f.term);
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
  assert.deepEqual(f.paint(), [0, 1, 2, 3]);
  assert.doesNotThrow(() => { installRowCache({} as Terminal); setRenderPaused({} as Terminal, true); setRenderPaused(null, true); });
});
