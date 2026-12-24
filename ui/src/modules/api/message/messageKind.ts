// Turning a tab into a message and back. What the other kind holds is put
// aside for this visit, so looking at the other kind loses nothing.
import { blankMessage } from '../../../lib/api/messageShape';
import type { MessageSettings } from '../../../lib/api/types';
import { withMessage, type ApiDraft } from '../../../lib/stores/apiClient.svelte';

type Request = Pick<ApiDraft, 'method' | 'url' | 'body_mode' | 'headers' | 'query' | 'auth' | 'ssh_connection_id' | 'k8s_route'>;
const requests = new Map<string, Request>();
const messages = new Map<string, MessageSettings>();

/** A message has no URL, query, auth or tunnel of its own: they never travel
 *  along hidden. */
export function toMessage(d: ApiDraft): ApiDraft {
  const { method, url, body_mode, headers, query, auth, ssh_connection_id, k8s_route } = d;
  const key = d.tabId ?? '';
  requests.set(key, { method, url, body_mode, headers, query, auth, ssh_connection_id, k8s_route });
  return withMessage(
    { ...d, headers: [], query: [], auth: { type: 'none' }, ssh_connection_id: null, k8s_route: null },
    messages.get(key) ?? blankMessage(),
  );
}

/** The HTTP request it was, or an empty one that keeps the body. */
export function fromMessage(d: ApiDraft): ApiDraft {
  const key = d.tabId ?? '';
  if (d.message) messages.set(key, d.message);
  const { message: _, ...rest } = d;
  const blank = { method: 'POST', url: '', body_mode: d.message?.body_format === 'json' ? 'json' as const : 'raw' as const };
  return { ...rest, ...(requests.get(key) ?? blank), kind: 'http' };
}
