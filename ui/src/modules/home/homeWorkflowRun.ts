import type { ActiveWorkflowRun } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { fallbackState, runWaits, runWord } from '../../lib/workflowRunWords.ts';

/** Today, Work timeline and the Workflows box all read the active endpoint,
 *  which includes queued runs and settled runs on hold. */
export function homeWorkflowRun(run: ActiveWorkflowRun) {
  const isRunning = run.status === 'running';
  const waiting = isRunning && run.waiting_approval === true;
  const overview = run.overview ?? { state: fallbackState(run.status), attention: [] };
  const status = runWord(overview);
  const attention = waiting || status.tone === 'warning';
  const needsYou = runWaits(run);

  // Only legacy runs need an inferred step. The overview counts completed
  // steps, excluding skipped branches and accounting for parallel steps.
  let progress = '';
  if (run.overview) {
    const { steps_done, steps_total } = run.overview;
    if (steps_total > 0) progress = `${steps_done}/${plural(steps_total, 'step')}`;
  } else if (isRunning && run.nodes_total > 0) {
    progress = `step ${Math.min(run.nodes_done + 1, run.nodes_total)}/${run.nodes_total}`;
  }
  return { isRunning, waiting, state: overview.state, word: status.word, attention, needsYou, progress };
}

/** "Step 3 of 8": where a run is, for Home's side column. '' without steps. */
export function stepText(run: ActiveWorkflowRun): string {
  const done = run.overview ? run.overview.steps_done : run.nodes_done;
  const total = run.overview ? run.overview.steps_total : run.nodes_total;
  return total > 0 ? `Step ${Math.min(done + 1, total)} of ${total}` : '';
}
