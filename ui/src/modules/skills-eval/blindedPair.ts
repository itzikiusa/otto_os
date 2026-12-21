// Blinded paired A/B evaluation API client & re-exports (OT-33.01 & OT-33.03).

import { api } from '../../lib/api/client';
import type { PromoteGate } from '../../lib/api/types';
import type { BlindedJudgmentInput, BlindedPairReport } from './blindedPairMath';

export * from './blindedPairMath';

export interface BlindedPairEvalReq {
  candidate_a: string;
  candidate_b: string;
  seed?: number;
  criteria?: string;
  judge_provider?: string;
  run_judge?: boolean;
  examples: Array<{
    example_id: string;
    task?: string;
    eval_a_id?: string;
    eval_b_id?: string;
    candidate_a_output?: string;
    candidate_b_output?: string;
    forward_x_is_a?: boolean;
    forward?: BlindedJudgmentInput;
    reversed?: BlindedJudgmentInput;
  }>;
}

/** Fetch the promote gate for a specific candidate (`tested` | `improved`) and
 *  target library name (OT-33.01). */
export function fetchPromoteGateForCandidate(
  evalId: string,
  iterationId: string,
  source: 'tested' | 'improved',
  name?: string,
): Promise<PromoteGate> {
  const q = new URLSearchParams({ iteration_id: iterationId, source });
  if (name?.trim()) q.set('name', name.trim());
  return api.get<PromoteGate>(`/skill-evaluations/${encodeURIComponent(evalId)}/promote-gate?${q}`);
}

/** Execute or score a blinded paired A/B evaluation on the daemon (OT-33.03). */
export function runBlindedPairApi(
  wsId: string,
  body: BlindedPairEvalReq,
): Promise<BlindedPairReport> {
  return api.post<BlindedPairReport>(
    `/workspaces/${encodeURIComponent(wsId)}/skill-evaluations/blinded-pair`,
    body,
  );
}
