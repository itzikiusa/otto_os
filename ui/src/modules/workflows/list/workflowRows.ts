import { getCollator } from '../../../lib/intlCache.ts';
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

const collator = getCollator(undefined, { numeric: true, sensitivity: 'base' });
const workflowHaystack = new WeakMap<Workflow, { nodesRef: unknown; name: string; desc: string; text: string }>();

function haystackOf(w: Workflow): string {
  const nodes = w.graph?.nodes;
  const desc = w.description ?? '';
  const hit = workflowHaystack.get(w);
  if (hit && hit.nodesRef === nodes && hit.name === w.name && hit.desc === desc) return hit.text;
  const parts: string[] = [w.name, desc];
  if (nodes) for (let i = 0; i < nodes.length; i++) parts.push(nodes[i].name);
  const text = parts.join(' ').toLowerCase();
  workflowHaystack.set(w, { nodesRef: nodes, name: w.name, desc, text });
  return text;
}

export function libraryRows(workflows: readonly Workflow[], query: string, filter: LibraryFilter, sort: LibrarySort): Workflow[] {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const shown: { w: Workflow; r: number; ts: number }[] = [];
  const byUpdated = sort === 'updated';
  const needRank = sort === 'last-run';
  const needTs = sort !== 'name';
  for (let i = 0; i < workflows.length; i++) {
    const w = workflows[i];
    if (filter === 'active' && !active(w)) continue;
    if (filter === 'needs' && inboxFold(stateOf(w) ?? 'unknown') !== 'needs') continue;
    if (filter === 'failed' && stateOf(w) !== 'failed') continue;
    if (filter === 'unused' && (w.last_run || active(w))) continue;
    if (terms.length) {
      const text = haystackOf(w);
      let ok = true;
      for (let j = 0; j < terms.length; j++) if (!text.includes(terms[j])) { ok = false; break; }
      if (!ok) continue;
    }
    const rawStamp = byUpdated ? w.updated_at : w.last_run?.ended_at;
    shown.push({
      w,
      r: needRank ? (active(w) ? 0 : w.last_run ? 1 : 2) : 0,
      ts: needTs && rawStamp ? Date.parse(rawStamp) : 0,
    });
  }
  // Never rank a recently edited but never-run definition above actual runs.
  shown.sort((a, b) => {
    if (needRank && a.r !== b.r) return a.r - b.r;
    if (needTs && a.ts !== b.ts) return b.ts - a.ts;
    return collator.compare(a.w.name, b.w.name);
  });
  return shown.map((x) => x.w);
}

/** Goals fold apart from authored workflows while keeping the caller's order. */
export function splitGoals<W extends Pick<Workflow, 'origin'>>(list: readonly W[]): { workflows: W[]; goals: W[] } {
  const workflows: W[] = [];
  const goals: W[] = [];
  for (let i = 0; i < list.length; i++) {
    const w = list[i];
    if (w.origin === 'goal') goals.push(w);
    else workflows.push(w);
  }
  return { workflows, goals };
}
