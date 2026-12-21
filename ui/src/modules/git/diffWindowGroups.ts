import { inHunk, ROW_KEY_SEP, type Row } from '../../lib/diff/diff-model';

/** Window rows grouped for the DOM: consecutive in-hunk rows share one
 *  `.dtable` block keyed by hunk (stable while scrolling inside it). */
interface Seg {
  key: string;
  group: boolean;
  split: boolean;
  items: { r: Row; i: number }[];
}
export function groupWindowRows(slice: readonly { r: Row; i: number }[], effMode: 'unified' | 'split'): Seg[] {
  const out: Seg[] = [];
  let g: Seg | null = null;
  for (let k = 0; k < slice.length; k++) {
    const { r, i } = slice[k];
    if (inHunk(r)) {
      const gk = `${r.file.path}${ROW_KEY_SEP}g${r.hi}`;
      if (!g || g.key !== gk) {
        g = { key: gk, group: true, split: r.kind === 'split' || effMode === 'split', items: [] };
        out.push(g);
      }
      g.items.push({ r, i });
    } else {
      g = null;
      out.push({ key: r.key, group: false, split: false, items: [{ r, i }] });
    }
  }
  return out;
}
