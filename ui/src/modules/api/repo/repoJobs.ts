// When a reading of a repository is over. Apart from the review's wording
// (repoModel.ts), because the page watches readings before anybody opens one.
import type { RepoJob, RepoStage } from '../../../lib/api/types';

export const isOver = (stage: RepoStage): boolean =>
  stage === 'ready' || stage === 'failed' || stage === 'cancelled';

/** The jobs that ended since the last look and nobody has open. */
export function justEnded(
  before: readonly RepoJob[],
  now: readonly RepoJob[],
  openId: string | null,
): RepoJob[] {
  const ran = new Set(before.filter((j) => !isOver(j.stage)).map((j) => j.id));
  return now.filter((j) => ran.has(j.id) && j.id !== openId && (j.stage === 'ready' || j.stage === 'failed'));
}
