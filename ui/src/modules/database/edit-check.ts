// Checks a typed cell draft against its column before it is parked (C-273,
// C-274, C-282): a value the column can't hold fails at the cell, not after
// Review & apply. Pure (the schema column comes from the edit flow's object
// detail), so node tests import it.
import type { DbColumnDef } from '../../lib/api/types';
import { columnKind } from './grid-format.ts';
import { isAuto, isGenerated } from './insert-form.ts';
export { isGenerated };

/** The members of a MySQL `enum('a','b''c')` / `set(…)` type, or null. */
export function enumValues(dataType: string | null | undefined): string[] | null {
  const m = /^\s*(enum|set)\s*\(([\s\S]*)\)\s*$/i.exec(dataType ?? '');
  if (!m) return null;
  const out: string[] = [];
  for (const [, v] of m[2].matchAll(/'((?:[^'\\]|''|\\.)*)'/g)) out.push(v.replace(/''/g, "'").replace(/\\(.)/g, '$1'));
  return out;
}

/** Why `value` can't be stored in the column (null = fine). Empty drafts and
 *  the Set NULL / Set empty sentinels are not checked; a column without a type
 *  (Mongo, Redis, expressions) takes anything. */
export function draftError(value: string, typeHint: string | null | undefined, def?: DbColumnDef): string | null {
  if (value === '') return def?.nullable === false && !emptyIsText(typeHint, def) ? 'The column is NOT NULL — enter a value' : null;
  if (value.startsWith('\u0000')) return null;
  const members = enumValues(def?.data_type);
  if (members) {
    const isSet = /^\s*set/i.test(def!.data_type);
    const bad = (isSet ? value.split(',') : [value]).filter((v) => !members.includes(v));
    return bad.length ? `Not one of ${members.map((v) => `'${v}'`).join(', ')}` : null;
  }
  const v = value.trim();
  switch (columnKind(typeHint)) {
    case 'num': return /^[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?$/.test(v) ? null : 'Not a number';
    case 'bool': return /^(true|false|t|f|yes|no|on|off|0|1)$/i.test(v) ? null : 'Use true or false';
    case 'time': return /^\d{4}-\d{1,2}-\d{1,2}|^-?\d+:\d{2}|^\d{4}$|^(now|today|tomorrow|yesterday|-?infinity|epoch)$/i.test(v) || /interval/i.test(typeHint ?? '') ? null : 'Not a date or time (use 2026-12-31 or 23:59:00)';
  }
  return null;
}

/** An emptied draft on a NOT NULL text column means the empty string, not
 *  NULL (which the column would refuse at apply time). */
export function emptyIsText(typeHint: string | null | undefined, def?: DbColumnDef): boolean {
  return def?.nullable === false && columnKind(typeHint || def.data_type) === 'text';
}

/** Columns the engine fills (auto-increment, serial, generated): a duplicated
 *  row leaves them out so it gets its own (C-293). */
export function engineOwned(schema: readonly DbColumnDef[]): Set<string> {
  return new Set(schema.filter((c) => isAuto(c) || isGenerated(c)).map((c) => c.name));
}
