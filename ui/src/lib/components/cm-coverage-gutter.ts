import { RangeSet, type Compartment, type Extension } from '@codemirror/state';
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

/** Green / yellow / red bars beside the line numbers; nothing without a report. */
export function coverageGutter(lines: CoverageLines | null): Extension {
  if (!lines) return [];
  return [
    gutter({
      class: 'cm-coverage-gutter',
      markers: (editor) => {
        const max = editor.state.doc.lines;
        const ranges = (Object.keys(MARKERS) as CoverageState[]).flatMap((state) =>
          lines[state].filter((n) => n >= 1 && n <= max).map((n) => MARKERS[state].range(editor.state.doc.line(n).from)));
        return RangeSet.of(ranges, true);
      },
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
