import type { RunState, Workflow } from '../../../lib/api/types';
import { ago, fallbackState, inboxFold, runWord, stepDuration } from '../runs/runWords.ts';

export type LibrarySort = 'last-run' | 'name' | 'updated';
export type LibraryFilter = 'all' | 'failed' | 'active' | 'needs' | 'unused';

export interface LibraryPosition {
  workspace: string;
  query: string;
  filter: LibraryFilter;
  sort: LibrarySort;
  goalsOpen: boolean;
  focusId: string | null;
  scroll: number;
}

type Summary = Pick<Workflow, 'last_run' | 'running_count'>;

function stateOf(w: Summary): RunState | null {
  const last = w.last_run;
  if (!last) return null;
  const state = (last.overview_state as RunState | null) ?? fallbackState(last.status);
  return last.attention && inboxFold(state) !== 'needs' ? 'needs_you' : state;
}

function active(w: Summary): boolean {
  const state = stateOf(w);
  return !!w.running_count || (!!state && inboxFold(state) !== 'recent');
}

/** The result belongs to this specific run. An older concurrent run must
 *  never replace a failed result with Working or point to the wrong run. */
export function workflowRow(w: Summary, now: number) {
  const last = w.last_run;
  const state = stateOf(w);
  const status = state && runWord({ state, attention: [] });
  return {
    word: status?.word ?? 'No runs yet',
    tone: status?.tone ?? '',
    time: last?.ended_at ? ago(now - Date.parse(last.ended_at)) : '',
    duration: last?.duration_ms != null ? stepDuration(last.duration_ms) : '',
  };
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
export function libraryRows(workflows: readonly Workflow[], query: string, filter: LibraryFilter, sort: LibrarySort): Workflow[] {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const shown = workflows.filter(w => {
    if (filter === 'active' && !active(w)) return false;
    if (filter === 'needs' && inboxFold(stateOf(w) ?? 'unknown') !== 'needs') return false;
    if (filter === 'failed' && stateOf(w) !== 'failed') return false;
    if (filter === 'unused' && (w.last_run || active(w))) return false;
    if (!terms.length) return true;
    const text = [w.name, w.description, ...(w.graph?.nodes ?? []).map(n => n.name)].join(' ').toLowerCase();
    return terms.every(t => text.includes(t));
  });
  // Never rank a recently edited but never-run definition above actual runs.
  const stamp = (w: Workflow) => sort === 'updated' ? w.updated_at : w.last_run?.ended_at;
  const rank = (w: Workflow) => active(w) ? 0 : w.last_run ? 1 : 2;
  return shown.sort((a, b) => {
    if (sort === 'last-run' && rank(a) !== rank(b)) return rank(a) - rank(b);
    const ta = stamp(a), tb = stamp(b);
    if (sort !== 'name' && ta !== tb) return (tb ? Date.parse(tb) : 0) - (ta ? Date.parse(ta) : 0);
    return collator.compare(a.name, b.name);
  });
}

/** Goals fold apart from authored workflows while keeping the caller's order. */
export function splitGoals<W extends Pick<Workflow, 'origin'>>(list: readonly W[]): { workflows: W[]; goals: W[] } {
  return { workflows: list.filter((w) => w.origin !== 'goal'), goals: list.filter((w) => w.origin === 'goal') };
}
