// Skills Evaluator API helpers: discover skill sources, configure defaults,
// start runs, and poll a run's iterations/findings.

import { api } from './client';
import type {
  EvalMatrix,
  EvalScore,
  GoldenTask,
  GoldenTaskReq,
  ImplDiffResp,
  LibrarySkill,
  PromoteGate,
  PromoteSkillReq,
  RateIterationReq,
  RegressionReq,
  RunGoldenReq,
  SkillEval,
  SkillEvalConfig,
  SkillEvalSummaryPage,
  SkillSourcesResp,
  StartMatrixReq,
  StartSkillEvalReq,
} from './types';

const enc = encodeURIComponent;

export const skillsEvalApi = {
  /** Skills the user can pick from (Otto library + provider on-disk skills). */
  listSources: (wsId: string) =>
    api.get<SkillSourcesResp>(`/workspaces/${enc(wsId)}/skill-sources`),

  /** Default validations / improver / iterations for the start form. */
  getConfig: () => api.get<SkillEvalConfig>('/settings/skill-eval'),
  putConfig: (body: SkillEvalConfig) =>
    api.put<SkillEvalConfig>('/settings/skill-eval', body),

  /** Start a run; returns the freshly-created run (status "running"). */
  start: (wsId: string, body: StartSkillEvalReq) =>
    api.post<SkillEval>(`/workspaces/${enc(wsId)}/skill-evaluations`, body),

  /** All runs for a workspace, newest first — FULL payloads (every
   *  iteration). Prefer `listSummaries` for lists. */
  list: (wsId: string) =>
    api.get<SkillEval[]>(`/workspaces/${enc(wsId)}/skill-evaluations`),

  /** One page of run summaries (single query, no iterations), newest first;
   *  `skill` keeps runs of that skill (source or matrix dimension). */
  listSummaries: (wsId: string, p: { limit?: number; cursor?: string | null; skill?: string } = {}) => {
    const q = new URLSearchParams({ summary: '1' });
    if (p.limit) q.set('limit', String(p.limit));
    if (p.cursor) q.set('cursor', p.cursor);
    if (p.skill) q.set('skill', p.skill);
    return api.get<SkillEvalSummaryPage>(`/workspaces/${enc(wsId)}/skill-evaluations?${q}`);
  },

  /** A single run with all its iterations (poll while running). */
  get: (evalId: string) => api.get<SkillEval>(`/skill-evaluations/${enc(evalId)}`),

  /** Stop an in-flight run (kills its agent sessions). */
  cancel: (evalId: string) => api.post<SkillEval>(`/skill-evaluations/${enc(evalId)}/cancel`),

  /** Delete a run: archives sessions, removes worktrees, drops the rows. */
  remove: (evalId: string) => api.del<void>(`/skill-evaluations/${enc(evalId)}`),

  /** Save an iteration's skill back to the Otto library. */
  promote: (evalId: string, body: PromoteSkillReq) =>
    api.post<LibrarySkill>(`/skill-evaluations/${enc(evalId)}/promote`, body),

  /** The code the implementation agent produced in an iteration's worktree. */
  implDiff: (evalId: string, iterId: string) =>
    api.get<ImplDiffResp>(`/skill-evaluations/${enc(evalId)}/iterations/${enc(iterId)}/diff`),

  /** Re-run a single validation agent within an iteration. */
  retryValidation: (evalId: string, iterId: string, index: number) =>
    api.post<SkillEval>(
      `/skill-evaluations/${enc(evalId)}/iterations/${enc(iterId)}/agents/${index}/retry`,
    ),

  // --- Eval lab: scoring, rating, gate ------------------------------------

  /** An iteration's multi-signal score. */
  iterScore: (evalId: string, iterId: string) =>
    api.get<EvalScore>(`/skill-evaluations/${enc(evalId)}/iterations/${enc(iterId)}/score`),

  /** Record a human rating (0–5) and re-derive the iteration's score. */
  rate: (evalId: string, iterId: string, body: RateIterationReq) =>
    api.post<SkillEval>(
      `/skill-evaluations/${enc(evalId)}/iterations/${enc(iterId)}/rate`,
      body,
    ),

  /** Whether (and why) the run's best (or a named) iteration may be promoted. */
  promoteGate: (evalId: string, iterationId?: string) =>
    api.get<PromoteGate>(
      `/skill-evaluations/${enc(evalId)}/promote-gate${iterationId ? `?iteration_id=${encodeURIComponent(iterationId)}` : ''}`,
    ),

  /** Capture a (failed) iteration as a regression golden task. */
  regression: (evalId: string, iterId: string, body: RegressionReq = {}) =>
    api.post<GoldenTask>(
      `/skill-evaluations/${enc(evalId)}/iterations/${enc(iterId)}/regression`,
      body,
    ),

  // --- Golden tasks -------------------------------------------------------

  listGolden: (wsId: string, repoKey?: string) =>
    api.get<GoldenTask[]>(
      `/workspaces/${enc(wsId)}/golden-tasks${repoKey ? `?repo_key=${encodeURIComponent(repoKey)}` : ''}`,
    ),
  createGolden: (wsId: string, body: GoldenTaskReq) =>
    api.post<GoldenTask>(`/workspaces/${enc(wsId)}/golden-tasks`, body),
  getGolden: (id: string) => api.get<GoldenTask>(`/golden-tasks/${enc(id)}`),
  updateGolden: (id: string, body: GoldenTaskReq) =>
    api.put<GoldenTask>(`/golden-tasks/${enc(id)}`, body),
  deleteGolden: (id: string) => api.del<void>(`/golden-tasks/${enc(id)}`),
  runGolden: (id: string, body: RunGoldenReq = {}) =>
    api.post<SkillEval>(`/golden-tasks/${enc(id)}/run`, body),

  // --- Matrices -----------------------------------------------------------

  listMatrices: (wsId: string) =>
    api.get<EvalMatrix[]>(`/workspaces/${enc(wsId)}/eval-matrices`),
  createMatrix: (wsId: string, body: StartMatrixReq) =>
    api.post<EvalMatrix>(`/workspaces/${enc(wsId)}/eval-matrices`, body),
  getMatrix: (id: string) => api.get<EvalMatrix>(`/eval-matrices/${enc(id)}`),
  cancelMatrix: (id: string) =>
    api.post<EvalMatrix>(`/eval-matrices/${enc(id)}/cancel`),
};
