// Pure grouping, sorting, step parsing, and label/tone helpers for TestCasesTab.
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { BadgeTone } from '../../lib/status';
import type { ProductTestcase, TestcaseSteps } from './types';

export const CATEGORIES = ['happy', 'validation', 'error', 'edge'] as const;
export type Category = (typeof CATEGORIES)[number];

// Categories are kinds, not states: a neutral label + a kind icon, no hue.
export const CATEGORY_ICONS: Record<Category, IconName> = {
  happy: 'check',
  validation: 'shield',
  error: 'warning',
  edge: 'target',
};

export const CATEGORY_LABELS: Record<Category, string> = {
  happy: 'Happy Path',
  validation: 'Validation',
  error: 'Error Cases',
  edge: 'Edge Cases',
};

export const PRIORITY_ORDER: Record<string, number> = { high: 0, medium: 1, low: 2 };

export interface CaseAction {
  mode: 'idle' | 'approve' | 'changes' | 'edit';
  reviewNote: string;
  /** Inline error under the review note (never a toast for a field error). */
  noteError?: string;
  editTitle: string;
  editCategory: string;
  editPriority: string;
  editPreconditions: string; // newline-separated
  editSteps: string; // newline-separated
  editExpected: string;
  busy: boolean;
}

export const IDLE_ACTION: CaseAction = Object.freeze({
  mode: 'idle',
  reviewNote: '',
  editTitle: '',
  editCategory: '',
  editPriority: '',
  editPreconditions: '',
  editSteps: '',
  editExpected: '',
  busy: false,
});

export const EMPTY_STEPS: TestcaseSteps = Object.freeze({ preconditions: [], steps: [], expected: '' });

export function parseTestcaseSteps(json: string): TestcaseSteps {
  const parsed = safeJsonParseObject<Record<string, unknown>>(json, {});
  return Object.keys(parsed).length ? (parsed as unknown as TestcaseSteps) : EMPTY_STEPS;
}

export function buildStepsFromEdit(action: CaseAction): TestcaseSteps {
  return {
    preconditions: action.editPreconditions.split('\n').map((s) => s.trim()).filter(Boolean),
    steps: action.editSteps.split('\n').map((s) => s.trim()).filter(Boolean),
    expected: action.editExpected.trim(),
  };
}

export function orderCasesByIds(activeCases: ProductTestcase[], ids: string[]): ProductTestcase[] {
  const byId = new Map(activeCases.map((c) => [c.id, c]));
  const seen = new Set<string>();
  const result: ProductTestcase[] = [];
  for (const id of ids) {
    const tc = byId.get(id);
    if (tc) {
      result.push(tc);
      seen.add(id);
    }
  }
  for (const c of activeCases) {
    if (!seen.has(c.id)) result.push(c);
  }
  return result;
}

export function groupAndSortCases(
  orderedCases: ProductTestcase[],
  orderIndex: Map<string, number>,
): Record<Category, ProductTestcase[]> {
  const result: Record<Category, ProductTestcase[]> = {
    happy: [],
    validation: [],
    error: [],
    edge: [],
  };
  for (const c of orderedCases) {
    const cat = c.category as Category;
    if (cat in result) result[cat].push(c);
    else result.edge.push(c);
  }
  for (const cat of CATEGORIES) {
    result[cat].sort((a, b) => {
      const oa = orderIndex.get(a.id) ?? -1;
      const ob = orderIndex.get(b.id) ?? -1;
      if (oa !== ob) {
        if (oa !== -1 && ob !== -1) return oa - ob;
        if (oa === -1) return 1;
        if (ob === -1) return -1;
      }
      return (PRIORITY_ORDER[a.priority] ?? 99) - (PRIORITY_ORDER[b.priority] ?? 99);
    });
  }
  return result;
}

export function tcStatusTone(status: string): BadgeTone {
  switch (status) {
    case 'approved': return 'ok';
    case 'changes_requested': return 'warn';
    case 'rejected': return 'bad';
    case 'published': return 'info';
    default: return 'neutral';
  }
}

export function tcStatusLabel(status: string): string {
  switch (status) {
    case 'approved': return 'Accepted';
    case 'changes_requested': return 'Changes needed';
    case 'rejected': return 'Rejected';
    case 'draft': return 'Draft';
    case 'published': return 'Published';
    default: return status;
  }
}

export function tcPriorityClass(p: string): string {
  switch (p) {
    case 'high': return 'pri-high';
    case 'medium': return 'pri-medium';
    case 'low': return 'pri-low';
    default: return 'pri-medium';
  }
}
