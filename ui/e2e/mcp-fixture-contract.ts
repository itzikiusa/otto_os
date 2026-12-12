// Fail the walkthrough before opening the page. A misspelled writer otherwise
// silently exercises the generic approval UI and produces a misleading score.
type Entry = { name: string; category?: string | null; enabled: boolean; mutating: boolean; description: string };
export function mcpApprovalResponse<T>(url: string, rows: T[]) {
  return new URL(url).searchParams.get('paged') === 'true'
    ? { rows, next_offset: rows.length, has_more: false }
    : rows;
}
export function validateMcpApprovalFixture(catalog: { tools: Entry[] }, fixture: unknown): Entry {
  function requireField(ok: unknown, field: string): asserts ok {
    if (!ok) throw new Error(`MCP fixture gap — ${field}. Recording and scoring stopped.`);
  }
  requireField(fixture && typeof fixture === 'object', 'missing approval payload');
  const a = fixture as Record<string, unknown>;
  const op = catalog.tools.find((t) => t.name === a.tool);
  requireField(op, `unknown catalog operation ${String(a.tool)}`);
  requireField(
    op.mutating && typeof op.description === 'string' && typeof op.enabled === 'boolean',
    'invalid catalog writer',
  );
  requireField(
    a.server_name === 'otto' && a.server_id === null && a.kind === 'tool_call',
    'expected a built-in Otto tool',
  );
  requireField(
    a.status === 'pending' && ['sensitive', 'dangerous', 'agent_rule'].includes(String(a.risk_label)),
    'invalid approval status or risk label',
  );
  for (const key of ['workspace_id', 'id', 'title', 'args_redacted_json', 'requested_by', 'created_at']) {
    requireField(typeof a[key] === 'string' && a[key].trim(), `missing ${key}`);
  }
  for (const key of [
    'detail',
    'requested_by_kind',
    'decided_by',
    'decision_note',
    'decided_at',
    'consumed_at',
    'expires_at',
  ]) {
    requireField(a[key] === null || typeof a[key] === 'string', `missing or invalid ${key}`);
  }
  let args: Record<string, unknown> | null = null;
  try {
    args = JSON.parse(String(a.args_redacted_json));
  } catch {
    /* labelled below */
  }
  requireField(args && typeof args === 'object' && !Array.isArray(args), 'invalid redacted arguments');
  requireField(!('workspace_id' in args) || args.workspace_id === a.workspace_id, 'workspace scope mismatch');
  if (op.name === 'otto.slack_post_message') {
    requireField(args.workspace_id === a.workspace_id, 'Slack workspace scope missing');
    requireField(op.category === 'Channels', 'Slack writer category changed');
    requireField(
      typeof args.channel === 'string' && args.channel.trim() && typeof args.text === 'string' && args.text.trim(),
      'Slack target or message missing',
    );
    requireField(['bot', 'me', 'user'].includes(String(args.as ?? 'bot')), 'invalid Slack sender');
    if (args.as === 'user' || args.as === 'me') {
      requireField(a.risk_label !== 'dangerous', 'personal Slack consent must be mandatory');
      requireField(typeof args.team === 'string' && args.team.trim(), 'personal Slack team scope missing');
    }
  }
  return op;
}
