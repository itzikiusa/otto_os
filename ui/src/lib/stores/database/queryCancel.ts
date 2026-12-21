// Database Explorer store — the server-side cancel of a query run
// (`POST …/db/cancel`), split out of queryRuns.svelte.ts.

import { api, withDeadline, READ_DEADLINE_MS } from '../../api/client';
import type { DbCancelOutcome } from '../../api/types';
import { toasts } from '../../toast.svelte';
import { toastError } from '../../toastError';

/** Ask the server to cancel a run (`POST …/db/cancel`). With `report`, toast
 *  its outcome: only `cancelled` means the database stopped the work. */
export function sendQueryCancel(connBase: string, queryId: string, report: boolean, update?: (message: string) => void): Promise<void> {
  // Writes have no default transport deadline. Bound Stop so a lost cancel
  // response still releases the original query wait. Never retry cancellation.
  const deadline = withDeadline(READ_DEADLINE_MS);
  return api
    .post<DbCancelOutcome | undefined>(`${connBase}/cancel`, { query_id: queryId }, deadline.signal)
    .then((out) => {
      if (!report) return;
      switch (out?.status) {
        case 'aborted':
          update?.('Otto stopped sending statements. Work already sent may still finish on the server.');
          toasts.warn(
            'Query stopped in Otto',
            'No further statement will run, but a statement already sent may still finish on the server.',
          );
          break;
        case 'not_stoppable':
          update?.('The server continues running this query until completion or timeout.');
          toasts.warn(
            'Query is still running',
            'This engine cannot cancel it — it runs until it finishes or reaches its timeout.',
          );
          break;
        case 'not_running':
          update?.('The server reported no running query.');
          toasts.info('Query had already finished');
          break;
        case 'cancelled':
          update?.('The database confirmed cancellation.');
          toasts.info('Query stopped');
          break;
        default:
          update?.('The database did not confirm cancellation. Work may still finish.');
          toasts.warn('Cancellation unconfirmed', 'The query may still finish on the server.');
      }
    })
    .catch((e) => {
      update?.('The database did not confirm cancellation. Work may still finish.');
      if (report) toastError('Couldn’t stop the query', e);
    })
    .finally(deadline.done);
}
