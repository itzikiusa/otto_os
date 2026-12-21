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
