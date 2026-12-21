// Language-server restart explanation (OT-16.23) and remote filesystem latency
// vs analysis delay split (OT-16.24). Re-exported from `ideDiagnosticsAndNav.ts`.

// ── OT-16.23: Explain why a language server restarted ──────────────────────

export type LspRestartCause =
  | 'crash_exit_code'
  | 'oom_killed'
  | 'signal_terminated'
  | 'config_changed'
  | 'manifest_changed'
  | 'root_changed'
  | 'watchdog_timeout'
  | 'daemon_shutdown'
  | 'transport_drop'
  | 'manual_restart'
  | 'unknown';

export type LspLinkPhase = 'restarted' | 'reconnecting' | 'lost';

export interface LspRestartEventInput {
  lang: string;
  serverName: string;
  rootPath: string;
  timestampMs?: number;
  exitCode?: number | null;
  signal?: string | null;
  stderrSnippet?: string | null;
  triggerFile?: string | null;
  explicitCause?: LspRestartCause | null;
  /** Distinguishes live transport retry attempts from confirmed server restarts (OT-16.23). */
  phase?: LspLinkPhase;
}

export interface LspRestartExplanation {
  id: string;
  lang: string;
  serverName: string;
  rootPath: string;
  timestampMs: number;
  cause: LspRestartCause;
  phase: LspLinkPhase;
  retryCount: number;
  title: string;
  detail: string;
  evidence: string | null;
  recoveryHint: string;
  crashLoopDetected: boolean;
  restartsInWindow: number;
}

export function classifyLspRestartReason(input: LspRestartEventInput): {
  cause: LspRestartCause;
  title: string;
  detail: string;
  recoveryHint: string;
} {
  if (input.explicitCause) {
    switch (input.explicitCause) {
      case 'manual_restart':
        return {
          cause: 'manual_restart',
          title: `${input.serverName} restarted on request`,
          detail: `Triggered manually for ${input.rootPath}.`,
          recoveryHint: 'No action needed; open editors reattach automatically.',
        };
      case 'config_changed':
        return {
          cause: 'config_changed',
          title: `${input.serverName} restarted after configuration change`,
          detail: input.triggerFile
            ? `Configuration updated in ${input.triggerFile}.`
            : 'Workspace or language-server settings changed.',
          recoveryHint: 'Wait for indexing to finish; unsaved editor buffers remain intact.',
        };
      case 'manifest_changed':
        return {
          cause: 'manifest_changed',
          title: `${input.serverName} reloaded project manifest`,
          detail: input.triggerFile
            ? `Manifest change detected in ${input.triggerFile}.`
            : 'Dependencies or build manifest changed.',
          recoveryHint: 'Diagnostics will refresh once dependency metadata reloads.',
        };
      case 'root_changed':
        return {
          cause: 'root_changed',
          title: `${input.serverName} switched project root`,
          detail: `Rebound analysis root to ${input.rootPath}.`,
          recoveryHint: 'Diagnostics now reflect the new project root.',
        };
      case 'watchdog_timeout':
        return {
          cause: 'watchdog_timeout',
          title: `${input.serverName} timed out and restarted`,
          detail: 'The server stopped responding to health probes and was recycled.',
          recoveryHint: 'Exclude large generated/build folders if timeouts repeat.',
        };
      case 'daemon_shutdown':
        return {
          cause: 'daemon_shutdown',
          title: `${input.serverName} restarted after daemon reconnect`,
          detail: 'Otto daemon restarted or recycled idle servers.',
          recoveryHint: 'Session automatically reconnected with open buffers preserved.',
        };
      case 'transport_drop':
        return {
          cause: 'transport_drop',
          title:
            input.phase === 'reconnecting'
              ? `${input.serverName} transport reconnecting`
              : `${input.serverName} transport socket dropped`,
          detail:
            input.phase === 'reconnecting'
              ? `WebSocket bridge for ${input.rootPath} closed; attempting to reconnect (daemon status unchanged).`
              : 'WebSocket bridge closed unexpectedly before server exit.',
          recoveryHint:
            input.phase === 'reconnecting'
              ? 'Waiting for transport recovery; unsaved buffers remain intact.'
              : 'Check SSH/daemon connectivity if drops persist.',
        };
      case 'unknown':
        return {
          cause: 'unknown',
          title:
            input.phase === 'reconnecting'
              ? `${input.serverName} reconnecting (cause unknown)`
              : `${input.serverName} disconnected (cause unknown)`,
          detail: `No exit code or restart reason was reported for ${input.rootPath}.`,
          recoveryHint: 'Open buffers remain intact while connection state settles.',
        };
      case 'oom_killed':
        return {
          cause: 'oom_killed',
          title: `${input.serverName} exited out of memory`,
          detail: 'OS terminated the language server (SIGKILL / exit 137).',
          recoveryHint: 'Close unused subprojects or narrow workspace excludes to reduce memory use.',
        };
      case 'signal_terminated':
        return {
          cause: 'signal_terminated',
          title: `${input.serverName} terminated by signal`,
          detail: `Process received ${input.signal ?? 'an external signal'}.`,
          recoveryHint: 'Inspect recent stderr output if crashes repeat.',
        };
      case 'crash_exit_code':
        break;
    }
  }

  const stderr = (input.stderrSnippet ?? '').toLowerCase();
  if (input.exitCode === 137 || input.signal === 'SIGKILL' || stderr.includes('out of memory') || stderr.includes('enomem')) {
    return {
      cause: 'oom_killed',
      title: `${input.serverName} ran out of memory`,
      detail: `Process exited with ${input.signal ?? `code ${input.exitCode ?? 137}`}.`,
      recoveryHint: 'Exclude build/vendor directories or increase server memory limit.',
    };
  }
  if (input.signal) {
    return {
      cause: 'signal_terminated',
      title: `${input.serverName} terminated by ${input.signal}`,
      detail: `Server for ${input.rootPath} received ${input.signal}.`,
      recoveryHint: 'Restarted automatically; inspect logs if this repeats.',
    };
  }
  if (input.triggerFile) {
    const isManifest = /(?:Cargo\.toml|go\.mod|go\.work|package\.json|pyproject\.toml|pom\.xml|build\.gradle)/i.test(
      input.triggerFile,
    );
    return isManifest
      ? {
          cause: 'manifest_changed',
          title: `${input.serverName} reloaded after ${input.triggerFile} changed`,
          detail: `Project manifest update required a fresh workspace graph.`,
          recoveryHint: 'Unsaved buffers remain intact while dependencies reload.',
        }
      : {
          cause: 'config_changed',
          title: `${input.serverName} restarted for ${input.triggerFile}`,
          detail: 'Language server configuration changed on disk.',
          recoveryHint: 'Settings are now active for open editors.',
        };
  }
  if (typeof input.exitCode === 'number' && input.exitCode !== 0) {
    return {
      cause: 'crash_exit_code',
      title: `${input.serverName} crashed (exit code ${input.exitCode})`,
      detail: `Server exited unexpectedly with status ${input.exitCode} for ${input.rootPath}.`,
      recoveryHint: 'Check stderr details or verify toolchain compatibility.',
    };
  }
  if (input.phase === 'reconnecting' || input.phase === 'lost') {
    const hasReason = Boolean(input.stderrSnippet?.trim());
    return {
      cause: hasReason ? 'transport_drop' : 'unknown',
      title:
        input.phase === 'reconnecting'
          ? `${input.serverName} reconnecting`
          : `${input.serverName} connection lost`,
      detail: hasReason
        ? `Transport for ${input.rootPath} interrupted: ${input.stderrSnippet?.trim()}`
        : `Transport for ${input.rootPath} closed without a confirmed server restart.`,
      recoveryHint: 'Open buffers remain intact; retry or inspect daemon logs if this persists.',
    };
  }
  return {
    cause: 'transport_drop',
    title: `${input.serverName} connection restarted`,
    detail: `Transport for ${input.rootPath} closed and re-established.`,
    recoveryHint: 'No files were modified; language features resume once ready.',
  };
}

export class LspRestartTracker {
  private events: LspRestartExplanation[] = [];
  private activeOutages = new Map<string, LspRestartExplanation>();
  private seq = 0;
  private readonly crashLoopWindowMs: number;
  private readonly crashLoopThreshold: number;
  private readonly maxEvents: number;

  constructor(opts: { crashLoopWindowMs?: number; crashLoopThreshold?: number; maxEvents?: number } = {}) {
    this.crashLoopWindowMs = opts.crashLoopWindowMs ?? 60_000;
    this.crashLoopThreshold = opts.crashLoopThreshold ?? 3;
    this.maxEvents = opts.maxEvents ?? 50;
  }

  /**
   * Handle a transport-level link status transition (`reconnecting`, `lost`, `ready`)
   * without fabricating a `daemon_shutdown` restart on plain socket drops or repeated retries (OT-16.23).
   */
  recordTransportStatus(opts: {
    lang: string;
    serverName: string;
    rootPath: string;
    state: 'connecting' | 'ready' | 'reconnecting' | 'lost';
    reason?: string | null;
    timestampMs?: number;
  }): LspRestartExplanation | null {
    const key = `${opts.lang}::${opts.rootPath}`;
    const ts = opts.timestampMs ?? Date.now();
    if (opts.state === 'connecting') return null;
    if (opts.state === 'ready') {
      const pending = this.activeOutages.get(key);
      if (!pending) return null;
      this.activeOutages.delete(key);
      const recovered: LspRestartExplanation = {
        ...pending,
        phase: 'restarted',
        timestampMs: ts,
        title: `${opts.serverName} reconnected after transport interruption`,
        detail:
          pending.retryCount > 1
            ? `Reconnected to ${opts.rootPath} after ${pending.retryCount} transport retries.`
            : `Reconnected to ${opts.rootPath} after transport interruption.`,
        recoveryHint: 'Language features resumed; unsaved buffers remained intact.',
      };
      const idx = this.events.findIndex((e) => e.id === pending.id);
      if (idx >= 0) this.events[idx] = recovered;
      return recovered;
    }

    const existing = this.activeOutages.get(key);
    const phase: LspLinkPhase = opts.state === 'lost' ? 'lost' : 'reconnecting';
    if (existing) {
      const nextRetry = existing.retryCount + (phase === 'reconnecting' ? 1 : 0);
      const updated: LspRestartExplanation = {
        ...existing,
        phase,
        retryCount: nextRetry,
        timestampMs: ts,
        evidence: opts.reason?.trim() ? opts.reason.trim().slice(0, 280) : existing.evidence,
        title:
          phase === 'lost'
            ? `${opts.serverName} connection lost`
            : `${opts.serverName} reconnecting (attempt ${nextRetry})`,
      };
      this.activeOutages.set(key, updated);
      const idx = this.events.findIndex((e) => e.id === existing.id);
      if (idx >= 0) this.events[idx] = updated;
      return updated;
    }

    const created = this.record({
      lang: opts.lang,
      serverName: opts.serverName,
      rootPath: opts.rootPath,
      timestampMs: ts,
      stderrSnippet: opts.reason ?? null,
      explicitCause: opts.reason?.trim() ? 'transport_drop' : 'unknown',
      phase,
    });
    this.activeOutages.set(key, created);
    return created;
  }

  record(input: LspRestartEventInput): LspRestartExplanation {
    const ts = input.timestampMs ?? Date.now();
    const phase: LspLinkPhase = input.phase ?? 'restarted';
    const classified = classifyLspRestartReason({ ...input, phase });
    const windowStart = ts - this.crashLoopWindowMs;
    const recentSame = this.events.filter(
      (e) =>
        e.lang === input.lang &&
        e.rootPath === input.rootPath &&
        e.timestampMs >= windowStart &&
        e.phase === 'restarted',
    );
    const restartsInWindow = phase === 'restarted' ? recentSame.length + 1 : recentSame.length;
    const isCrash =
      classified.cause === 'crash_exit_code' ||
      classified.cause === 'oom_killed' ||
      classified.cause === 'signal_terminated' ||
      classified.cause === 'watchdog_timeout';
    const crashLoopDetected = isCrash && restartsInWindow >= this.crashLoopThreshold;

    const entry: LspRestartExplanation = {
      id: `lsp_restart_${++this.seq}`,
      lang: input.lang,
      serverName: input.serverName,
      rootPath: input.rootPath,
      timestampMs: ts,
      cause: classified.cause,
      phase,
      retryCount: phase === 'reconnecting' ? 1 : 0,
      title: classified.title,
      detail: classified.detail,
      evidence: input.stderrSnippet?.trim()
        ? input.stderrSnippet.trim().slice(0, 280)
        : input.triggerFile
          ? `Trigger: ${input.triggerFile}`
          : typeof input.exitCode === 'number'
            ? `Exit code: ${input.exitCode}`
            : null,
      recoveryHint: crashLoopDetected
        ? `Crash loop detected (${restartsInWindow} restarts in ${Math.round(this.crashLoopWindowMs / 1000)}s). Auto-restart paused; inspect stderr or toolchain.`
        : classified.recoveryHint,
      crashLoopDetected,
      restartsInWindow,
    };

    this.events.push(entry);
    if (this.events.length > this.maxEvents) {
      this.events.splice(0, this.events.length - this.maxEvents);
    }
    return entry;
  }

  latestFor(lang?: string, rootPath?: string): LspRestartExplanation | null {
    for (let i = this.events.length - 1; i >= 0; i--) {
      const e = this.events[i];
      if (lang && e.lang !== lang) continue;
      if (rootPath && e.rootPath !== rootPath) continue;
      return e;
    }
    return null;
  }

  list(limit = 20): LspRestartExplanation[] {
    return this.events.slice(-limit).reverse();
  }

  clear(): void {
    this.events = [];
    this.activeOutages.clear();
  }
}

// ── OT-16.24: Expose remote filesystem latency separately from analysis delay

export type RemoteFsOpKind = 'stat' | 'read' | 'write' | 'listdir' | 'watch';
export type AnalysisOpKind = 'diagnostics' | 'completion' | 'hover' | 'indexing' | 'semantic_tokens';

export interface LatencySample {
  channel: 'remote_fs' | 'analysis';
  op: RemoteFsOpKind | AnalysisOpKind;
  durationMs: number;
  timestampMs: number;
  path?: string;
}

export interface ChannelLatencyStats {
  sampleCount: number;
  lastMs: number | null;
  p50Ms: number | null;
  p95Ms: number | null;
  maxMs: number | null;
  lastOp: string | null;
}

export type LatencyBottleneck = 'healthy' | 'remote_fs_bound' | 'analysis_bound' | 'both_degraded';

export interface LatencySplitReport {
  remoteFs: ChannelLatencyStats;
  analysis: ChannelLatencyStats;
  bottleneck: LatencyBottleneck;
  summary: string;
}

function percentile(sorted: readonly number[], p: number): number | null {
  if (sorted.length === 0) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Math.round(sorted[idx] * 10) / 10;
}

function summarizeChannel(samples: readonly LatencySample[]): ChannelLatencyStats {
  if (samples.length === 0) {
    return { sampleCount: 0, lastMs: null, p50Ms: null, p95Ms: null, maxMs: null, lastOp: null };
  }
  const durations = samples.map((s) => s.durationMs).sort((a, b) => a - b);
  const last = samples[samples.length - 1];
  return {
    sampleCount: samples.length,
    lastMs: Math.round(last.durationMs * 10) / 10,
    p50Ms: percentile(durations, 50),
    p95Ms: percentile(durations, 95),
    maxMs: Math.round(durations[durations.length - 1] * 10) / 10,
    lastOp: last.op,
  };
}

export class IdeLatencySplitMonitor {
  private fsSamples: LatencySample[] = [];
  private analysisSamples: LatencySample[] = [];
  private readonly maxSamples: number;
  private readonly fsWarnMs: number;
  private readonly analysisWarnMs: number;

  constructor(opts: { maxSamples?: number; fsWarnMs?: number; analysisWarnMs?: number } = {}) {
    this.maxSamples = opts.maxSamples ?? 120;
    this.fsWarnMs = opts.fsWarnMs ?? 250;
    this.analysisWarnMs = opts.analysisWarnMs ?? 600;
  }

  recordRemoteFs(op: RemoteFsOpKind, durationMs: number, path?: string, timestampMs = Date.now()): void {
    this.fsSamples.push({ channel: 'remote_fs', op, durationMs: Math.max(0, durationMs), timestampMs, path });
    if (this.fsSamples.length > this.maxSamples) {
      this.fsSamples.splice(0, this.fsSamples.length - this.maxSamples);
    }
  }

  recordAnalysis(op: AnalysisOpKind, durationMs: number, path?: string, timestampMs = Date.now()): void {
    this.analysisSamples.push({ channel: 'analysis', op, durationMs: Math.max(0, durationMs), timestampMs, path });
    if (this.analysisSamples.length > this.maxSamples) {
      this.analysisSamples.splice(0, this.analysisSamples.length - this.maxSamples);
    }
  }

  report(): LatencySplitReport {
    const remoteFs = summarizeChannel(this.fsSamples);
    const analysis = summarizeChannel(this.analysisSamples);
    const fsSlow = (remoteFs.p95Ms ?? 0) >= this.fsWarnMs;
    const analysisSlow = (analysis.p95Ms ?? 0) >= this.analysisWarnMs;

    let bottleneck: LatencyBottleneck = 'healthy';
    let summary = 'Remote filesystem I/O and language analysis are both responsive.';
    if (fsSlow && analysisSlow) {
      bottleneck = 'both_degraded';
      summary = `Both remote FS (p95 ${remoteFs.p95Ms} ms) and analysis (p95 ${analysis.p95Ms} ms) are elevated.`;
    } else if (fsSlow) {
      bottleneck = 'remote_fs_bound';
      summary = `Slowness is caused by remote filesystem I/O (p95 ${remoteFs.p95Ms} ms), while analysis stays fast (${analysis.p95Ms ?? 0} ms).`;
    } else if (analysisSlow) {
      bottleneck = 'analysis_bound';
      summary = `Slowness is caused by language analysis (p95 ${analysis.p95Ms} ms), while remote FS stays fast (${remoteFs.p95Ms ?? 0} ms).`;
    }

    return { remoteFs, analysis, bottleneck, summary };
  }

  clear(): void {
    this.fsSamples = [];
    this.analysisSamples = [];
  }
}
