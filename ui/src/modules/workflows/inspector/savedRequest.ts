import { api } from '../../../lib/api/client';
import type { ApiRequest } from '../../../lib/api/types';
import { requestMeta } from './variables';

/** Fetch the selected request only. Never persist its credential fields in the graph. */
export async function savedRequest(wsId: string, id: string) {
  const row = await api.get<ApiRequest>(
    '/workspaces/' + encodeURIComponent(wsId) + '/api-client/requests/' + encodeURIComponent(id),
    undefined, { noDedupe: true },
  );
  if (row.id !== id) throw new Error('Choose the saved request again.');
  return requestMeta(row, wsId);
}
