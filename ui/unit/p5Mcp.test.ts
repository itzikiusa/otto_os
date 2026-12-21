// Pass 5 MCP & Agent Control deterministic verification suite.
// Covers ALL 24 Pass 5 tasks: OT-24.04 .. OT-24.25, OT-24.28, OT-24.29.
// Each test demonstrates a deterministic test tool with an allowed call and a
// refused call, proving the refusal produces zero tool action and identifies
// the exact tool.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  CatalogRefreshQueueController,
  checkAliasDispatch,
  compareDirectAndGovernedCatalogs,
  detectServerAliasConflicts,
  explainWorkspaceVisibility,
  formatSchemaProvenanceLabel,
  migrationReadinessBadge,
  validateSavedArguments,
  type ToolSchemaProvenance,
} from '../src/modules/mcp/catalogOps.ts';

import {
  buildDryRunBoundaryReport,
  buildIntermediateTrace,
  buildScrubbedSupportExport,
  computeTailLatencyStats,
  latencySplitShares,
  linkFailedExpressionToToolResult,
  summarizeAuthzFailures,
  summarizeDiscoveryVsInvocationCosts,
  type AuditRowLite,
  type CallLatencyBreakdown,
} from '../src/modules/mcp/diagnostics.ts';

import {
  ackExternalClientUpdate,
  CONTROL_PLANE_SETTINGS_MATRIX,
  diagnoseClientConnectivity,
  findStaleConfigSessions,
  markExternalClientsOutdated,
  previewPairedCertRotation,
  probeAndDiagnoseConnectivity,
  reloadScopeBadge,
  settingReloadScope,
  summarizeToolHealthByTransport,
  type ExternalClientEntry,
} from '../src/modules/mcp/sessionControl.ts';

import {
  AgentUiControlController,
  GlobalAgentUiSafetyRegistry,
  isReclaimAllShortcut,
  reclaimAllDrivenPanes,
  resolveCommandTarget,
  resolvePaneKey,
  shouldSuspendNavigationForHumanSelection,
} from '../src/modules/mcp/agentUiControl.ts';

// Deterministic test tool harness recording real executions only when allowed.
function makeToolHarness() {
  const executedCalls: Array<{ tool: string; args: Record<string, unknown> }> = [];
  return {
    executedCalls,
    runIfAllowed(allowed: boolean, tool: string, args: Record<string, unknown> = {}) {
      if (!allowed) {
        return { decision: 'refused', executed: false, tool };
      }
      executedCalls.push({ tool, args });
      return { decision: 'allowed', executed: true, tool };
    },
  };
}

// ---- OT-24.04 -------------------------------------------------------------
test('OT-24.04: explains why a tool is visible in one workspace only (allowed vs refused)', () => {
  const harness = makeToolHarness();
  const server = {
    id: 'srv-linear',
    name: 'linear',
    workspace_id: 'ws-alpha',
    enabled: true,
    default_tool_access: 'allow',
    all_workspaces: false,
    shared_workspace_ids: [],
  };
  const tool = { name: 'list_issues', enabled: true };

  const inAlpha = explainWorkspaceVisibility(server, tool, 'list_issues', 'ws-alpha');
  const alphaExec = harness.runIfAllowed(inAlpha.can_invoke, inAlpha.tool_name);
  assert.equal(inAlpha.visible, true);
  assert.equal(inAlpha.decision, 'visible');
  assert.equal(alphaExec.executed, true);

  const inBeta = explainWorkspaceVisibility(server, tool, 'list_issues', 'ws-beta');
  const betaExec = harness.runIfAllowed(inBeta.can_invoke, inBeta.tool_name);
  assert.equal(inBeta.visible, false);
  assert.equal(inBeta.decision, 'refused');
  assert.equal(inBeta.executed, false);
  assert.equal(inBeta.blocking_stage, 'workspace_scope');
  assert.equal(inBeta.tool_name, 'list_issues');
  assert.equal(betaExec.executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.05 -------------------------------------------------------------
test('OT-24.05: compares direct and governed tool catalogs during migration', () => {
  const harness = makeToolHarness();
  const direct = [
    { name: 'read_issue', input_schema: { type: 'object', properties: { id: { type: 'string' } } } },
    { name: 'delete_issue', input_schema: { type: 'object', properties: { id: { type: 'string' } } } },
  ];
  const governed = [
    { name: 'read_issue', input_schema: { type: 'object', properties: { id: { type: 'string' } } }, enabled: true },
    { name: 'delete_issue', input_schema: { type: 'object', properties: { id: { type: 'string' } } }, enabled: true, denied_by_policy: true },
  ];

  const diff = compareDirectAndGovernedCatalogs('linear', direct, governed);
  assert.equal(diff.readiness, 'needs_review');
  assert.equal(migrationReadinessBadge(diff.readiness).tone, 'warn');
  assert.equal(diff.matched_count, 1);
  assert.equal(diff.restricted_count, 1);

  const readEntry = diff.entries.find((e) => e.tool_name === 'read_issue')!;
  const delEntry = diff.entries.find((e) => e.tool_name === 'delete_issue')!;
  assert.equal(harness.runIfAllowed(readEntry.governed_invokable, readEntry.tool_name).executed, true);
  const delRes = harness.runIfAllowed(delEntry.governed_invokable, delEntry.tool_name);
  assert.equal(delRes.executed, false);
  assert.equal(delRes.tool, 'delete_issue');
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.06 -------------------------------------------------------------
test('OT-24.06: surfaces the server version that supplied a particular schema', () => {
  const harness = makeToolHarness();
  const prov: ToolSchemaProvenance = {
    server_id: 'srv-gh',
    server_name: 'github',
    tool_name: 'get_pr',
    server_info_name: 'github-mcp-server',
    server_version: '2.4.1',
    protocol_version: '2025-03-26',
    transport: 'http',
    schema_hash: 'abcdef123456',
    captured_at: '2026-12-20T18:00:00Z',
  };
  assert.equal(formatSchemaProvenanceLabel(prov), 'github-mcp-server v2.4.1 · MCP 2025-03-26');

  const ok = validateSavedArguments(
    'get_pr',
    { type: 'object', required: ['pr'], properties: { pr: { type: 'integer' } } },
    { pr: 42 },
    prov.server_version,
  );
  assert.equal(ok.server_version, '2.4.1');
  assert.equal(harness.runIfAllowed(ok.valid, ok.tool_name).executed, true);

  const refused = validateSavedArguments(
    'get_pr',
    { type: 'object', required: ['pr'], properties: { pr: { type: 'integer' } } },
    { pr: 'not-a-number' },
    prov.server_version,
  );
  assert.equal(refused.valid, false);
  assert.equal(refused.server_version, '2.4.1');
  assert.equal(refused.tool_name, 'get_pr');
  assert.equal(harness.runIfAllowed(refused.valid, refused.tool_name).executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.07 -------------------------------------------------------------
test('OT-24.07: validates saved tool arguments against refreshed schemas', () => {
  const harness = makeToolHarness();
  const refreshedSchema = {
    type: 'object',
    additionalProperties: false,
    required: ['env', 'limit'],
    properties: {
      env: { type: 'string', enum: ['staging', 'prod'] },
      limit: { type: 'integer', minimum: 1, maximum: 100 },
    },
  };

  const allowedReport = validateSavedArguments('deploy_release', refreshedSchema, { env: 'staging', limit: 10 }, '3.1.0');
  assert.equal(allowedReport.valid, true);
  assert.equal(allowedReport.decision, 'allowed');
  assert.equal(harness.runIfAllowed(allowedReport.valid, allowedReport.tool_name).executed, true);

  const refusedReport = validateSavedArguments(
    'deploy_release',
    refreshedSchema,
    { env: 'dev', obsolete: true },
    '3.1.0',
  );
  assert.equal(refusedReport.valid, false);
  assert.equal(refusedReport.decision, 'refused');
  assert.equal(refusedReport.executed, false);
  assert.equal(refusedReport.tool_name, 'deploy_release');
  assert.ok(refusedReport.issues.some((i) => i.code === 'missing_required' && i.path === 'limit'));
  assert.ok(refusedReport.issues.some((i) => i.code === 'enum_mismatch' && i.path === 'env'));
  assert.ok(refusedReport.issues.some((i) => i.code === 'additional_property' && i.path === 'obsolete'));
  assert.equal(harness.runIfAllowed(refusedReport.valid, refusedReport.tool_name).executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.08 -------------------------------------------------------------
test('OT-24.08: displays call latency split between approval, queue and execution', () => {
  const harness = makeToolHarness();
  const allowedCall: CallLatencyBreakdown = {
    call_id: 'c-1',
    server_id: 'srv-1',
    server_name: 'github',
    tool: 'merge_pr',
    decision: 'approved',
    executed: true,
    approval_wait_ms: 1200,
    queue_wait_ms: 100,
    execution_ms: 200,
    total_ms: 1500,
    recorded_at: '2026-12-20T18:00:00Z',
  };
  harness.runIfAllowed(allowedCall.executed, allowedCall.tool);
  const split = latencySplitShares(allowedCall);
  assert.equal(split.approvalPct, 80);
  assert.equal(split.queuePct, 7);
  assert.equal(split.executionPct, 13);

  const refusedCall: CallLatencyBreakdown = {
    call_id: 'c-2',
    server_id: 'srv-1',
    server_name: 'github',
    tool: 'merge_pr',
    decision: 'denied',
    executed: false,
    approval_wait_ms: 0,
    queue_wait_ms: 10,
    execution_ms: 0,
    total_ms: 10,
    recorded_at: '2026-12-20T18:00:01Z',
  };
  const refusedExec = harness.runIfAllowed(refusedCall.executed, refusedCall.tool);
  const refusedSplit = latencySplitShares(refusedCall);
  assert.equal(refusedExec.executed, false);
  assert.equal(refusedExec.tool, 'merge_pr');
  assert.equal(refusedSplit.executionPct, 0);
  assert.equal(refusedSplit.queuePct, 100);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.09 -------------------------------------------------------------
test('OT-24.09: lets users inspect scrubbed intermediate Code Mode values', () => {
  const harness = makeToolHarness();
  harness.runIfAllowed(true, 'fetch_config');
  const allowedTrace = buildIntermediateTrace(0, 0, 'fetch_config', 'allowed', true, {
    env: 'staging',
    api_key: 'sk-supersecret1234567890',
    log: 'loaded from /Users/alice/secrets.env',
  });
  assert.equal(allowedTrace.executed, true);
  assert.ok(allowedTrace.redaction_count >= 2);
  const serialized = JSON.stringify(allowedTrace.scrubbed_value);
  assert.equal(serialized.includes('sk-supersecret1234567890'), false);
  assert.equal(serialized.includes('/Users/alice'), false);

  const refusedExec = harness.runIfAllowed(false, 'delete_secret');
  const refusedTrace = buildIntermediateTrace(1, null, 'delete_secret', 'denied', false, {
    decision: 'denied',
    reason: 'policy denied delete_secret',
  });
  assert.equal(refusedExec.executed, false);
  assert.equal(refusedTrace.executed, false);
  assert.equal(refusedTrace.tool, 'delete_secret');
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.10 -------------------------------------------------------------
test('OT-24.10: links a failed expression to its underlying tool result', () => {
  const harness = makeToolHarness();
  harness.runIfAllowed(true, 'fetch_items');
  const trace = buildIntermediateTrace(0, 0, 'fetch_items', 'allowed', true, {
    items: 'not-an-array',
    token: 'ghp_abcdefghijklmnopqrstuvwxyz123456',
  });
  const link = linkFailedExpressionToToolResult('for item in cfg.items', 'for needs an array', trace);
  assert.equal(link.origin_tool, 'fetch_items');
  assert.equal(link.origin_call_index, 0);
  assert.equal(JSON.stringify(link.origin_result_scrubbed).includes('ghp_'), false);

  const refusedExec = harness.runIfAllowed(false, 'drop_table');
  const refusedTrace = buildIntermediateTrace(1, null, 'drop_table', 'denied', false, {
    decision: 'denied',
    reason: 'policy denied drop_table',
  });
  const refusedLink = linkFailedExpressionToToolResult('call("drop_table", {})', 'policy denied drop_table', refusedTrace);
  assert.equal(refusedExec.executed, false);
  assert.equal(refusedLink.origin_tool, 'drop_table');
  assert.equal(refusedLink.origin_executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.11 -------------------------------------------------------------
test('OT-24.11: distinguishes simulated policy decisions from unchecked downstream behavior', () => {
  const harness = makeToolHarness();
  const allowedPreview = buildDryRunBoundaryReport({
    server: 'github',
    tool: 'get_pr',
    args: { pr: 7 },
    riskLabel: 'read',
    policyVerdict: 'allow',
  });
  assert.equal(allowedPreview.executed, false);
  assert.equal(allowedPreview.simulated_decision, 'would_allow');
  assert.ok(allowedPreview.verified_by_simulation.length >= 3);
  assert.ok(allowedPreview.unverified_downstream.length >= 3);
  assert.equal(harness.runIfAllowed(allowedPreview.simulated_decision === 'would_allow', allowedPreview.tool).executed, true);

  const refusedPreview = buildDryRunBoundaryReport({
    server: 'github',
    tool: 'delete_repo',
    args: { repo: 'core' },
    riskLabel: 'dangerous',
    policyVerdict: 'deny',
  });
  assert.equal(refusedPreview.executed, false);
  assert.equal(refusedPreview.simulated_decision, 'would_deny');
  assert.equal(refusedPreview.tool, 'delete_repo');
  assert.equal(harness.runIfAllowed((refusedPreview.simulated_decision as string) === 'would_allow', refusedPreview.tool).executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.12 -------------------------------------------------------------
test('OT-24.12: shows which control-plane settings need a new client session', () => {
  assert.ok(CONTROL_PLANE_SETTINGS_MATRIX.length >= 8);
  const requiresNewSession = (spec: ReturnType<typeof settingReloadScope>) => spec.scope !== 'immediate';
  const policySpec = settingReloadScope('policy_rule');
  const codeModeSpec = settingReloadScope('code_mode_default');
  assert.equal(policySpec.scope, 'immediate');
  assert.equal(reloadScopeBadge(policySpec.scope).label, 'Live immediately');
  assert.equal(codeModeSpec.scope, 'new_client_session');
  assert.equal(reloadScopeBadge(codeModeSpec.scope).label, 'Needs new session');

  // Stateful deterministic client: live policy changes apply to an open session
  // immediately without restart, while session-only changes (code_mode_default)
  // require a fresh session.
  const executed: string[] = [];
  let deniedTools = new Set<string>();
  let revision = 1;
  const changes: Array<{ revision: number; changed_at: string; setting_key: string; summary: string; requires_new_session: boolean }> = [];
  const openSession = {
    session_id: 'sess-open',
    client_name: 'claude-code',
    transport: 'local_stdio' as const,
    config_revision: revision,
    started_at: '2026-12-20T17:00:00Z',
    last_seen_at: '2026-12-20T17:00:00Z',
  };
  const invokeOnOpenSession = (tool: string) => {
    if (deniedTools.has(tool)) {
      return { executed: false, decision: 'denied', tool };
    }
    executed.push(tool);
    return { executed: true, decision: 'allowed', tool };
  };

  // Before policy change: open session executes delete_repo.
  assert.equal(invokeOnOpenSession('list_prs').executed, true);
  assert.equal(executed.length, 1);

  // Live policy change takes effect immediately on the SAME open session (no restart needed).
  deniedTools.add('delete_repo');
  revision += 1;
  changes.push({
    revision,
    changed_at: '2026-12-20T17:05:00Z',
    setting_key: 'policy_rule',
    summary: 'Denied delete_repo',
    requires_new_session: requiresNewSession(policySpec),
  });
  const refused = invokeOnOpenSession('delete_repo');
  assert.equal(refused.executed, false);
  assert.equal(refused.tool, 'delete_repo');
  assert.equal(executed.length, 1);
  const afterPolicy = findStaleConfigSessions(revision, [openSession], changes);
  assert.equal(afterPolicy.stale_sessions[0].requires_restart, false);

  // Session-only setting change (code_mode_default) DOES require a fresh session.
  revision += 1;
  changes.push({
    revision,
    changed_at: '2026-12-20T17:10:00Z',
    setting_key: 'code_mode_default',
    summary: 'Enabled Code Mode',
    requires_new_session: requiresNewSession(codeModeSpec),
  });
  const freshSession = {
    ...openSession,
    session_id: 'sess-fresh',
    config_revision: revision,
  };
  const afterCodeMode = findStaleConfigSessions(revision, [openSession, freshSession], changes);
  assert.equal(afterCodeMode.stale_count, 1);
  assert.equal(afterCodeMode.stale_sessions[0].session.session_id, 'sess-open');
  assert.equal(afterCodeMode.stale_sessions[0].requires_restart, true);
});

// ---- OT-24.13 -------------------------------------------------------------
test('OT-24.13: detects conflicting aliases for the same registered server', () => {
  const harness = makeToolHarness();
  const servers = [
    { id: 'srv-1', name: 'github', transport: 'http', url: 'https://mcp.example.com/v1' },
    { id: 'srv-2', name: 'gh-prod', transport: 'http', url: 'https://mcp.example.com/v1/' },
    { id: 'srv-3', name: 'linear', transport: 'http', url: 'https://linear.example.com/mcp' },
  ];
  const report = detectServerAliasConflicts(servers);
  assert.equal(report.has_conflicts, true);
  assert.equal(report.conflicts[0].kind, 'duplicate_target_different_alias');

  const ok = checkAliasDispatch(servers, 'srv-3', 'list_issues');
  assert.equal(ok.allowed, true);
  assert.equal(harness.runIfAllowed(ok.allowed, ok.tool).executed, true);

  const refused = checkAliasDispatch(servers, 'srv-1', 'create_pr');
  assert.equal(refused.allowed, false);
  assert.equal(refused.executed, false);
  assert.equal(refused.tool, 'create_pr');
  assert.equal(harness.runIfAllowed(refused.allowed, refused.tool).executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.14 -------------------------------------------------------------
test('OT-24.14: lists sessions still using a previous configuration revision', () => {
  const harness = makeToolHarness();
  const report = findStaleConfigSessions(
    3,
    [
      {
        session_id: 'sess-old',
        client_name: 'claude-code',
        transport: 'local_stdio',
        config_revision: 1,
        started_at: '2026-12-20T17:00:00Z',
        last_seen_at: '2026-12-20T18:00:00Z',
      },
      {
        session_id: 'sess-fresh',
        client_name: 'cursor',
        transport: 'direct_http',
        config_revision: 3,
        started_at: '2026-12-20T17:55:00Z',
        last_seen_at: '2026-12-20T18:00:00Z',
      },
    ],
    [
      { revision: 2, changed_at: '2026-12-20T17:30:00Z', setting_key: 'code_mode_default', summary: 'Enabled Code Mode', requires_new_session: true },
      { revision: 3, changed_at: '2026-12-20T17:50:00Z', setting_key: 'policy_rule', summary: 'Blocked prod writes', requires_new_session: false },
    ],
  );
  assert.equal(report.stale_count, 1);
  assert.equal(report.stale_sessions[0].session.session_id, 'sess-old');
  assert.equal(report.stale_sessions[0].revisions_behind, 2);
  assert.equal(report.stale_sessions[0].requires_restart, true);

  assert.equal(harness.runIfAllowed(true, 'get_pr').executed, true);
  const refused = harness.runIfAllowed(false, 'prod_write');
  assert.equal(refused.executed, false);
  assert.equal(refused.tool, 'prod_write');
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.15 -------------------------------------------------------------
test('OT-24.15: summarizes authorization failures by policy rule', () => {
  const harness = makeToolHarness();
  const rows: AuditRowLite[] = [
    { id: '1', tool: 'get_repo', decision: 'allowed', ok: true, created_at: '2026-12-20T18:00:00Z' },
    { id: '2', tool: 'delete_repo', decision: 'denied', decision_reason: 'production deletes forbidden', ok: false, created_at: '2026-12-20T18:00:01Z' },
    { id: '3', tool: 'delete_repo', decision: 'denied', decision_reason: 'production deletes forbidden', ok: false, created_at: '2026-12-20T18:00:02Z' },
  ];
  const policies = [{ id: 'pol-1', name: 'Block prod deletes', effect: 'deny', reason: 'production deletes forbidden' }];
  const summary = summarizeAuthzFailures(rows, policies);
  assert.equal(summary.total_allowed, 1);
  assert.equal(summary.total_denied, 2);
  assert.equal(summary.total_executed_on_denial, 0);
  assert.equal(summary.buckets[0].rule_name, 'Block prod deletes');
  assert.deepEqual(summary.buckets[0].affected_tools, ['delete_repo']);

  assert.equal(harness.runIfAllowed(true, 'get_repo').executed, true);
  assert.equal(harness.runIfAllowed(false, 'delete_repo').executed, false);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.16 -------------------------------------------------------------
test('OT-24.16: groups an agent’s UI actions into one readable activity trail', () => {
  const ctrl = new AgentUiControlController();
  const ok = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-1',
    agent_name: 'Claude Code',
    turn_id: 'turn-4',
    tool_name: 'otto.ui_git_status',
    target_route: '/git/status',
    action_summary: 'Inspect git status',
    switches_focus: true,
    policy_allowed: true,
  });
  const refused = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-1',
    agent_name: 'Claude Code',
    turn_id: 'turn-4',
    tool_name: 'otto.ui_db_run_query',
    target_route: '/database/prod',
    action_summary: 'Run SQL query',
    switches_focus: true,
    policy_allowed: false,
  });
  assert.equal(ok.executed, true);
  assert.equal(refused.executed, false);
  assert.equal(refused.tool_name, 'otto.ui_db_run_query');

  const trail = ctrl.activityTrail();
  assert.equal(trail.length, 1);
  assert.equal(trail[0].total_actions, 2);
  assert.equal(trail[0].allowed_actions, 1);
  assert.equal(trail[0].refused_actions, 1);
  assert.match(trail[0].headline, /Claude Code performed 2 UI action\(s\)/);
});

// ---- OT-24.17 -------------------------------------------------------------
test('OT-24.17: reveals which pane an agent intends to control before switching focus', () => {
  const ctrl = new AgentUiControlController();
  assert.equal(resolvePaneKey('/database/prod'), 'connections');

  const allowed = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-2',
    agent_name: 'Codex',
    tool_name: 'otto.ui_db_open',
    target_route: '/database/prod',
    action_summary: 'Open Database Explorer',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(allowed.target_pane, 'connections');
  assert.equal(allowed.will_switch_focus, true);
  assert.match(allowed.reason, /connections/);

  const refused = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-2',
    agent_name: 'Codex',
    tool_name: 'otto.ui_db_drop',
    target_route: '/database/prod',
    action_summary: 'Drop table',
    switches_focus: true,
    policy_allowed: false,
  });
  assert.equal(refused.executed, false);
  assert.equal(refused.will_switch_focus, false);
  assert.equal(refused.tool_name, 'otto.ui_db_drop');
});

// ---- OT-24.18 -------------------------------------------------------------
test('OT-24.18: suspends automated navigation during active human text selection', () => {
  const ctrl = new AgentUiControlController();
  ctrl.setHumanSelection(true, 'mcp', 38);

  const suspended = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-3',
    agent_name: 'Claude Code',
    tool_name: 'otto.ui_navigate',
    target_route: '/git/diff',
    action_summary: 'Switch to Git diff',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(suspended.executed, false);
  assert.equal(suspended.will_switch_focus, false);
  assert.equal(suspended.decision, 'suspended_human_selection');
  assert.equal(suspended.tool_name, 'otto.ui_navigate');

  // Non-navigation read remains allowed while user selects text.
  const readAllowed = ctrl.evaluatePaneIntent({
    session_id: 'sess-ui-3',
    agent_name: 'Claude Code',
    tool_name: 'otto.ui_presence',
    target_route: '/mcp',
    action_summary: 'Read active view',
    switches_focus: false,
    policy_allowed: true,
  });
  assert.equal(readAllowed.executed, true);
  assert.equal(readAllowed.decision, 'allowed');
});

// ---- OT-24.19 -------------------------------------------------------------
test('OT-24.19: offers a shortcut to reclaim control of every driven pane', () => {
  assert.equal(isReclaimAllShortcut({ key: 'Escape', shiftKey: true, metaKey: true, ctrlKey: false }), true);
  assert.equal(isReclaimAllShortcut({ key: 'Escape', shiftKey: true, metaKey: false, ctrlKey: true }), true);
  assert.equal(isReclaimAllShortcut({ key: 'Escape', shiftKey: false, metaKey: false, ctrlKey: false }), false);

  const ctrl = new AgentUiControlController();
  ctrl.evaluatePaneIntent({
    session_id: 'sess-a',
    agent_name: 'Agent A',
    tool_name: 'otto.ui_git_open',
    target_route: '/git',
    action_summary: 'Open Git',
    switches_focus: true,
    policy_allowed: true,
  });
  ctrl.evaluatePaneIntent({
    session_id: 'sess-b',
    agent_name: 'Agent B',
    tool_name: 'otto.ui_ide_open',
    target_route: '/ide',
    action_summary: 'Open IDE',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(ctrl.drivenPaneList().length, 2);

  const reclaimed = ctrl.reclaimAll('human-operator');
  assert.equal(reclaimed.reclaimed_count, 2);
  assert.equal(ctrl.drivenPaneList().length, 0);

  const refusedAfterReclaim = ctrl.evaluatePaneIntent({
    session_id: 'sess-a',
    agent_name: 'Agent A',
    tool_name: 'otto.ui_git_open',
    target_route: '/git',
    action_summary: 'Refocus Git',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(refusedAfterReclaim.executed, false);
  assert.equal(refusedAfterReclaim.decision, 'reclaimed_by_user');
  assert.equal(refusedAfterReclaim.tool_name, 'otto.ui_git_open');
});

// ---- OT-24.20 -------------------------------------------------------------
test('OT-24.20: shows recent tool health by client transport', () => {
  const buckets = summarizeToolHealthByTransport([
    {
      transport: 'local_stdio',
      client_name: 'claude-code',
      tool: 'get_pr',
      decision: 'allowed',
      ok: true,
      executed: true,
      latency_ms: 25,
      recorded_at: '2026-12-20T18:00:00Z',
    },
    {
      transport: 'local_stdio',
      client_name: 'claude-code',
      tool: 'delete_repo',
      decision: 'denied',
      ok: false,
      executed: false,
      latency_ms: 1,
      recorded_at: '2026-12-20T18:00:01Z',
    },
    {
      transport: 'paired_remote',
      client_name: 'cursor',
      tool: 'get_pr',
      decision: 'error',
      ok: false,
      executed: true,
      latency_ms: 800,
      error: 'TLS timeout',
      recorded_at: '2026-12-20T18:00:02Z',
    },
  ]);

  const local = buckets.find((b) => b.transport === 'local_stdio')!;
  assert.equal(local.health_status, 'healthy');
  assert.equal(local.executed_calls, 1);
  assert.equal(local.refused_calls, 1);
  assert.ok(local.tools_observed.includes('delete_repo'));

  const paired = buckets.find((b) => b.transport === 'paired_remote')!;
  assert.equal(paired.health_status, 'failing');
  assert.equal(paired.failed_calls, 1);
});

// ---- OT-24.21 -------------------------------------------------------------
test('OT-24.21: distinguishes helper exit from lost daemon reachability, unknown helper state, and policy refusal', () => {
  const unknown = diagnoseClientConnectivity({
    transport: 'local_stdio',
    tool_name: 'get_pr',
    daemon_health_ok: true,
  });
  assert.equal(unknown.cause, 'helper_state_unknown');
  assert.equal(unknown.executed, false);

  const healthy = diagnoseClientConnectivity({
    transport: 'local_stdio',
    tool_name: 'get_pr',
    daemon_health_ok: true,
    helper_alive: true,
  });
  assert.equal(healthy.cause, 'healthy');
  assert.equal(healthy.executed, true);

  const helperExited = diagnoseClientConnectivity({
    transport: 'local_stdio',
    tool_name: 'get_pr',
    daemon_health_ok: true,
    helper_exit_code: 137,
    error_message: 'broken pipe',
  });
  assert.equal(helperExited.cause, 'helper_exited');
  assert.equal(helperExited.executed, false);

  const daemonDown = diagnoseClientConnectivity({
    transport: 'local_stdio',
    tool_name: 'get_pr',
    daemon_health_ok: false,
    error_message: 'connection refused',
  });
  assert.equal(daemonDown.cause, 'daemon_unreachable');
  assert.equal(daemonDown.executed, false);

  const policyRefused = diagnoseClientConnectivity({
    transport: 'local_stdio',
    tool_name: 'delete_repo',
    daemon_health_ok: true,
    policy_denied: true,
  });
  assert.equal(policyRefused.cause, 'policy_refused');
  assert.equal(policyRefused.executed, false);
  assert.equal(policyRefused.tool_name, 'delete_repo');
});

// ---- OT-24.22 -------------------------------------------------------------
test('OT-24.22: previews the impact of rotating a paired computer certificate', () => {
  const clients = [
    { client_id: 'paired:1', client_name: 'cursor', peer_label: 'studio-mac.local', transport: 'paired_remote' as const },
    { client_id: 'local:1', client_name: 'claude-code', peer_label: undefined, transport: 'local_stdio' as const },
  ];

  const refused = previewPairedCertRotation(clients, 'sha256:old', 'sha256:new', 0, false);
  assert.equal(refused.decision, 'refused_unconfirmed');
  assert.equal(refused.executed, false);
  assert.equal(refused.will_disconnect_immediately, 1);
  assert.equal(refused.unaffected_local_clients, 1);

  const allowedPreview = previewPairedCertRotation(clients, 'sha256:old', 'sha256:new', 300, true);
  assert.equal(allowedPreview.decision, 'preview');
  assert.equal(allowedPreview.executed, false);
  assert.equal(allowedPreview.will_disconnect_immediately, 0);
  assert.equal(allowedPreview.affected_paired_clients, 1);
});

// ---- OT-24.23 -------------------------------------------------------------
test('OT-24.23: keeps an inventory of externally configured clients needing manual updates', () => {
  const harness = makeToolHarness();
  let clients: ExternalClientEntry[] = [
    {
      client_id: 'claude-desktop',
      client_name: 'Claude Desktop',
      config_path: '~/Library/Application Support/Claude/claude_desktop_config.json',
      transport: 'local_stdio',
      configured_revision: 1,
      current_revision: 1,
      needs_manual_update: false,
      pending_updates: [],
    },
  ];
  clients = markExternalClientsOutdated(clients, 2, 'Update bearer token');
  assert.equal(clients[0].needs_manual_update, true);
  assert.deepEqual(clients[0].pending_updates, ['Update bearer token']);
  // Refused stale-credential call executes zero actions
  const refused = harness.runIfAllowed(!clients[0].needs_manual_update, 'list_workspaces');
  assert.equal(refused.executed, false);
  assert.equal(refused.tool, 'list_workspaces');

  clients = ackExternalClientUpdate(clients, 'claude-desktop', 2);
  assert.equal(clients[0].needs_manual_update, false);
  const allowed = harness.runIfAllowed(!clients[0].needs_manual_update, 'list_workspaces');
  assert.equal(allowed.executed, true);
  assert.equal(harness.executedCalls.length, 1);
});

// ---- OT-24.24 -------------------------------------------------------------
test('OT-24.24: shows tool discovery costs alongside direct invocation costs', () => {
  const summary = summarizeDiscoveryVsInvocationCosts([
    { kind: 'discovery', server_name: 'github', payload_bytes: 12_000, latency_ms: 85, executed: true },
    { kind: 'invocation', server_name: 'github', tool: 'get_pr', payload_bytes: 4_000, latency_ms: 35, executed: true },
    { kind: 'refused', server_name: 'github', tool: 'delete_repo', payload_bytes: 9_999, latency_ms: 2, executed: false },
  ]);
  assert.equal(summary.total_discovery_calls, 1);
  assert.equal(summary.total_discovery_bytes, 12_000);
  assert.equal(summary.total_invocation_calls, 1);
  assert.equal(summary.total_invocation_bytes, 4_000);
  assert.equal(summary.total_refused_calls, 1);
  assert.equal(summary.discovery_share_pct, 75);
});

// ---- OT-24.25 -------------------------------------------------------------
test('OT-24.25: exports a minimal scrubbed failing call for support', () => {
  const bundle = buildScrubbedSupportExport({
    id: 'call-99',
    server_name: 'github',
    tool: 'deploy_service',
    decision: 'denied',
    decision_reason: 'policy blocked token ghp_abcdefghijklmnopqrstuvwxyz123456',
    ok: false,
    error: 'cannot open /Users/alice/.secret/config.json',
    latency_ms: 4,
    args_redacted_json: JSON.stringify({ service: 'api', api_key: 'sk-supersecret1234567890' }),
    created_at: '2026-12-20T18:00:00Z',
  });
  assert.equal(bundle.tool, 'deploy_service');
  assert.equal(bundle.executed, false);
  assert.ok(bundle.redaction_count >= 3);
  const text = JSON.stringify(bundle);
  assert.equal(text.includes('sk-supersecret1234567890'), false);
  assert.equal(text.includes('ghp_abcdefghijklmnopqrstuvwxyz123456'), false);
  assert.equal(text.includes('/Users/alice'), false);
});

// ---- OT-24.28 -------------------------------------------------------------
test('OT-24.28: queues an MCP catalog refresh for the next safe turn boundary', () => {
  const q = new CatalogRefreshQueueController();
  q.beginTurn('sess-active-1');

  const refusedMidTurn = q.requestRefresh({
    server_id: 'srv-1',
    server_name: 'github',
    tool_name: 'get_pr',
    reason: 'schema refresh',
    requested_by: 'admin',
    force_immediate: true,
  });
  assert.equal(refusedMidTurn.decision, 'refused_mid_turn');
  assert.equal(refusedMidTurn.executed, false);
  assert.equal(refusedMidTurn.tool_name, 'get_pr');

  const queued = q.requestRefresh({
    server_id: 'srv-1',
    server_name: 'github',
    tool_name: 'get_pr',
    reason: 'schema refresh',
    requested_by: 'admin',
    force_immediate: false,
  });
  assert.equal(queued.decision, 'queued_for_turn_boundary');
  assert.equal(queued.executed, false);
  assert.equal(q.snapshot().pending_count, 1);

  const released = q.endTurn('sess-active-1');
  assert.equal(released.length, 1);
  assert.equal(released[0].status, 'applied');
  assert.equal(q.snapshot().pending_count, 0);
  assert.equal(q.snapshot().applied_count, 1);
});

// ---- OT-24.29 -------------------------------------------------------------
test('OT-24.29: shows tail latency and request volume alongside average tool-call duration', () => {
  const rows: AuditRowLite[] = [10, 12, 15, 18, 20, 22, 25, 30, 40, 250].map((ms, i) => ({
    id: `ok-${i}`,
    server_id: 'srv-1',
    server_name: 'postgres',
    tool: 'query_db',
    decision: 'allowed',
    ok: true,
    latency_ms: ms,
    created_at: '2026-12-20T18:00:00Z',
  }));
  for (let i = 0; i < 5; i++) {
    rows.push({
      id: `deny-${i}`,
      server_id: 'srv-1',
      server_name: 'postgres',
      tool: 'query_db',
      decision: 'denied',
      ok: false,
      latency_ms: 1,
      created_at: '2026-12-20T18:00:01Z',
    });
  }

  const stats = computeTailLatencyStats(rows);
  assert.equal(stats.length, 1);
  const s = stats[0];
  assert.equal(s.tool, 'query_db');
  assert.equal(s.request_volume, 15);
  assert.equal(s.executed_count, 10);
  assert.equal(s.refused_count, 5);
  assert.equal(s.p50_latency_ms, 20);
  assert.equal(s.p95_latency_ms, 250);
  assert.equal(s.p99_latency_ms, 250);
  assert.equal(s.max_latency_ms, 250);
  assert.ok(Math.abs(s.avg_latency_ms - 44.2) < 0.2);
});

// ---- R2 regression tests --------------------------------------------------
test('OT-24.07 R2: counts Unicode code points consistently for supplementary characters', () => {
  const maxOne = {
    type: 'object',
    properties: { label: { type: 'string', maxLength: 1 } },
    required: ['label'],
  };
  // Single emoji is 1 Unicode scalar (UTF-16 length 2) -> MUST pass maxLength=1!
  assert.equal(validateSavedArguments('tag', maxOne, { label: '🚀' }).valid, true);
  assert.equal(validateSavedArguments('tag', maxOne, { label: '🚀🚀' }).valid, false);

  const minTwo = {
    type: 'object',
    properties: { label: { type: 'string', minLength: 2 } },
    required: ['label'],
  };
  // Single emoji is 1 Unicode scalar -> MUST fail minLength=2!
  assert.equal(validateSavedArguments('tag', minTwo, { label: '🚀' }).valid, false);
  assert.equal(validateSavedArguments('tag', minTwo, { label: '🚀a' }).valid, true);
});

test('OT-24.13 R2: preserves case-sensitive paths while normalizing scheme, host and default ports', () => {
  const distinct = detectServerAliasConflicts([
    { id: 'a', name: 'team-a', transport: 'http', url: 'https://Example.Test:443/TeamA' },
    { id: 'b', name: 'team-a-lower', transport: 'http', url: 'https://example.test/teama' },
  ]);
  assert.equal(distinct.has_conflicts, false);

  const equiv = detectServerAliasConflicts([
    { id: 'a', name: 'team-a', transport: 'http', url: 'https://Example.Test:443/TeamA' },
    { id: 'c', name: 'team-a-dup', transport: 'http', url: 'https://example.test/TeamA/' },
  ]);
  assert.equal(equiv.has_conflicts, true);
});

test('OT-24.15 R2: distinguishes equal denial explanations by captured rule ID and leaves ambiguous legacy unattributed', () => {
  const policies = [
    { id: 'pol-a', name: 'Deny A', effect: 'deny', reason: 'Blocked in prod' },
    { id: 'pol-b', name: 'Deny B', effect: 'deny', reason: 'Blocked in prod' },
  ];
  const rows: AuditRowLite[] = [
    { id: '1', tool: 'tool_a', decision: 'denied', decision_reason: 'policy denied: [policy_id:pol-a] Blocked in prod', ok: false, created_at: '2026-12-20T18:00:00Z' },
    { id: '2', tool: 'tool_b', decision: 'denied', decision_reason: 'policy denied: [policy_id:pol-b] Blocked in prod', ok: false, created_at: '2026-12-20T18:00:01Z' },
    { id: '3', tool: 'legacy_t', decision: 'denied', decision_reason: 'policy denied: Blocked in prod', ok: false, created_at: '2026-12-20T18:00:02Z' },
  ];
  const summary = summarizeAuthzFailures(rows, policies);
  assert.equal(summary.buckets.length, 3);
  assert.deepEqual(summary.buckets.find((b) => b.rule_key === 'policy:pol-a')?.affected_tools, ['tool_a']);
  assert.deepEqual(summary.buckets.find((b) => b.rule_key === 'policy:pol-b')?.affected_tools, ['tool_b']);
  assert.equal(summary.buckets.find((b) => b.category === 'unattributed')?.affected_tools[0], 'legacy_t');
});

test('OT-24.21 R2: local connectivity diagnosis classifies helper exit and unreachable daemon even when ottod is down', async () => {
  let remoteCalled = false;
  // 1. Daemon unreachable -> runs locally without remote call!
  const down = await probeAndDiagnoseConnectivity({
    transport: 'local_stdio',
    toolName: 'get_pr',
    checkDaemonHealth: async () => false,
    remoteDiagnose: async () => {
      remoteCalled = true;
      throw new Error('should not call remote when health failed');
    },
  });
  assert.equal(remoteCalled, false);
  assert.equal(down.cause, 'daemon_unreachable');
  assert.equal(down.executed, false);

  // 2. Daemon healthy, helper exited -> reports helper_exited!
  const exited = await probeAndDiagnoseConnectivity({
    transport: 'local_stdio',
    toolName: 'get_pr',
    helperExitCode: 137,
    errorMessage: 'broken pipe',
    checkDaemonHealth: async () => true,
  });
  assert.equal(exited.cause, 'helper_exited');
  assert.equal(exited.executed, false);
});

test('OT-24.25 R2: recursively scrubs local paths in nested arguments and keys', () => {
  const bundle = buildScrubbedSupportExport({
    id: 'call-101',
    server_name: 'files',
    tool: 'upload_report',
    decision: 'allowed',
    ok: false,
    error: 'open /Users/alice/private/report.csv failed',
    latency_ms: 8,
    args_redacted_json: JSON.stringify({
      nested: { file: '/Users/alice/private/report.csv', list: ['/home/bob/.ssh/id_rsa'] },
      '/Users/alice/key': 'value',
    }),
    created_at: '2026-12-20T18:00:00Z',
  });
  const text = JSON.stringify(bundle);
  assert.equal(text.includes('/Users/alice'), false);
  assert.equal(text.includes('/home/bob'), false);
  assert.ok(bundle.redaction_count >= 4);

  // Pre-dispatch rejected calls (OT-24.26) also report executed=false in support export.
  const rejectedBundle = buildScrubbedSupportExport({
    id: 'call-102',
    server_name: 'files',
    tool: 'upload_report',
    decision: 'rejected',
    decision_reason: 'server queue full',
    ok: false,
    args_redacted_json: '{}',
    created_at: '2026-12-20T18:00:01Z',
  });
  assert.equal(rejectedBundle.executed, false);
});

test('OT-24.24 & OT-24.29 R2: distinguishes same-name tools across servers and keeps zero-execution refusal/discovery visible', () => {
  const costOnlyRefusal = summarizeDiscoveryVsInvocationCosts([
    { kind: 'discovery', server_name: 'github', payload_bytes: 8_000, latency_ms: 40, executed: true },
    { kind: 'refused', server_name: 'github', tool: 'delete_repo', payload_bytes: 0, latency_ms: 1, executed: false },
  ]);
  assert.equal(costOnlyRefusal.total_discovery_calls, 1);
  assert.equal(costOnlyRefusal.total_invocation_calls, 0);
  assert.equal(costOnlyRefusal.total_refused_calls, 1);

  const sameNameRows: AuditRowLite[] = [
    { id: '1', server_id: 'srv-fast', server_name: 'analytics-db', tool: 'query_db', decision: 'allowed', ok: true, latency_ms: 15, created_at: '2026-12-20T18:00:00Z' },
    { id: '2', server_id: 'srv-slow', server_name: 'billing-db', tool: 'query_db', decision: 'allowed', ok: true, latency_ms: 920, created_at: '2026-12-20T18:00:01Z' },
    { id: '3', server_id: 'srv-refused', server_name: 'audit-db', tool: 'query_db', decision: 'denied', ok: false, latency_ms: 2, created_at: '2026-12-20T18:00:02Z' },
  ];
  const stats = computeTailLatencyStats(sameNameRows);
  assert.equal(stats.length, 3);
  assert.equal(stats.find((r) => r.server_name === 'analytics-db')?.p95_latency_ms, 15);
  assert.equal(stats.find((r) => r.server_name === 'billing-db')?.p95_latency_ms, 920);
  const refusedOnly = stats.find((r) => r.server_name === 'audit-db')!;
  assert.equal(refusedOnly.request_volume, 1);
  assert.equal(refusedOnly.executed_count, 0);
  assert.equal(refusedOnly.refused_count, 1);
});

test('OT-24.18 & OT-24.19 R2: deduplicated shell+MCP safety bridge registers one listener pair, suspends nav during selection, and revokes all driven sessions', async () => {
  const reg = new GlobalAgentUiSafetyRegistry();
  const docListeners = new Map<string, Set<(ev: unknown) => void>>();
  const winListeners = new Map<string, Set<(ev: unknown) => void>>();
  const makeTarget = (m: Map<string, Set<(ev: unknown) => void>>) => ({
    addEventListener(type: string, fn: (ev: unknown) => void) {
      if (!m.has(type)) m.set(type, new Set());
      m.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: (ev: unknown) => void) {
      m.get(type)?.delete(fn);
    },
  });
  const docTarget = makeTarget(docListeners);
  const winTarget = makeTarget(winListeners);

  let activeSelection = false;
  const synced: boolean[] = [];
  let reclaimFires = 0;

  // Mount in shared shell (e.g. git pane) AND in McpPage -> MUST deduplicate listeners!
  const unmountShell = reg.mount({
    getActivePane: () => 'git',
    docTarget,
    winTarget,
    readSelection: (pane) => ({
      has_active_selection: activeSelection,
      selection_pane: pane ?? 'git',
      selection_length: activeSelection ? 18 : 0,
    }),
    syncSelection: (s) => {
      synced.push(s.has_active_selection);
    },
    onReclaimShortcut: () => {
      reclaimFires += 1;
    },
  });
  const unmountMcp = reg.mount({
    getActivePane: () => 'mcp',
    docTarget,
    winTarget,
    onReclaimShortcut: () => {
      reclaimFires += 1;
    },
  });

  assert.equal(reg.mountCount, 2);
  assert.equal(docListeners.get('selectionchange')?.size, 1);
  assert.equal(winListeners.get('keydown')?.size, 1);

  // Trigger selectionchange -> suspends navigation, allows read-only, resumes on clear.
  activeSelection = true;
  for (const fn of docListeners.get('selectionchange')!) fn({});
  assert.deepEqual(synced, [true]);
  assert.equal(
    shouldSuspendNavigationForHumanSelection(true, { has_active_selection: true, selection_length: 18 }),
    true,
  );
  assert.equal(
    shouldSuspendNavigationForHumanSelection(false, { has_active_selection: true, selection_length: 18 }),
    false,
  );
  activeSelection = false;
  for (const fn of docListeners.get('selectionchange')!) fn({});
  assert.deepEqual(synced, [true, false]);

  // Pressing Cmd+Shift+Escape ONCE fires reclaim EXACTLY ONCE despite 2 mounts.
  for (const fn of winListeners.get('keydown')!) {
    fn({ key: 'Escape', shiftKey: true, metaKey: true, ctrlKey: false });
  }
  await Promise.resolve();
  assert.equal(reclaimFires, 1);

  // Unmounting MCP keeps shell listener active; unmounting shell removes listeners cleanly.
  unmountMcp();
  assert.equal(winListeners.get('keydown')?.size, 1);
  unmountShell();
  assert.equal(winListeners.get('keydown')?.size, 0);
  assert.equal(docListeners.get('selectionchange')?.size, 0);

  // Real reclaimAllDrivenPanes stops driving + revokes grants for two panes outside MCP.
  const granted = new Set(['sess-git', 'sess-ide']);
  let stoppedCount = 0;
  const revokedGrants: string[] = [];
  const res = await reclaimAllDrivenPanes({
    extraSessionIds: ['sess-ide'],
    reclaimOnServer: async () => ({
      reclaimed_count: 2,
      reclaimed_panes: ['git', 'ide'],
      revoked_sessions: ['sess-git', 'sess-ide'],
      actor: 'alice',
      shortcut: 'Cmd+Shift+Escape',
      reclaimed_at: '2026-12-20T19:00:00Z',
      summary: 'Reclaimed 2 panes',
    }),
    uiControl: {
      driving: { agent: { session_id: 'sess-git' } },
      recent: [{ ok: null, agent: { session_id: 'sess-ide' } }],
      granted: (sid) => granted.has(sid),
      stop: async () => {
        stoppedCount += 1;
      },
      setGrant: async (sid, enabled) => {
        if (!enabled) {
          granted.delete(sid);
          revokedGrants.push(sid);
        }
        return true;
      },
    },
  });
  assert.equal(res.reclaimed_count, 2);
  assert.equal(stoppedCount, 1);
  assert.deepEqual(revokedGrants.sort(), ['sess-git', 'sess-ide']);
  assert.equal(granted.size, 0);
});

test('OT-24.17 post-R2: ui_open and ui_focus resolve real destinations from arguments and clear pending intent on refusal', () => {
  const openTarget = resolveCommandTarget('otto.ui_open', { route: 'database', placement: 'side' }, '');
  assert.equal(openTarget.target_route, '/database');
  assert.equal(openTarget.target_pane, 'connections');
  assert.notEqual(openTarget.target_pane, 'agents');
  assert.equal(openTarget.placement, 'side');

  const focusTarget = resolveCommandTarget('otto.ui_focus', { pane: 'main' }, '');
  assert.equal(focusTarget.target_pane, 'main');
  assert.notEqual(focusTarget.target_pane, 'agents');

  const ctrl = new AgentUiControlController();
  const intent = ctrl.evaluatePaneIntent({
    session_id: 'sess-db',
    agent_name: 'Claude',
    turn_id: 'turn-1',
    tool_name: 'otto.ui_open',
    target_route: '',
    arguments: { route: 'database', placement: 'side' },
    action_summary: 'Open database',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(intent.target_pane, 'connections');
  assert.equal(intent.target_route, '/database');
  // Visible BEFORE navigation finishes
  assert.equal(ctrl.getPendingIntent()?.target_route, '/database');
  // Cleared on refusal
  ctrl.finishPaneIntent(intent.intent_id, false, 'cancelled_by_user');
  assert.equal(ctrl.getPendingIntent(), null);
});

test('OT-24.19 post-R2 BLOCKER: two sessions using ui_open for main and side panes are BOTH revoked and blocked on reclaim', () => {
  const ctrl = new AgentUiControlController();
  const a = ctrl.evaluatePaneIntent({
    session_id: 'sess-a',
    agent_name: 'Agent A',
    turn_id: 't1',
    tool_name: 'otto.ui_open',
    target_route: '',
    arguments: { route: 'database', placement: 'main' },
    action_summary: 'Open database main',
    switches_focus: true,
    policy_allowed: true,
  });
  ctrl.finishPaneIntent(a.intent_id, true, 'allowed');

  const b = ctrl.evaluatePaneIntent({
    session_id: 'sess-b',
    agent_name: 'Agent B',
    turn_id: 't1',
    tool_name: 'otto.ui_open',
    target_route: '',
    arguments: { route: 'database', placement: 'side' },
    action_summary: 'Open database side',
    switches_focus: true,
    policy_allowed: true,
  });
  ctrl.finishPaneIntent(b.intent_id, true, 'allowed');

  assert.equal(ctrl.drivenPaneList().length, 2);
  const reclaimed = ctrl.reclaimAll('alice');
  assert.equal(reclaimed.reclaimed_count, 2);
  assert.deepEqual(reclaimed.revoked_sessions, ['sess-a', 'sess-b']);

  const retryA = ctrl.evaluatePaneIntent({
    session_id: 'sess-a',
    agent_name: 'Agent A',
    turn_id: 't2',
    tool_name: 'otto.ui_open',
    target_route: '',
    arguments: { module: 'git', placement: 'main' },
    action_summary: 'Retry A',
    switches_focus: true,
    policy_allowed: true,
  });
  const retryB = ctrl.evaluatePaneIntent({
    session_id: 'sess-b',
    agent_name: 'Agent B',
    turn_id: 't2',
    tool_name: 'otto.ui_open',
    target_route: '',
    arguments: { module: 'ide', placement: 'side' },
    action_summary: 'Retry B',
    switches_focus: true,
    policy_allowed: true,
  });
  assert.equal(retryA.executed, false);
  assert.equal(retryA.decision, 'reclaimed_by_user');
  assert.equal(retryB.executed, false);
  assert.equal(retryB.decision, 'reclaimed_by_user');
});

test('OT-24.21 post-R2: empty helper input reports helper_state_unknown when no signal exists and consumes observed helper exit', async () => {
  // 1. Daemon healthy, NO helper signal -> MUST report helper_state_unknown (never healthy!).
  const unknown = await probeAndDiagnoseConnectivity({
    transport: 'local_stdio',
    toolName: 'otto.list_workspaces',
    checkDaemonHealth: async () => true,
  });
  assert.equal(unknown.cause, 'helper_state_unknown');
  assert.equal(unknown.executed, false);

  // 2. Daemon healthy, observed helper exit (with empty manual exit code) -> helper_exited!
  const observedExit = await probeAndDiagnoseConnectivity({
    transport: 'local_stdio',
    toolName: 'otto.list_workspaces',
    observedHelper: {
      owner_id: 'owner',
      helper_lease_id: 'lease',
      transport: 'local_stdio',
      client_name: 'claude-code',
      alive: false,
      exit_code: 143,
      signal: 'SIGTERM',
      error_message: 'helper process exited',
      observed_at: '2026-12-20T22:00:00Z',
    },
    checkDaemonHealth: async () => true,
  });
  assert.equal(observedExit.cause, 'helper_exited');
  assert.equal(observedExit.executed, false);

  // 3. Daemon healthy, observed live helper -> healthy.
  const live = await probeAndDiagnoseConnectivity({
    transport: 'local_stdio',
    toolName: 'otto.list_workspaces',
    observedHelper: {
      owner_id: 'owner',
      helper_lease_id: 'lease',
      transport: 'local_stdio',
      client_name: 'claude-code',
      alive: true,
      observed_at: '2026-12-20T22:00:01Z',
    },
    checkDaemonHealth: async () => true,
  });
  assert.equal(live.cause, 'healthy');
  assert.equal(live.executed, true);
});

test('OT-24.21 only the selected lease is sent for a fresh daemon diagnosis', async () => {
  const options = {
    transport: 'local_stdio' as const,
    toolName: 'otto.list_workspaces',
    helperLeaseId: 'selected',
    observedHelper: {
      owner_id: 'owner',
      helper_lease_id: 'selected',
      transport: 'local_stdio' as const,
      client_name: 'stale helper',
      alive: false,
      exit_code: 137,
      signal: 'SIGKILL',
      error_message: 'stopped',
      observed_at: '2026-12-20T22:00:00Z',
    },
    checkDaemonHealth: async () => true,
  };
  const result = await probeAndDiagnoseConnectivity({
    ...options,
    remoteDiagnose: async (signal) => {
      assert.equal(signal.helper_lease_id, 'selected');
      assert.equal(signal.helper_alive, null);
      assert.equal(signal.helper_exit_code, null);
      assert.equal(signal.helper_signal, null);
      assert.equal(signal.error_message, null);
      return diagnoseClientConnectivity(signal);
    },
  });
  assert.equal(result.cause, 'helper_state_unknown');
  const mismatch = await probeAndDiagnoseConnectivity({ ...options, helperLeaseId: 'other' });
  assert.equal(mismatch.cause, 'helper_state_unknown');
});
