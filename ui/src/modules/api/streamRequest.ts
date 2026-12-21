import type { ApiEnvironment, ExecuteApiReq } from '../../lib/api/types';
import type { ApiDraft } from '../../lib/stores/apiClient.svelte';
import { NO_ENV_SENTINEL } from './prodGuard';

// Both fresh connections and cursor resumes must use exactly the same draft,
// environment, runtime overrides and transport settings.
export function streamRequest(
  draft: ApiDraft,
  env: ApiEnvironment | null,
  runtimeVars: Record<string, string>,
): ExecuteApiReq {
  return {
    method: draft.method, url: draft.url, headers: draft.headers, query: draft.query,
    body: draft.body, body_mode: draft.body_mode, auth: draft.auth,
    environment_id: env?.id ?? NO_ENV_SENTINEL, vars: { ...runtimeVars },
    timeout_ms: draft.settings?.timeout_ms ?? null,
    follow_redirects: draft.settings?.follow_redirects ?? true,
    verify_ssl: draft.settings?.verify_ssl ?? true,
    ssh_connection_id: draft.kind === 'websocket' ? null : (draft.ssh_connection_id ?? null),
  };
}
