/** Response from `POST|GET /api/v1/plugins/{slug}/iframe-token` (OT-24.27). */
export interface ScopedPluginTokenResp {
  token: string;
  slug: string;
  api_base: string;
  scope: 'view' | 'edit';
  expires_at: string;
}

export interface RevokePluginReq {
  /** Absent or null denies every host operation. [] leaves host grants intact. */
  capabilities?: string[] | null;
  /** Defaults to true. */
  revoke_iframe_sessions?: boolean;
}

export interface RevokePluginResp {
  slug: string;
  revoked_capabilities: string[];
  revoked_iframe_sessions: number;
}

export interface PluginJiraProxyReq {
  account: string;
  /** Relative Jira REST path, with query parameters supplied separately. */
  path: string;
  method?: 'GET' | 'POST' | 'PUT' | 'DELETE';
  query?: Record<string, string>;
  body?: unknown;
}

export interface PluginJiraProxyResp {
  /** Jira's HTTP status, including errors returned inside an HTTP 200 envelope. */
  status: number;
  content_type: string;
  /** Parsed JSON, or a string for non-JSON responses. */
  body: unknown;
}
