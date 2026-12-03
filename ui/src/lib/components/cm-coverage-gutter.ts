import { RangeSet, StateField, type Compartment, type Extension, type Range } from '@codemirror/state';
import { EditorView, GutterMarker, gutter } from '@codemirror/view';

/** A file's lines from a "Run with Coverage" report (1-based). */
export interface CoverageLines {
  covered: readonly number[];
  partial: readonly number[];
  missed: readonly number[];
}

const LABELS = { covered: 'Covered', partial: 'Partly covered', missed: 'Not covered' } as const;
type CoverageState = keyof typeof LABELS;

class CoverageMarker extends GutterMarker {
  constructor(readonly state: CoverageState) { super(); }

  eq(other: CoverageMarker): boolean { return this.state === other.state; }

  toDOM(): Node {
    const bar = document.createElement('span');
    bar.className = `cm-coverage-${this.state}`;
    bar.title = LABELS[this.state];
    bar.setAttribute('aria-label', LABELS[this.state]);
    return bar;
  }
}

const MARKERS = { covered: new CoverageMarker('covered'), partial: new CoverageMarker('partial'), missed: new CoverageMarker('missed') };

/** Green / yellow / red bars beside the line numbers; nothing without a report, and nothing
 *  once the text is edited (the report's line numbers no longer fit). */
export function coverageGutter(lines: CoverageLines | null): Extension {
  if (!lines) return [];
  // Keep `edited` as ext[0] (verified by unit tests) and cache the compiled RangeSet
  // in `coverageField` so cursor moves/blinks are O(1) without rebuilding RangeSet.of.
  const edited = StateField.define<boolean>({ create: () => false, update: (was, tr) => was || tr.docChanged });
  const coverageField = StateField.define<RangeSet<GutterMarker>>({
    create: (state) => {
      const max = state.doc.lines;
      const ranges: Range<GutterMarker>[] = [];
      for (const covState of Object.keys(MARKERS) as CoverageState[]) {
        const marker = MARKERS[covState];
        const lineNos = lines[covState];
        for (let i = 0; i < lineNos.length; i++) {
          const n = lineNos[i];
          if (n >= 1 && n <= max) ranges.push(marker.range(state.doc.line(n).from));
        }
      }
      return ranges.length ? RangeSet.of(ranges, true) : RangeSet.empty;
    },
    update: (markers, tr) => (tr.docChanged ? RangeSet.empty : markers),
  });
  return [
    edited,
    coverageField,
    gutter({
      class: 'cm-coverage-gutter',
      markers: (editor) => (editor.state.field(edited) ? RangeSet.empty : editor.state.field(coverageField)),
    }),
    EditorView.baseTheme({
      '.cm-coverage-gutter': { minWidth: '4px' },
      '.cm-coverage-gutter .cm-gutterElement span': { display: 'block', inlineSize: '3px', blockSize: '100%' },
      '.cm-coverage-covered': { background: 'var(--success)' },
      '.cm-coverage-partial': { background: 'var(--warning)' },
      '.cm-coverage-missed': { background: 'var(--danger)' },
    }),
  ];
}

export function refreshCoverageGutter(view: EditorView | null, compartment: Compartment, lines: CoverageLines | null): void {
  if (view && compartment.get(view.state) !== undefined) {
    view.dispatch({ effects: compartment.reconfigure(coverageGutter(lines)) });
  }
}
