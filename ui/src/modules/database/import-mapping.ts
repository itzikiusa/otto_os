// Import dialog column mapping: which table column each file column goes to.
import type { ImportTargetColumn } from '../../lib/api/types';

/** Pre-match each file column to the table column of the same name (case-
 *  insensitive), never reusing a table column and never a generated one;
 *  unmatched file columns are skipped (`null`). */
export function autoMatch(fileColumns: string[], targets: ImportTargetColumn[]): (string | null)[] {
  const free = targets.filter((t) => !t.generated).map((t) => t.name);
  return fileColumns.map((c) => {
    const i = free.findIndex((t) => t.toLowerCase() === c.trim().toLowerCase());
    return i < 0 ? null : free.splice(i, 1)[0];
  });
}

/** The `columns` to send, or `undefined` when every file column keeps its own
 *  name (the import then reads the header as before). */
export function mappingParam(fileColumns: string[], mapping: (string | null)[]): (string | null)[] | undefined {
  return mapping.some((m, i) => m !== fileColumns[i]) ? mapping : undefined;
}

/** A mapping problem to show, or null: nothing imported, or one table column chosen twice. */
export function mappingError(mapping: (string | null)[]): string | null {
  const chosen = mapping.filter((m): m is string => m !== null);
  if (!chosen.length) return 'Map at least one column.';
  const dup = chosen.find((m, i) => chosen.findIndex((o) => o.toLowerCase() === m.toLowerCase()) !== i);
  return dup ? `Two file columns go to ${dup}.` : null;
}
