import type { BackgroundTask, RuntimeSession } from '../../../lib/api/types';
import type { RuntimeProjection } from './projection';

const NONE: BackgroundTask[] = [];

/** The provider session is a whole upsert. An omitted list means empty,
 *  even if an earlier session-list response still contains a task. On
 *  reconnect, use the row until replay catches up with its sequence. */
export function backgroundTasks(
  projection: Pick<RuntimeProjection, 'session' | 'lastSequence'> | undefined | null,
  row: Pick<RuntimeSession, 'last_sequence' | 'background_tasks' | 'status'> | undefined | null,
): BackgroundTask[] {
  if (row?.status === 'closed') return NONE;
  if (projection?.session && projection.lastSequence >= (row?.last_sequence ?? 0)) {
    return projection.session.background_tasks ?? NONE;
  }
  return row?.background_tasks ?? NONE;
}
