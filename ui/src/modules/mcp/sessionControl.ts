// Control-plane session reload semantics, stale configuration revision listing,
// per-transport tool health, helper-exit vs daemon-reachability diagnosis,
// paired certificate rotation impact preview, and external client inventory.
// Covers: OT-24.12, OT-24.14, OT-24.20, OT-24.21, OT-24.22, OT-24.23.

import type { BadgeTone } from '../../lib/status';
import type {
  McpClientTransport,
  McpClientVerificationRecord,
  McpSettingReloadScope as SettingReloadScope,
  McpControlPlaneSettingSpec as ControlPlaneSettingSpec,
  McpConfigRevisionChange as ConfigRevisionChange,
  McpActiveSessionRecord as ActiveMcpSessionRecord,
  McpStaleSessionEntry as StaleSessionEntry,
  McpStaleSessionReport as StaleSessionReport,
  McpTransportHealthBucket as TransportHealthBucket,
  McpObservedHelperStatus as ObservedHelperStatus,
  McpConnectivitySignal as ConnectivitySignal,
  McpConnectivityDiagnosis as ConnectivityDiagnosis,
  McpPairedCertClientImpact as PairedCertClientImpact,
  McpCertRotationImpactPreview as CertRotationImpactPreview,
  McpExternalClientEntry as ExternalClientEntry,
} from '../../lib/api/types/mcp-operations';

export type {
  SettingReloadScope,
  ControlPlaneSettingSpec,
  ConfigRevisionChange,
  ActiveMcpSessionRecord,
  StaleSessionEntry,
  StaleSessionReport,
  TransportHealthBucket,
  ObservedHelperStatus,
  ConnectivitySignal,
  ConnectivityDiagnosis,
  PairedCertClientImpact,
  CertRotationImpactPreview,
  ExternalClientEntry,
};
export type {
  McpConnectivityCause as ConnectivityCause,
  McpExternalClientInventoryResp as ExternalClientInventoryResp,
} from '../../lib/api/types/mcp-operations';

// ---- OT-24.12: Control-plane settings reload scope ------------------------

export const CONTROL_PLANE_SETTINGS_MATRIX: ControlPlaneSettingSpec[] = [
  {
    key: 'policy_rule',
    label: 'Policy-as-code rules',
    scope: 'immediate',
    summary: 'Evaluated live on every governed call; refusals take effect immediately with zero tool execution.',
    affects_policy_enforcement: true,
  },
  {
    key: 'workspace_allowlist',
    label: 'Workspace allowlist',
    scope: 'immediate',
    summary: 'Checked live at the governance boundary for every open and new session.',
    affects_policy_enforcement: true,
  },
  {
    key: 'tool_enabled',
    label: 'Per-tool enable / require approval',
    scope: 'immediate',
    summary: 'Disabling a tool or requiring approval takes effect immediately on the next call.',
    affects_policy_enforcement: true,
  },
  {
    key: 'require_approval_dangerous',
    label: 'Require approval for dangerous tools',
    scope: 'immediate',
    summary: 'Applies immediately across all connected clients and sessions.',
    affects_policy_enforcement: true,
  },
  {
    key: 'session_attach',
    label: 'Attach Otto MCP to agent sessions',
    scope: 'new_client_session',
    summary: 'Only sessions started after this change receive the updated MCP launch config.',
    affects_policy_enforcement: false,
  },
  {
    key: 'code_mode_default',
    label: 'Code Mode vs Classic tool surface',
    scope: 'new_client_session',
    summary: 'Changes the advertised MCP tool list shape; existing clients keep their current tool list until a new session starts.',
    affects_policy_enforcement: false,
  },
  {
    key: 'server_run_mode',
    label: 'Server run mode (native vs governed)',
    scope: 'new_client_session',
    summary: 'Rewrites .mcp.json / gateway routing for sessions launched from now on.',
    affects_policy_enforcement: true,
  },
  {
    key: 'server_env_or_command',
    label: 'Stdio server command / env',
    scope: 'new_client_session',
    summary: 'New managed spawns pick up changes immediately; native agent sessions need a restart.',
    affects_policy_enforcement: false,
  },
  {
    key: 'paired_tls_certificate',
    label: 'Paired computer TLS certificate',
    scope: 'daemon_restart',
    summary: 'Requires paired remote Macs to update the pinned fingerprint and reconnect.',
    affects_policy_enforcement: true,
  },
];

export function settingReloadScope(key: string): ControlPlaneSettingSpec {
  return (
    CONTROL_PLANE_SETTINGS_MATRIX.find((s) => s.key === key) ?? {
      key,
      label: key,
      scope: 'new_client_session',
      summary: 'Start a new client session to be certain changes are active.',
      affects_policy_enforcement: false,
    }
  );
}

export function reloadScopeBadge(scope: SettingReloadScope): { tone: BadgeTone; label: string } {
  switch (scope) {
    case 'immediate':
      return { tone: 'ok', label: 'Live immediately' };
    case 'new_client_session':
      return { tone: 'warn', label: 'Needs new session' };
    case 'daemon_restart':
      return { tone: 'bad', label: 'Needs reconnect / restart' };
  }
}

// ---- OT-24.14: Sessions still using a previous config revision ------------

export function findStaleConfigSessions(
  currentRevision: number,
  sessions: ActiveMcpSessionRecord[],
  changes: ConfigRevisionChange[],
): StaleSessionReport {
  const stale: StaleSessionEntry[] = [];
  for (const session of sessions) {
    if (session.config_revision < currentRevision) {
      const missed = changes.filter((c) => c.revision > session.config_revision);
      stale.push({
        session,
        revisions_behind: currentRevision - session.config_revision,
        missed_changes: missed,
        requires_restart: missed.some((c) => c.requires_new_session),
      });
    }
  }
  stale.sort(
    (a, b) =>
      b.revisions_behind - a.revisions_behind || a.session.session_id.localeCompare(b.session.session_id),
  );
  return {
    current_revision: currentRevision,
    active_sessions_total: sessions.length,
    stale_count: stale.length,
    stale_sessions: stale,
  };
}

// ---- OT-24.20: Recent tool health by client transport ---------------------

export interface TransportToolSample {
  transport: McpClientTransport;
  client_name: string;
  tool: string;
  decision: string;
  ok: boolean;
  executed: boolean;
  latency_ms: number;
  error?: string | null;
  recorded_at: string;
}

export function summarizeToolHealthByTransport(
  samples: TransportToolSample[],
): TransportHealthBucket[] {
  const transports: McpClientTransport[] = ['local_stdio', 'direct_http', 'paired_remote'];
  return transports.map((transport) => {
    let total = 0;
    let executed = 0;
    let succeeded = 0;
    let failed = 0;
    let refused = 0;
    const latencies: number[] = [];
    const tools = new Set<string>();
    const recentErrors: string[] = [];

    for (const s of samples) {
      if (s.transport !== transport) continue;
      total += 1;
      tools.add(s.tool);
      if (s.decision === 'denied' || !s.executed) {
        refused += 1;
        continue;
      }
      executed += 1;
      latencies.push(s.latency_ms);
      if (s.ok) {
        succeeded += 1;
      } else {
        failed += 1;
        if (s.error && recentErrors.length < 5) recentErrors.push(`${s.tool}: ${s.error}`);
      }
    }
    latencies.sort((a, b) => a - b);
    const p95 =
      latencies.length === 0
        ? 0
        : latencies[Math.min(latencies.length - 1, Math.max(0, Math.ceil(0.95 * latencies.length) - 1))];
    const rate = executed === 0 ? 100 : Math.round((succeeded / executed) * 1000) / 10;
    const healthStatus =
      executed === 0 ? 'idle' : rate >= 95 ? 'healthy' : rate >= 70 ? 'degraded' : 'failing';
    return {
      transport,
      total_calls: total,
      executed_calls: executed,
      succeeded_calls: succeeded,
      failed_calls: failed,
      refused_calls: refused,
      success_rate_pct: rate,
      p95_latency_ms: p95,
      health_status: healthStatus,
      tools_observed: [...tools].sort(),
      recent_errors: recentErrors,
    };
  });
}

export function transportHealthBadge(
  status: TransportHealthBucket['health_status'],
): { tone: BadgeTone; label: string } {
  switch (status) {
    case 'healthy':
      return { tone: 'ok', label: 'Healthy' };
    case 'degraded':
      return { tone: 'warn', label: 'Degraded' };
    case 'failing':
      return { tone: 'bad', label: 'Failing' };
    case 'idle':
      return { tone: 'neutral', label: 'Idle' };
  }
}

// ---- OT-24.21: Distinguish helper exit from lost daemon reachability ------

export function diagnoseClientConnectivity(sig: ConnectivitySignal): ConnectivityDiagnosis {
  if (sig.policy_denied) {
    return {
      cause: 'policy_refused',
      tool_name: sig.tool_name,
      executed: false,
      title: `Policy refused '${sig.tool_name}'`,
      explanation: sig.error_message ?? 'Otto reachable; governance policy refused this tool call.',
      next_steps: [
        'No tool action was executed. Check MCP Policies / Approvals for this tool.',
        'Do not restart the client bridge — both helper and daemon are healthy.',
      ],
    };
  }
  const errLower = (sig.error_message ?? '').toLowerCase();
  const pipeExit =
    sig.helper_alive === false ||
    sig.helper_exit_code != null ||
    Boolean(sig.helper_signal) ||
    errLower.includes('broken pipe') ||
    errLower.includes('eof') ||
    errLower.includes('process exited') ||
    errLower.includes('closed stdin');

  if (!sig.daemon_health_ok) {
    return {
      cause: 'daemon_unreachable',
      tool_name: sig.tool_name,
      executed: false,
      title: 'Lost daemon reachability',
      explanation: `Otto daemon health check failed while attempting '${sig.tool_name}'. The client cannot reach ottod.`,
      next_steps: [
        'Check that Otto is awake and ottod is running on the host Mac.',
        'For paired Macs, verify LAN/Tailscale reachability and Settings → Remote computers.',
      ],
    };
  }
  if (sig.transport !== 'direct_http') {
    if (pipeExit) {
      const detail =
        sig.helper_exit_code != null
          ? `exit code ${sig.helper_exit_code}`
          : sig.helper_signal
            ? `signal ${sig.helper_signal}`
            : 'closed stdio pipe';
      return {
        cause: 'helper_exited',
        tool_name: sig.tool_name,
        executed: false,
        title: `MCP helper process exited (${detail})`,
        explanation: `Otto daemon is healthy and reachable, but the stdio bridge helper exited (${detail}) before '${sig.tool_name}' could complete.`,
        next_steps: [
          'Reconnect ONLY the affected client session (other clients remain unaffected).',
          'In Claude Code run /mcp → Reconnect; in Codex CLI run codex resume.',
        ],
      };
    }
    if (sig.helper_alive !== true) {
      return {
        cause: 'helper_state_unknown',
        tool_name: sig.tool_name,
        executed: false,
        title: 'Daemon reachable; helper status unknown',
        explanation: `Otto daemon responded healthy, but no live helper probe or exit signal was observed for the ${sig.transport} bridge while checking '${sig.tool_name}'.`,
        next_steps: [
          'Run a client verification probe or harmless read from the affected client to confirm the stdio helper is alive.',
          'If the helper exited, reconnect ONLY that client (/mcp → Reconnect or codex resume) without restarting ottod.',
        ],
      };
    }
  }
  return {
    cause: 'healthy',
    tool_name: sig.tool_name,
    executed: true,
    title: 'Daemon and client transport healthy',
    explanation: `Both Otto daemon and client transport responded cleanly for '${sig.tool_name}'.`,
    next_steps: [],
  };
}

/**
 * Collect live daemon reachability + observed helper/transport signals and run
 * diagnosis locally even when the Otto daemon itself is unreachable (OT-24.21).
 */
export async function probeAndDiagnoseConnectivity(opts: {
  transport: McpClientTransport;
  toolName: string;
  helperLeaseId?: string | null;
  helperAlive?: boolean | null;
  helperExitCode?: number | null;
  helperSignal?: string | null;
  errorMessage?: string | null;
  observedHelper?: ObservedHelperStatus | null;
  policyDenied?: boolean;
  checkDaemonHealth: () => Promise<boolean>;
  remoteDiagnose?: (sig: ConnectivitySignal) => Promise<ConnectivityDiagnosis>;
}): Promise<ConnectivityDiagnosis> {
  let daemonHealthOk = false;
  try {
    daemonHealthOk = await opts.checkDaemonHealth();
  } catch {
    daemonHealthOk = false;
  }
  const hasManual =
    opts.helperAlive != null ||
    opts.helperExitCode != null ||
    Boolean(opts.helperSignal) ||
    Boolean(opts.errorMessage && opts.errorMessage.trim());
  // A cached observation is never a manual override. Let the daemon verify
  // the current owner, transport and lease expiry at the time of diagnosis.
  const cached = opts.observedHelper;
  const obs =
    !hasManual && !opts.remoteDiagnose && cached?.transport === opts.transport &&
    (opts.helperLeaseId == null || cached.helper_lease_id === opts.helperLeaseId)
      ? cached
      : null;
  const signal: ConnectivitySignal = {
    transport: opts.transport,
    tool_name: opts.toolName,
    daemon_health_ok: daemonHealthOk,
    helper_lease_id: opts.helperLeaseId ?? null,
    helper_alive: opts.helperAlive ?? (obs ? obs.alive : null),
    helper_exit_code: opts.helperExitCode ?? (obs && !obs.alive ? obs.exit_code ?? null : null),
    helper_signal: opts.helperSignal ?? (obs && !obs.alive ? obs.signal ?? null : null),
    error_message: opts.errorMessage ?? (obs && !obs.alive ? obs.error_message ?? null : null),
    policy_denied: opts.policyDenied ?? false,
  };
  if (daemonHealthOk && opts.remoteDiagnose) {
    try {
      return await opts.remoteDiagnose(signal);
    } catch {
      // Fall back to local deterministic classification if daemon became unreachable mid-check.
      return diagnoseClientConnectivity({ ...signal, daemon_health_ok: false });
    }
  }
  return diagnoseClientConnectivity(signal);
}

// ---- OT-24.22: Preview paired computer certificate rotation impact --------

export function previewPairedCertRotation(
  clients: Pick<McpClientVerificationRecord, 'client_id' | 'client_name' | 'peer_label' | 'transport'>[],
  currentFingerprint: string,
  nextFingerprint: string,
  graceWindowSecs: number,
  confirmed = false,
): CertRotationImpactPreview {
  const impacts: PairedCertClientImpact[] = [];
  let affected = 0;
  let unaffected = 0;
  let immediateDisconnect = 0;

  for (const c of clients) {
    if (c.transport === 'paired_remote') {
      affected += 1;
      const peer = c.peer_label ?? c.client_name;
      if (graceWindowSecs <= 0) {
        immediateDisconnect += 1;
        impacts.push({
          client_id: c.client_id,
          client_name: c.client_name,
          peer_label: peer,
          transport: c.transport,
          impact: 'will_disconnect',
          active_sessions: 1,
          action_required: `Immediately disconnects ${peer} until its pinned fingerprint is updated to ${nextFingerprint}.`,
        });
      } else {
        impacts.push({
          client_id: c.client_id,
          client_name: c.client_name,
          peer_label: peer,
          transport: c.transport,
          impact: 'grace_overlap',
          active_sessions: 1,
          action_required: `Stays connected for ${graceWindowSecs}s grace window; update Settings → Remote computers on ${peer}.`,
        });
      }
    } else {
      unaffected += 1;
      impacts.push({
        client_id: c.client_id,
        client_name: c.client_name,
        peer_label: c.peer_label ?? 'local',
        transport: c.transport,
        impact: 'unaffected_local',
        active_sessions: 1,
        action_required: 'Local or non-paired client — no certificate update needed.',
      });
    }
  }

  const refused = !confirmed && immediateDisconnect > 0;
  return {
    executed: false,
    decision: refused ? 'refused_unconfirmed' : 'preview',
    current_fingerprint: currentFingerprint,
    next_fingerprint: nextFingerprint,
    grace_window_secs: graceWindowSecs,
    affected_paired_clients: affected,
    unaffected_local_clients: unaffected,
    will_disconnect_immediately: immediateDisconnect,
    clients: impacts,
    summary: refused
      ? `Refused unconfirmed certificate rotation: ${immediateDisconnect} paired client(s) would disconnect immediately with 0s grace window.`
      : affected === 0
        ? 'No paired remote clients are currently affected by this certificate rotation.'
        : `${affected} paired client(s) affected (${immediateDisconnect} immediate disconnect, ${affected - immediateDisconnect} grace overlap); ${unaffected} local client(s) unaffected.`,
  };
}

// ---- OT-24.23: Inventory of externally configured clients -----------------

export function markExternalClientsOutdated(
  clients: ExternalClientEntry[],
  nextRevision: number,
  changeSummary: string,
): ExternalClientEntry[] {
  return clients.map((c) => ({
    ...c,
    current_revision: nextRevision,
    needs_manual_update: true,
    pending_updates: c.pending_updates.includes(changeSummary)
      ? c.pending_updates
      : [...c.pending_updates, changeSummary],
  }));
}

export function ackExternalClientUpdate(
  clients: ExternalClientEntry[],
  clientId: string,
  currentRevision: number,
): ExternalClientEntry[] {
  const now = new Date().toISOString();
  return clients.map((c) =>
    c.client_id === clientId
      ? {
          ...c,
          configured_revision: currentRevision,
          current_revision: currentRevision,
          needs_manual_update: false,
          pending_updates: [],
          last_confirmed_at: now,
        }
      : c,
  );
}
