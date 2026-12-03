// Filter options, labels, and row menu builders for QuestionsTab.
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { Tone } from '../../lib/status';
import type { ProductQuestion } from './types';

export type StatusFilter = 'all' | 'open' | 'posted' | 'answered' | 'discarded';
export type CatFilter = 'all' | 'scope' | 'data' | 'ux' | 'edge-case' | 'dependency' | 'other';

export const STATUS_OPTIONS: { value: StatusFilter; label: string }[] = [
  { value: 'all', label: 'All statuses' },
  { value: 'open', label: 'Open' },
  { value: 'posted', label: 'Posted' },
  { value: 'answered', label: 'Answered' },
  { value: 'discarded', label: 'Discarded' },
];

export const CAT_OPTIONS: { value: CatFilter; label: string }[] = [
  { value: 'all', label: 'All categories' },
  { value: 'scope', label: 'Scope' },
  { value: 'data', label: 'Data' },
  { value: 'ux', label: 'UX' },
  { value: 'edge-case', label: 'Edge case' },
  { value: 'dependency', label: 'Dependency' },
  { value: 'other', label: 'Other' },
];

export function filterQuestions(
  questions: ProductQuestion[],
  filterStatus: StatusFilter,
  filterCat: CatFilter,
): ProductQuestion[] {
  return questions.filter((q) => {
    if (filterStatus !== 'all' && q.status !== filterStatus) return false;
    if (filterCat !== 'all' && q.category !== filterCat) return false;
    return true;
  });
}

/** Question status → one tone + a sentence-case word (StatusBadge). */
export function questionStatusTone(status: string): Tone {
  switch (status) {
    case 'posted': return 'info';
    case 'answered': return 'success';
    default: return 'neutral';
  }
}

export function questionStatusLabel(status: string): string {
  return STATUS_OPTIONS.find((o) => o.value === status)?.label ?? status;
}

/** Category enum → its word ("edge-case" → "Edge case"); a neutral chip, no hues. */
export function questionCatLabel(cat: string): string {
  return CAT_OPTIONS.find((o) => o.value === cat)?.label ?? cat;
}

export function buildQuestionRowMenu(
  q: ProductQuestion,
  actions: {
    onEdit: () => void;
    onReopen: () => void;
    onDiscard: () => void;
    onDelete: () => void;
  },
): MenuItem[] {
  return [
    { label: 'Edit', icon: 'edit', action: actions.onEdit },
    q.status === 'discarded'
      ? { label: 'Reopen', icon: 'refresh', action: actions.onReopen }
      : { label: 'Discard', icon: 'x', action: actions.onDiscard },
    { separator: true },
    { label: 'Delete…', icon: 'trash', danger: true, action: actions.onDelete },
  ];
}
