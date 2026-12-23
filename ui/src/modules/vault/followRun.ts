// The docs run on screen follows the runs list, which other windows and agents change too.
import { ApiError } from '../../lib/api/client';
import type { VaultDocsRun } from '../../lib/api/types';

export const isActiveRun = (r: VaultDocsRun): boolean =>
  r.state === 'running' || r.state === 'summarizing' || r.state === 'reviewing' || r.state === 'revising';

/** What the list means for the open run: its row when a finished run moved on (retried or
 *  resolved elsewhere), `'gone'` when it was deleted, else `'same'`. An active run has its own
 *  poll. The list is one page, so a run missing from it is asked for before it counts as gone. */
export async function followRun(open: VaultDocsRun | null, runs: readonly VaultDocsRun[], read: (id: string) => Promise<unknown>): Promise<VaultDocsRun | 'same' | 'gone'> {
  if (!open || isActiveRun(open)) return 'same';
  const row = runs.find((r) => r.id === open.id);
  if (row) return row.state === open.state ? 'same' : row;
  try {
    await read(open.id);
    return 'same';
  } catch (e) {
    return e instanceof ApiError && e.status === 404 ? 'gone' : 'same';
  }
}
