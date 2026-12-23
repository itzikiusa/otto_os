// Which policy rules can decide a call to one registered server (pure;
// unit/toolEffect.test.ts). Mirrors the server half of `policy::matches`
// (crates/otto-mcp/src/policy.rs): the daemon decides, this only sorts.
import type { McpPolicy } from '../../lib/api/types.ts';

export function policyTouches(policy: Pick<McpPolicy, 'match'>, server: { id: string; name: string }): boolean {
  const m = policy.match;
  if (!m || typeof m !== 'object') return true;
  const { server_id, server_name } = m as { server_id?: unknown; server_name?: unknown };
  if (typeof server_id === 'string' && server_id !== server.id) return false;
  return typeof server_name !== 'string' || server_name === server.name;
}
