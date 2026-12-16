import type { DesignSearchHit } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';

// Allow one slot for the open design and one extra match to prove overflow.
const REFERENCE_PAGE_SIZE = 30;
export const REFERENCE_SEARCH_LIMIT = REFERENCE_PAGE_SIZE + 2;

export function referenceResults(rows: DesignSearchHit[], currentId: string) {
  const eligible = rows.filter((h) => h.artifact.id !== currentId);
  const hits = eligible.slice(0, REFERENCE_PAGE_SIZE);
  const count = plural(hits.length, 'result');
  return { hits, summary: eligible.length > hits.length ? `Showing the first ${count}` : count };
}
