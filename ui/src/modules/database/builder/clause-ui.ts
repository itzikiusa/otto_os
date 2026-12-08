// Small UI helpers the clause panel, the condition editor and the join
// dialog share.
import { tick } from 'svelte';
import { ctxMenu } from '../../../lib/contextmenu.svelte';
import { emptyGroup, nid, opsFor, valueKind, type CondGroup, type Condition } from './sql-builder';

/** A column choice: `key` is what the model stores, `label` what the menu shows. */
export interface ColOpt { key: string; label: string }
/** Every column on the canvas, with its engine type (value typing). */
export interface ColOption { key: string; alias: string; column: string; type: string }

export const STAR: ColOpt = { key: '*', label: '* (rows)' };

/** Every column picker: one filterable menu built on open, never a native
 *  select per row (3 × 150 columns made thousands of options, #162). */
export function colMenu(e: MouseEvent, opts: ColOpt[], current: string, onpick: (key: string) => void): void {
  ctxMenu.showAt(
    e.currentTarget as HTMLElement,
    opts.map((o) => ({ label: o.label, checked: o.key === current, action: () => onpick(o.key) })),
    { filter: opts.length > 8, filterPlaceholder: 'Find a column', maxVisible: 40 },
  );
}

/** Removing a row destroys its focused Remove button (keyed lists), so focus
 *  would fall to <body> mid-builder (WCAG 2.4.3). After the removal, focus
 *  the Remove on the row now at that index, else the previous row's, else
 *  the list's Add button. Buttons of one list share `data-qb-remove={key}`;
 *  its Add button carries `data-qb-add={key}`. */
export async function removeRow(e: MouseEvent, remove: () => void): Promise<void> {
  const btn = e.currentTarget as HTMLElement;
  const key = CSS.escape(btn.dataset.qbRemove ?? '');
  const root: ParentNode = btn.closest('.builder') ?? document;
  const removers = () => [...root.querySelectorAll<HTMLElement>(`[data-qb-remove="${key}"]`)];
  const idx = removers().indexOf(btn);
  remove();
  await tick();
  const rows = removers();
  const next = rows[Math.min(Math.max(idx, 0), rows.length - 1)] ?? root.querySelector<HTMLElement>(`[data-qb-add="${key}"]`);
  next?.focus();
}

export function countConds(g: CondGroup): number {
  return g.items.reduce((n, it) => n + (it.kind === 'group' ? countConds(it) : 1), 0);
}

/** A new condition on the first column (HAVING: COUNT(*) > …). */
function newCond(cols: ColOption[], having: boolean): Condition | null {
  const c = cols[0];
  if (!c) return null;
  const ref = { alias: c.alias, column: c.column };
  if (having) return { kind: 'cond', id: nid('c'), target: { ref: { ...ref, column: '*' }, fn: 'COUNT' }, op: '>', value: '' };
  return { kind: 'cond', id: nid('c'), target: { ref }, op: opsFor(valueKind(c.type))[0], value: '' };
}
export function addCond(g: CondGroup, cols: ColOption[], having: boolean): void {
  const c = newCond(cols, having);
  if (c) g.items.push(c);
}
/** A verbatim predicate (`created_at > now() - interval 7 day`, #157). */
export function addRaw(g: CondGroup): void {
  g.items.push({ kind: 'raw', id: nid('r'), sql: '' });
}
export function addGroup(g: CondGroup, cols: ColOption[], having: boolean): void {
  const inner = emptyGroup(g.conj === 'AND' ? 'OR' : 'AND');
  const c = newCond(cols, having);
  if (c) inner.items.push(c);
  g.items.push(inner);
}
