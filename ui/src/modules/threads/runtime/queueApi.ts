// Thin HTTP helpers for queue dependency management (OT-03.04) and
// authoritative submission status reconciliation (OT-03.01).

import { api } from '../../../lib/api/client';

import type {
  QueueDependencies,
  SetQueueDependenciesReq,
  SetQueueDependenciesResp,
  SubmissionStatusResp,
} from '../../../lib/api/types/execution-operations';

export type { SubmissionStatusResp };

/** Persist updated prerequisite IDs (`depends_on`) for a queued prompt on the
 *  daemon without deleting or re-creating the prompt (OT-03.04). */
export async function setQueueDependencies(
  sessionId: string,
  queuedId: string,
  dependsOn: readonly string[],
): Promise<SetQueueDependenciesResp> {
  return api.post<SetQueueDependenciesResp>(
    `/runtime-sessions/${encodeURIComponent(sessionId)}/queue/${encodeURIComponent(queuedId)}/dependencies`,
    { depends_on: [...dependsOn] } satisfies SetQueueDependenciesReq,
  );
}

/** Read persisted prerequisite IDs for every currently queued message in `sessionId`. */
export async function fetchQueueDependencies(
  sessionId: string,
): Promise<QueueDependencies> {
  return api.get<QueueDependencies>(
    `/runtime-sessions/${encodeURIComponent(sessionId)}/queue/dependencies`,
  );
}

/** Authoritatively check whether the daemon accepted `submissionId` (OT-03.01). */
export async function checkSubmissionStatus(
  sessionId: string,
  submissionId: string,
): Promise<SubmissionStatusResp> {
  return api.get<SubmissionStatusResp>(
    `/runtime-sessions/${encodeURIComponent(sessionId)}/submissions/${encodeURIComponent(submissionId)}`,
  );
}
