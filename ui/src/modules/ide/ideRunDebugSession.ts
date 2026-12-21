// Pure Debugger & DAP session diagnostics engine for Otto IDE (Pass 5):
// - OT-17.08: Explain skipped breakpoints using adapter responses
// - OT-17.09: Group exceptions by their first project-owned frame
// - OT-17.10: Retain selected watch expressions across debug restarts
// - OT-17.14: Limit expensive watch evaluation during automatic stepping
// - OT-17.16: Show when a watch value came from a previous pause
// - Re-exports OT-17.11, OT-17.12, OT-17.13, OT-17.15, OT-17.26 from ./debug/ideDebugRuntimeChecks.ts

export * from './debug/ideDebugRuntimeChecks.ts';

// ---------------------------------------------------------------------------
// OT-17.08: Explain skipped breakpoints using adapter responses
// ---------------------------------------------------------------------------

export type SkippedBreakpointCategory =
  | 'bound'
  | 'unloaded_module'
  | 'no_executable_code'
  | 'source_mismatch'
  | 'optimized_out'
  | 'invalid_condition'
  | 'adapter_unsupported'
  | 'moved_to_nearest_line'
  | 'unknown_rejection';

export interface AdapterBreakpointResponse {
  path: string;
  requestedLine: number;
  boundLine?: number | null;
  verified: boolean;
  adapterReason?: string | null;
  adapterMessage?: string | null;
  adapterName: string;
}

export interface SkippedBreakpointExplanation {
  path: string;
  requestedLine: number;
  boundLine: number | null;
  category: SkippedBreakpointCategory;
  headline: string;
  explanation: string;
  nextStep: string;
  rawAdapterMessage: string | null;
}

export function explainSkippedBreakpoints(
  responses: readonly AdapterBreakpointResponse[],
): SkippedBreakpointExplanation[] {
  return responses.map((resp) => {
    const msg = (resp.adapterMessage ?? '').trim();
    const reason = (resp.adapterReason ?? '').trim();
    const lower = `${reason} ${msg}`.toLowerCase();

    if (resp.verified) {
      if (resp.boundLine != null && resp.boundLine !== resp.requestedLine) {
        return {
          path: resp.path,
          requestedLine: resp.requestedLine,
          boundLine: resp.boundLine,
          category: 'moved_to_nearest_line',
          headline: `Breakpoint shifted from line ${resp.requestedLine} to line ${resp.boundLine}`,
          explanation: `${resp.adapterName} found no executable statement on line ${resp.requestedLine} and bound line ${resp.boundLine}.`,
          nextStep: 'Confirm the shifted line or place the breakpoint inside a statement.',
          rawAdapterMessage: resp.adapterMessage ?? null,
        };
      }
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? resp.requestedLine,
        category: 'bound',
        headline: `Breakpoint active at line ${resp.requestedLine}`,
        explanation: `${resp.adapterName} verified this breakpoint.`,
        nextStep: '',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }

    const detailSuffix = msg ? ` Adapter detail: ${msg}` : '';

    if (/(condition|syntax error)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'invalid_condition',
        headline: 'Breakpoint condition could not be evaluated',
        explanation: `${resp.adapterName} rejected the condition: ${msg || 'invalid expression'}.`,
        nextStep: 'Edit the condition expression so it is valid in the paused scope.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    if (/(optimiz|inlined)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'optimized_out',
        headline: 'Line was optimized out or inlined',
        explanation: `${resp.adapterName} skipped line ${resp.requestedLine} because the compiler optimized or inlined this code.${detailSuffix}`,
        nextStep: 'Rebuild with debug info and optimizations disabled.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    if (/(mismatch|source map|not found in)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'source_mismatch',
        headline: 'Source file does not match running binary',
        explanation: `${resp.adapterName} couldn’t map “${resp.path}” line ${resp.requestedLine} into the running binary.${detailSuffix}`,
        nextStep: 'Rebuild the target or inspect the matching git revision.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    if (/(no statement|no executable|empty line|comment)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'no_executable_code',
        headline: 'No executable code on this line',
        explanation: `${resp.adapterName} couldn’t bind line ${resp.requestedLine} because it holds no executable instructions.${detailSuffix}`,
        nextStep: 'Move the breakpoint onto an executable statement.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    if (/(unsupported|not supported)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'adapter_unsupported',
        headline: 'Breakpoint modifier not supported by adapter',
        explanation: `${resp.adapterName} doesn’t support this breakpoint modifier: ${msg || 'unsupported feature'}.`,
        nextStep: 'Remove unsupported hit-count or logpoint modifiers.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    if (/(pending|not loaded|unloaded|no symbols|module not found)/i.test(lower)) {
      return {
        path: resp.path,
        requestedLine: resp.requestedLine,
        boundLine: resp.boundLine ?? null,
        category: 'unloaded_module',
        headline: 'Module or script not loaded yet',
        explanation: `${resp.adapterName} reported symbols for “${resp.path}” are not loaded yet.${detailSuffix}`,
        nextStep: 'Exercise the code path that loads this module or confirm debug symbols exist.',
        rawAdapterMessage: resp.adapterMessage ?? null,
      };
    }
    return {
      path: resp.path,
      requestedLine: resp.requestedLine,
      boundLine: resp.boundLine ?? null,
      category: 'unknown_rejection',
      headline: 'Adapter didn’t bind this breakpoint',
      explanation: `${resp.adapterName} left line ${resp.requestedLine} unbound${msg ? `: ${msg}` : '.'}`,
      nextStep: 'Check build symbols and adapter console output.',
      rawAdapterMessage: resp.adapterMessage ?? null,
    };
  });
}

// ---------------------------------------------------------------------------
// OT-17.09: Group exceptions by their first project-owned frame
// ---------------------------------------------------------------------------

export interface StackFrameLike {
  id: number;
  name: string;
  path?: string | null;
  line: number;
  column?: number;
}

export interface CapturedExceptionEvent {
  id: string;
  configId: string;
  exceptionType: string;
  message: string;
  threadId: number;
  timestampMs: number;
  frames: readonly StackFrameLike[];
}

export interface ExceptionFrameGroup {
  groupKey: string;
  firstProjectFrame: StackFrameLike | null;
  count: number;
  exceptionTypes: string[];
  latestMessage: string;
  latestTimestampMs: number;
  eventIds: string[];
  configId: string;
}

const THIRD_PARTY_PATH_MARKERS = [
  '/node_modules/',
  '/site-packages/',
  '/dist-packages/',
  '/.cargo/registry/',
  '/.rustup/',
  '/vendor/',
  '/usr/lib/',
  '/usr/local/go/src/',
  '<frozen ',
  'node:internal/',
];

function lexicallyResolvePath(root: string, rel: string): string {
  const isAbs = root.startsWith('/') || rel.startsWith('/');
  const combined = rel.startsWith('/') ? rel : `${root.replace(/\/+$/, '')}/${rel}`;
  const parts: string[] = [];
  for (const seg of combined.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      parts.pop();
    } else {
      parts.push(seg);
    }
  }
  return isAbs ? `/${parts.join('/')}` : parts.join('/');
}

export function isProjectOwnedFrame(frame: StackFrameLike, projectRoots: readonly string[]): boolean {
  const raw = (frame.path ?? '').trim();
  if (!raw) return false;
  const norm = raw.replace(/\\/g, '/');
  if (THIRD_PARTY_PATH_MARKERS.some((m) => norm.includes(m))) return false;
  if (projectRoots.length === 0) return !norm.startsWith('<') && !norm.startsWith('../') && norm !== '..';
  return projectRoots.some((root) => {
    const r = lexicallyResolvePath('/', root.replace(/\\/g, '/').replace(/\/+$/, ''));
    const resolved = norm.startsWith('/') ? lexicallyResolvePath('/', norm) : lexicallyResolvePath(r, norm);
    if (THIRD_PARTY_PATH_MARKERS.some((m) => resolved.includes(m))) return false;
    return resolved === r || resolved.startsWith(`${r}/`);
  });
}

export function groupExceptionsByProjectFrame(
  events: readonly CapturedExceptionEvent[],
  projectRoots: readonly string[],
): ExceptionFrameGroup[] {
  const map = new Map<string, ExceptionFrameGroup>();
  for (const ev of events) {
    const owned = ev.frames.find((f) => isProjectOwnedFrame(f, projectRoots)) ?? null;
    const groupKey = owned
      ? `${owned.path ?? '<unknown>'}:${owned.line}:${owned.name}`
      : `external::${ev.exceptionType}`;
    let entry = map.get(groupKey);
    if (!entry) {
      entry = {
        groupKey,
        firstProjectFrame: owned,
        count: 0,
        exceptionTypes: [],
        latestMessage: ev.message,
        latestTimestampMs: ev.timestampMs,
        eventIds: [],
        configId: ev.configId,
      };
      map.set(groupKey, entry);
    }
    entry.count++;
    if (!entry.exceptionTypes.includes(ev.exceptionType)) entry.exceptionTypes.push(ev.exceptionType);
    if (ev.timestampMs >= entry.latestTimestampMs) {
      entry.latestTimestampMs = ev.timestampMs;
      entry.latestMessage = ev.message;
    }
    entry.eventIds.push(ev.id);
  }
  return [...map.values()].sort((a, b) => b.count - a.count || b.latestTimestampMs - a.latestTimestampMs);
}

// ---------------------------------------------------------------------------
// OT-17.10, OT-17.14, OT-17.16: Watch persistence, auto-step budget & pause freshness
// ---------------------------------------------------------------------------

export interface WatchExpressionItem {
  id: string;
  expression: string;
  selectedToRetain: boolean;
  lastValue?: string | null;
  lastType?: string | null;
  evaluatedAtStopSeq?: number | null;
  evaluatedAtFrameId?: number | null;
  lastEvalMs?: number | null;
}

export function retainSelectedWatchesForRestart(
  priorWatches: readonly WatchExpressionItem[],
  keepLastValuePreview = false,
): WatchExpressionItem[] {
  const seen = new Set<string>();
  const out: WatchExpressionItem[] = [];
  for (const w of priorWatches) {
    const expr = w.expression.trim();
    if (!w.selectedToRetain || !expr || seen.has(expr)) continue;
    seen.add(expr);
    out.push({
      id: w.id,
      expression: expr,
      selectedToRetain: true,
      lastValue: keepLastValuePreview ? (w.lastValue ?? null) : null,
      lastType: keepLastValuePreview ? (w.lastType ?? null) : null,
      evaluatedAtStopSeq: null,
      evaluatedAtFrameId: null,
      lastEvalMs: w.lastEvalMs ?? null,
    });
  }
  return out;
}

export interface AutoStepWatchBudget {
  autoStepping: boolean;
  slowThresholdMs?: number;
  maxAutoEvalWatches?: number;
  skipFunctionCalls?: boolean;
}

export interface WatchEvalPlanItem {
  watchId: string;
  expression: string;
  action: 'evaluate_now' | 'defer_during_auto_step';
  reason: string;
}

function looksExpensiveWatch(expr: string): boolean {
  const t = expr.trim();
  return (
    t.includes('(') ||
    /\bawait\b/.test(t) ||
    /\bSELECT\s+/i.test(t) ||
    t.includes('.collect') ||
    t.includes('.toList')
  );
}

export function planWatchEvaluationForStep(
  watches: readonly WatchExpressionItem[],
  budget: AutoStepWatchBudget,
): WatchEvalPlanItem[] {
  const slowLimit = budget.slowThresholdMs ?? 80;
  const maxWatches = budget.maxAutoEvalWatches ?? 8;
  const skipCalls = budget.skipFunctionCalls ?? true;
  let count = 0;

  return watches.map((w) => {
    if (!budget.autoStepping) {
      return {
        watchId: w.id,
        expression: w.expression,
        action: 'evaluate_now',
        reason: 'Manual pause: evaluating all watches.',
      };
    }
    if (w.lastEvalMs != null && w.lastEvalMs > slowLimit) {
      return {
        watchId: w.id,
        expression: w.expression,
        action: 'defer_during_auto_step',
        reason: `Deferred during auto-stepping: prior evaluation took ${w.lastEvalMs}ms (limit ${slowLimit}ms).`,
      };
    }
    if (skipCalls && looksExpensiveWatch(w.expression)) {
      return {
        watchId: w.id,
        expression: w.expression,
        action: 'defer_during_auto_step',
        reason: 'Deferred during auto-stepping: expression invokes a function or query.',
      };
    }
    if (count >= maxWatches) {
      return {
        watchId: w.id,
        expression: w.expression,
        action: 'defer_during_auto_step',
        reason: `Deferred during auto-stepping: per-step cap (${maxWatches}) reached.`,
      };
    }
    count++;
    return {
      watchId: w.id,
      expression: w.expression,
      action: 'evaluate_now',
      reason: 'Cheap watch expression evaluated within auto-step budget.',
    };
  });
}

export interface WatchPauseFreshness {
  watchId: string;
  expression: string;
  isFromPreviousPause: boolean;
  pausesAgo: number;
  originStopSeq: number | null;
  currentStopSeq: number;
  badgeLabel: string | null;
  tooltip: string;
}

export function evaluateWatchPauseFreshness(
  watches: readonly WatchExpressionItem[],
  currentStopSeq: number,
  currentFrameId: number | null = null,
): WatchPauseFreshness[] {
  return watches.map((w) => {
    const evalSeq = w.evaluatedAtStopSeq ?? null;
    if (evalSeq != null && evalSeq < currentStopSeq && w.lastValue != null) {
      const ago = currentStopSeq - evalSeq;
      const badgeLabel = ago === 1 ? `From pause #${evalSeq} (1 stop ago)` : `From pause #${evalSeq} (${ago} stops ago)`;
      return {
        watchId: w.id,
        expression: w.expression,
        isFromPreviousPause: true,
        pausesAgo: ago,
        originStopSeq: evalSeq,
        currentStopSeq,
        badgeLabel,
        tooltip: `Value was evaluated at pause #${evalSeq}; refresh to evaluate at pause #${currentStopSeq}.`,
      };
    }
    if (
      evalSeq != null &&
      evalSeq === currentStopSeq &&
      currentFrameId != null &&
      w.evaluatedAtFrameId != null &&
      w.evaluatedAtFrameId !== currentFrameId
    ) {
      return {
        watchId: w.id,
        expression: w.expression,
        isFromPreviousPause: true,
        pausesAgo: 0,
        originStopSeq: evalSeq,
        currentStopSeq,
        badgeLabel: 'From different frame',
        tooltip: 'Value came from another stack frame during this pause.',
      };
    }
    return {
      watchId: w.id,
      expression: w.expression,
      isFromPreviousPause: false,
      pausesAgo: 0,
      originStopSeq: evalSeq,
      currentStopSeq,
      badgeLabel: null,
      tooltip: evalSeq != null ? `Current for pause #${currentStopSeq}.` : 'Not evaluated yet.',
    };
  });
}
