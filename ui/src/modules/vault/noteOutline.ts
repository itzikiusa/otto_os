// The headings of a note as outline rows: which occurrence of its text each one
// is, and the id the reading view gives it.
import { slugifyHeading } from '../../lib/render/markdown';
import type { VaultHeading } from '../../lib/api/types';

export interface OutlineRow extends VaultHeading {
  occ: number;
  id: string;
}

export function outlineRows(headings: readonly VaultHeading[]): OutlineRow[] {
  const counts = new Map<string, number>();
  return headings.map((h) => {
    const slug = slugifyHeading(h.text);
    const occ = counts.get(slug) ?? 0;
    counts.set(slug, occ + 1);
    return { ...h, occ, id: occ > 0 ? `h-${slug}--${occ + 1}` : `h-${slug}` };
  });
}

/** The rows beside the note. A first heading that is the note's title is
 *  already at the top of the page. */
export function pageRows(rows: readonly OutlineRow[], firstIsTitle: boolean): OutlineRow[] {
  return firstIsTitle ? rows.slice(1) : [...rows];
}

/** The row the reader is in; above the first one, the first one. */
export function activeRow(rows: readonly OutlineRow[], activeId: string): string {
  return rows.some((r) => r.id === activeId) ? activeId : (rows[0]?.id ?? '');
}
