import type { WorkflowGraph } from '../../../lib/api/types';

const fields: Record<string, string> = {
  connection_id: 'database connection', account_id: 'service account',
  cluster_id: 'broker cluster', ssh_connection_id: 'SSH connection',
  request_id: 'saved request and its authentication', environment_id: 'API environment',
  credential_id: 'credential', secret_ref: 'secret reference', provider: 'agent provider',
  providers: 'review providers', result_webhook: 'result webhook', result_chat: 'result chat',
};

/** Describe where to rebind. Never render auth values, headers or URLs. */
export function credentialBindings(graph: WorkflowGraph): string[] {
  const entries: string[] = [];
  function visit(name: string, kind: string, params: unknown) {
    const p = (params ?? {}) as Record<string, unknown>;
    const keys = new Set<string>();
    for (const [key, label] of Object.entries(fields)) if (p[key]) keys.add(label);
    if (kind === 'channel_notify') keys.add('workspace chat integrations');
    if (['git_pr', 'git_checkout', 'post_review_comments'].includes(kind)) keys.add('repository account');
    if (['http_request', 'api_run'].includes(kind)) {
      if (p.auth && (p.auth as {type?: string}).type !== 'none') keys.add('request authentication');
      if (p.headers && Object.keys(p.headers).length) keys.add('request headers');
      if (typeof p.url === 'string' && /@|\?|{{/.test(p.url)) keys.add('URL credentials or variables');
    }
    if (p.allow_write) keys.add('unattended database write authorization');
    if (keys.size) entries.push(name + ' — ' + [...keys].join(', '));
    if (kind === 'loop' && Array.isArray(p.steps)) {
      p.steps.forEach((s, i) => visit(name + ' → ' + (s?.name || 'Step ' + (i + 1)), s?.kind, s?.params));
    }
  }
  for (const node of graph.nodes) visit(node.name || node.id, node.kind, node.params);
  return entries;
}
