// A flow's shortcut: `/feat` typed first in a new thread's message picks that
// flow. One place for its form and its rules, for the Flows page (which edits
// it) and Threads (which lists and matches it). Pure, so node:test covers it.
import type { FlowPreset } from './api/types';

/** Slash words the composer itself acts on (slashActions.parseInteractiveSlashInput):
 *  a flow can't take them. `/review` is the one a flow owns. */
const RESERVED = new Set(['model', 'effort', 'thinking', 'plan', 'code', 'mode', 'permissions', 'status', 'cost', 'usage', 'stats', 'diff', 'changes', 'files', 'terminal', 'new', 'clear', 'new-beside', 'btw']);

/** `feat`, `/Feat ` → `/feat`; '' stays ''. A key combo saved by an older Otto (`alt+shift+f`) is kept as it is. */
export function normalizeShortcut(raw: string | null | undefined): string {
  const s = (raw ?? '').trim().toLowerCase();
  if (!s || s === '/') return '';
  return isCombo(s) ? s : `/${s.replace(/^\/+/, '').replace(/\s+/g, '-')}`;
}
/** Key combos no longer start a flow; one saved earlier is still in the data. */
export const isCombo = (s: string | null | undefined): boolean => !!s && s.length > 1 && s.includes('+');

type Named = Pick<FlowPreset, 'id' | 'name' | 'shortcut'>;
/** Why a shortcut can't be saved, or null. `self` is the flow being edited, as saved. */
export function shortcutProblem(raw: string | null | undefined, flows: readonly Named[], self: Pick<FlowPreset, 'id' | 'shortcut'> | null): string | null {
  const s = normalizeShortcut(raw);
  if (!s || s === normalizeShortcut(self?.shortcut)) return null;
  if (!/^\/[a-z0-9][a-z0-9_-]{0,23}$/.test(s)) return 'Use / and up to 24 letters, digits, - or _.';
  if (RESERVED.has(s.slice(1))) return `${s} is one of Otto’s own commands. Choose another word.`;
  const clash = flows.find((f) => f.id !== self?.id && normalizeShortcut(f.shortcut) === s);
  return clash ? `${s} already starts “${clash.name}”.` : null;
}
