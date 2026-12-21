// Pass 5 CI Log Evidence & Attempt Isolation:
// - OT-25.09: Keep attempt-specific logs after rerunning a matrix entry
// - OT-25.17: Mark last-known log offsets when streaming reconnects
// - OT-25.18: Preserve ANSI-free excerpts with timestamps and stage labels
// - OT-25.19: Search logs across attempts of the same build

import {
  sanitizeSecretValue,
  shortRev,
  stripAnsiSequences,
  type AttemptRevisionBinding,
} from './types.ts';

// ---------------------------------------------------------------------------
// OT-25.09: Keep attempt-specific logs after rerunning a matrix entry
// ---------------------------------------------------------------------------

export interface MatrixAttemptLogKey {
  readonly provider: 'github_actions' | 'jenkins';
  readonly connectionId: string;
  readonly repoOrJob: string;
  readonly runId: string;
  readonly attempt: number;
  readonly matrixEntry: string;
  readonly revision: string;
}

export interface StructuredLogLine {
  readonly timestamp?: string;
  readonly stageLabel: string;
  readonly rawText: string;
  /** 1-based original line number in the full log when lines are sparse search hits (OT-25.19). */
  readonly lineNumber?: number;
  readonly jobId?: string | number;
  readonly stageId?: number;
  readonly blockId?: number;
}

export interface MatrixAttemptLogRecord {
  readonly key: MatrixAttemptLogKey;
  readonly canonicalKey: string;
  readonly jobId: string;
  readonly conclusion?: string;
  readonly lines: readonly StructuredLogLine[];
  readonly capturedAtMs: number;
}

/** Canonical storage/view key binding a matrix entry's log strictly to its
 *  attempt and revision so rerunning attempt 2 never overwrites attempt 1. */
export function matrixAttemptCanonicalKey(key: MatrixAttemptLogKey): string {
  return `${key.provider}|${key.connectionId}|${key.repoOrJob}|${key.runId}|a${key.attempt}|${key.matrixEntry}|${shortRev(key.revision)}`;
}

export class AttemptMatrixLogStore {
  private readonly records = new Map<string, MatrixAttemptLogRecord>();

  save(
    key: MatrixAttemptLogKey,
    data: { jobId: string; conclusion?: string; lines: readonly StructuredLogLine[]; capturedAtMs?: number },
  ): MatrixAttemptLogRecord {
    const canonicalKey = matrixAttemptCanonicalKey(key);
    const rec: MatrixAttemptLogRecord = {
      key,
      canonicalKey,
      jobId: data.jobId,
      conclusion: data.conclusion,
      lines: [...data.lines],
      capturedAtMs: data.capturedAtMs ?? Date.now(),
    };
    this.records.set(canonicalKey, rec);
    return rec;
  }

  get(key: MatrixAttemptLogKey): MatrixAttemptLogRecord | undefined {
    return this.records.get(matrixAttemptCanonicalKey(key));
  }

  attemptsForMatrixEntry(
    repoOrJob: string,
    runId: string,
    matrixEntry: string,
    revision?: string,
  ): readonly MatrixAttemptLogRecord[] {
    const out: MatrixAttemptLogRecord[] = [];
    for (const r of this.records.values()) {
      if (r.key.repoOrJob !== repoOrJob || r.key.runId !== runId || r.key.matrixEntry !== matrixEntry) {
        continue;
      }
      if (revision && r.key.revision !== revision) continue;
      out.push(r);
    }
    return out.sort((a, b) => a.key.attempt - b.key.attempt);
  }

  size(): number {
    return this.records.size;
  }
}

// ---------------------------------------------------------------------------
// OT-25.17: Mark last-known log offsets when streaming reconnects
// ---------------------------------------------------------------------------

export type ReconnectStatus = 'seamless' | 'gap_detected' | 'overlap_deduped';

export interface ReconnectOffsetMarker {
  readonly lastKnownOffset: number;
  readonly resumedOffset: number;
  readonly gapBytes: number;
  readonly lastKnownLine: number;
  readonly revision: string;
  readonly attempt: number;
  readonly status: ReconnectStatus;
  readonly label: string;
}

/** Determine the resumed start offset on reconnect (OT-25.17):
 *  continuous growth during a disconnect (`nextFetched >= prevFetched`) without
 *  a server-reported dropped gap resumes right at `prevFetched` (0 B gap),
 *  never confusing newly appended bytes with missing data. */
export function computeResumedStartOffset(
  prevFetched: number,
  nextFetched: number,
  serverResumedOffset?: number | null,
): number {
  if (typeof serverResumedOffset === 'number' && Number.isFinite(serverResumedOffset) && serverResumedOffset >= 0) {
    return Math.floor(serverResumedOffset);
  }
  const prev = Math.max(0, Math.floor(prevFetched));
  const next = Math.max(0, Math.floor(nextFetched));
  return Math.min(prev, next);
}

/** Resolve exact build, attempt, and checkout revision metadata from a LogSource
 *  without falling back to a composite cache key as the revision (OT-25.17, OT-25.18). */
export function resolveLogSourceBinding(source: {
  readonly key: string;
  readonly stem?: string;
  readonly binding?: AttemptRevisionBinding;
}): AttemptRevisionBinding {
  if (source.binding) return source.binding;
  const stemAttempt = source.stem ? /-a(\d+)-/.exec(source.stem) : null;
  const attempt = stemAttempt ? Math.max(1, Number(stemAttempt[1])) : 1;
  return {
    buildId: source.stem || source.key,
    revision: 'unavailable',
    attempt,
  };
}

export function createReconnectOffsetMarker(
  binding: AttemptRevisionBinding,
  lastKnownOffset: number,
  resumedOffset: number,
  lastKnownLine: number,
): ReconnectOffsetMarker {
  const safeLast = Math.max(0, Math.floor(lastKnownOffset));
  const safeResumed = Math.max(0, Math.floor(resumedOffset));
  const gapBytes = safeResumed - safeLast;
  const status: ReconnectStatus =
    gapBytes > 0 ? 'gap_detected' : gapBytes < 0 ? 'overlap_deduped' : 'seamless';
  const detail =
    status === 'gap_detected'
      ? `${gapBytes} B gap`
      : status === 'overlap_deduped'
        ? `${-gapBytes} B overlap deduped`
        : '0 B gap';
  const label = `Reconnected at offset ${safeLast} B (line ${lastKnownLine}) · attempt ${binding.attempt} @ ${shortRev(binding.revision)} · ${detail}`;

  return {
    lastKnownOffset: safeLast,
    resumedOffset: safeResumed,
    gapBytes,
    lastKnownLine,
    revision: binding.revision,
    attempt: binding.attempt,
    status,
    label,
  };
}

// ---------------------------------------------------------------------------
// OT-25.18: Preserve ANSI-free excerpts with timestamps and stage labels
// ---------------------------------------------------------------------------

export interface AnsiFreeExcerpt {
  readonly binding: AttemptRevisionBinding;
  readonly text: string;
  readonly lineCount: number;
  readonly ansiSequencesRemoved: number;
  readonly secretsRedacted: number;
}

export function formatAnsiFreeExcerpt(
  binding: AttemptRevisionBinding,
  lines: readonly StructuredLogLine[],
): AnsiFreeExcerpt {
  let ansiSequencesRemoved = 0;
  let secretsRedacted = 0;
  const out: string[] = [
    `# Build ${binding.buildId} · attempt ${binding.attempt} · revision ${binding.revision}`,
  ];
  for (const line of lines) {
    const stripped = stripAnsiSequences(line.rawText);
    ansiSequencesRemoved += stripped.removedCount;
    const red = sanitizeSecretValue('log_line', stripped.text);
    if (red.redacted) secretsRedacted++;
    const ts = line.timestamp?.trim() || '--:--:--';
    const stage = line.stageLabel.trim() || 'build';
    out.push(`[${ts}] [${stage}] ${red.value}`);
  }
  return {
    binding,
    text: out.join('\n'),
    lineCount: lines.length,
    ansiSequencesRemoved,
    secretsRedacted,
  };
}

// ---------------------------------------------------------------------------
// OT-25.19: Search logs across attempts of the same build
// ---------------------------------------------------------------------------

export interface AttemptLogBundle {
  readonly buildId: string;
  readonly attempt: number;
  readonly revision: string;
  readonly jobId?: string | number;
  readonly lines: readonly StructuredLogLine[];
}

export interface AttemptLogSearchHit {
  readonly buildId: string;
  readonly attempt: number;
  readonly revision: string;
  readonly jobId?: string | number;
  readonly lineNumber: number;
  readonly stageId?: number;
  readonly blockId?: number;
  readonly stageLabel: string;
  readonly timestamp?: string;
  readonly excerpt: string;
}

export interface CrossAttemptLogSearchResult {
  readonly buildId: string;
  readonly revision: string;
  readonly query: string;
  readonly attemptsSearched: readonly number[];
  readonly hits: readonly AttemptLogSearchHit[];
  readonly excludedOtherRevisions: number;
}

export function searchLogsAcrossAttempts(
  buildId: string,
  revision: string,
  bundles: readonly AttemptLogBundle[],
  query: string,
  opts?: { matchCase?: boolean; onlyAttempt?: number },
): CrossAttemptLogSearchResult {
  const matchCase = opts?.matchCase === true;
  const needle = matchCase ? query : query.toLowerCase();
  if (!needle) {
    return {
      buildId,
      revision,
      query,
      attemptsSearched: [],
      hits: [],
      excludedOtherRevisions: 0,
    };
  }

  let excludedOtherRevisions = 0;
  const scoped: AttemptLogBundle[] = [];
  for (const b of bundles) {
    if (b.buildId !== buildId || b.revision !== revision) {
      excludedOtherRevisions++;
      continue;
    }
    if (opts?.onlyAttempt !== undefined && b.attempt !== opts.onlyAttempt) {
      continue;
    }
    scoped.push(b);
  }
  scoped.sort((a, b) => a.attempt - b.attempt);

  const attemptsSearched: number[] = [];
  const hits: AttemptLogSearchHit[] = [];

  for (const b of scoped) {
    attemptsSearched.push(b.attempt);
    for (let i = 0; i < b.lines.length; i++) {
      const line = b.lines[i];
      const { text } = stripAnsiSequences(line.rawText);
      const hay = matchCase ? text : text.toLowerCase();
      if (hay.includes(needle)) {
        const clean = sanitizeSecretValue('log_line', text).value;
        hits.push({
          buildId: b.buildId,
          attempt: b.attempt,
          revision: b.revision,
          jobId: line.jobId ?? b.jobId,
          lineNumber: line.lineNumber ?? (i + 1),
          stageId: line.stageId,
          blockId: line.blockId,
          stageLabel: line.stageLabel,
          timestamp: line.timestamp,
          excerpt: clean,
        });
      }
    }
  }

  return {
    buildId,
    revision,
    query,
    attemptsSearched,
    hits,
    excludedOtherRevisions,
  };
}
