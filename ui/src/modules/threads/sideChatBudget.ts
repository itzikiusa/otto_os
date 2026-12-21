// OT-03.07: Preview token use before forwarding context into a side chat,
// allow trimming sections before sending, and preserve source thread +
// submission binding across sibling focus switches and late replies.
import { buildSideChatPrompt, summarizeTurn, type SideChatContext } from './sideChatPrompt.ts';

export interface SideChatForwardOptions {
  sourceThreadId: string;
  submissionId?: string;
  includeChangedFiles?: boolean;
  maxTurns?: number;
  contextWindowTokens?: number;
  warnThresholdPct?: number;
}

export interface SideChatTokenBreakdown {
  headerTokens: number;
  changedFilesTokens: number;
  turnsTokens: number;
  questionTokens: number;
  totalTokens: number;
  includedTurnCount: number;
  omittedTurnCount: number;
  includedFileCount: number;
  contextWindowTokens: number;
  utilizationPct: number;
  severity: 'ok' | 'high' | 'over';
  warning: string | null;
}

export interface SideChatForwardPreview {
  sourceThreadId: string;
  submissionId: string;
  prompt: string;
  breakdown: SideChatTokenBreakdown;
}

/** Deterministic BPE-approximating token estimator (~3.8 chars/token for code+prose). */
export function estimateTokens(text: string): number {
  const trimmed = text.trim();
  if (!trimmed) return 0;
  // Weight whitespace-separated words and punctuation/code tokens cleanly.
  const charEstimate = Math.ceil(trimmed.length / 3.8);
  const wordEstimate = Math.ceil(trimmed.split(/\s+/).length * 1.3);
  return Math.max(1, Math.round((charEstimate + wordEstimate) / 2));
}

/** Preview exact token usage across every forwarded section before starting
 *  a side chat. Pure and deterministic — never triggers a network send. */
export function previewSideChatTokenBudget(
  question: string,
  ctx: SideChatContext,
  options: SideChatForwardOptions,
): SideChatForwardPreview {
  const includeChangedFiles = options.includeChangedFiles !== false;
  const maxTurns = Math.max(0, Math.min(options.maxTurns ?? 8, ctx.turns.length));
  const contextWindowTokens = Math.max(1_000, options.contextWindowTokens ?? 128_000);
  const warnThresholdPct = options.warnThresholdPct ?? 70;

  const selectedTurns = maxTurns > 0 ? ctx.turns.slice(-maxTurns) : [];
  const omittedTurnCount = Math.max(0, ctx.turns.length - selectedTurns.length);
  const selectedFiles = includeChangedFiles ? ctx.changedFiles : [];

  const trimmedCtx: SideChatContext = {
    ...ctx,
    changedFiles: selectedFiles,
    turns: selectedTurns,
  };

  const prompt = buildSideChatPrompt(question, trimmedCtx);

  const headerText = [
    'This is a side chat. Answer the question below about the main thread described here.',
    'Do not edit files or run commands that change the workspace; the main thread keeps working in it.',
    `Main thread: "${ctx.title}" (${ctx.harness})${ctx.cwd ? ` in ${ctx.cwd}` : ''}${ctx.branch ? ` on branch ${ctx.branch}` : ''}.`,
  ].join('\n');

  const filesText = selectedFiles.length > 0 ? `Uncommitted changes: ${selectedFiles.slice(0, 30).join(', ')}.` : '';
  const turnsText = selectedTurns
    .map(summarizeTurn)
    .filter((s): s is string => s !== null)
    .join('\n');
  const questionText = `Question: ${question.trim()}`;

  const headerTokens = estimateTokens(headerText);
  const changedFilesTokens = estimateTokens(filesText);
  const turnsTokens = estimateTokens(turnsText);
  const questionTokens = estimateTokens(questionText);
  const totalTokens = headerTokens + changedFilesTokens + turnsTokens + questionTokens;
  const utilizationPct = Math.round((totalTokens / contextWindowTokens) * 1000) / 10;

  const severity: SideChatTokenBreakdown['severity'] =
    utilizationPct >= 100 ? 'over' : utilizationPct >= warnThresholdPct ? 'high' : 'ok';

  const warning =
    severity === 'over'
      ? `Estimated ${totalTokens.toLocaleString('en-US')} tokens exceeds the ${contextWindowTokens.toLocaleString('en-US')} token window — trim turns or file list before forwarding.`
      : severity === 'high'
        ? `Forwarding uses ${utilizationPct}% of the side chat window (${totalTokens.toLocaleString('en-US')} tokens).`
        : null;

  return {
    sourceThreadId: options.sourceThreadId,
    submissionId: options.submissionId ?? `side-${options.sourceThreadId}-${totalTokens}`,
    prompt,
    breakdown: {
      headerTokens,
      changedFilesTokens,
      turnsTokens,
      questionTokens,
      totalTokens,
      includedTurnCount: selectedTurns.length,
      omittedTurnCount,
      includedFileCount: selectedFiles.length,
      contextWindowTokens,
      utilizationPct,
      severity,
      warning,
    },
  };
}

/** Guarded side-chat forward check: ensures a preview bound to Thread A cannot
 *  be accidentally forwarded for sibling Thread B or sent twice after focus change. */
export function validateSideChatForward(
  preview: SideChatForwardPreview,
  activeThreadId: string,
  sentSubmissions: ReadonlySet<string>,
): { ok: true } | { ok: false; reason: string } {
  if (preview.sourceThreadId !== activeThreadId) {
    return { ok: false, reason: 'Side chat preview belongs to a different thread; switch back to forward it.' };
  }
  if (sentSubmissions.has(preview.submissionId)) {
    return { ok: false, reason: 'This side chat forward was already submitted.' };
  }
  if (preview.breakdown.severity === 'over') {
    return { ok: false, reason: 'Trim forwarded context below the token limit before sending.' };
  }
  return { ok: true };
}

export type SideChatContextSnapshot = Parameters<typeof buildSideChatPrompt>[1];

export interface SideChatBudgetSelection {
  includeChangedFiles?: boolean;
  maxTurns?: number;
}

/** Apply the user's side-chat budget strictly to a context snapshot (OT-03.07).
 *  Explicitly handles `maxTurns === 0` as `[]` (avoiding JS `slice(-0)`!). */
export function prepareSideChatContext(
  rawCtx: SideChatContextSnapshot,
  budget?: SideChatBudgetSelection,
): SideChatContextSnapshot {
  const maxTurns = typeof budget?.maxTurns === 'number' ? Math.max(0, Math.floor(budget.maxTurns)) : null;
  const turns =
    maxTurns === null
      ? rawCtx.turns
      : maxTurns === 0
        ? []
        : rawCtx.turns.slice(-maxTurns);
  return {
    ...rawCtx,
    changedFiles: budget?.includeChangedFiles === false ? [] : rawCtx.changedFiles,
    turns,
  };
}

/** Build the exact prompt string shared by both token preview estimation and
 *  actual side-chat dispatch (OT-03.07). */
export function prepareSideChatPrompt(
  question: string,
  rawCtx: SideChatContextSnapshot,
  budget?: SideChatBudgetSelection,
): { ctx: SideChatContextSnapshot; prompt: string } {
  const ctx = prepareSideChatContext(rawCtx, budget);
  return { ctx, prompt: buildSideChatPrompt(question, ctx) };
}

export interface CapturedSideChatSubmission {
  sourceThreadId: string;
  question: string;
  includeChangedFiles: boolean;
  maxTurns: number;
  displayedPreview: SideChatForwardPreview | null;
}

export interface SideChatRefreshEvaluation {
  action: 'dispatch' | 'confirm' | 'blocked';
  promptChanged: boolean;
  threadSwitched: boolean;
  previousTokens: number | null;
  refreshedPreview: SideChatForwardPreview;
  refreshedCtx: SideChatContextSnapshot;
  notice: string | null;
}

/** Capture thread-bound context budget and displayed preview BEFORE awaiting
 *  an async context refresh so switching to a sibling thread or editing budget
 *  controls mid-flight can never mutate this submission (OT-03.07). */
export function captureSideChatSubmission(params: {
  sourceThreadId: string;
  question: string;
  includeChangedFiles: boolean;
  maxTurns: number;
  displayedPreview: SideChatForwardPreview | null;
}): CapturedSideChatSubmission {
  return {
    sourceThreadId: params.sourceThreadId,
    question: params.question,
    includeChangedFiles: params.includeChangedFiles,
    maxTurns: params.maxTurns,
    displayedPreview: params.displayedPreview,
  };
}

/** Compare freshly reloaded context against the captured preview before
 *  dispatching. If refreshing changes the prompt (e.g. a new turn arrived) or
 *  the user switched away while awaiting, require explicit confirmation with
 *  the updated token estimate instead of silently dispatching (OT-03.07). */
export function evaluateSideChatRefresh(
  captured: CapturedSideChatSubmission,
  refreshedCtx: SideChatContextSnapshot,
  activeThreadId: string | null,
): SideChatRefreshEvaluation {
  const prepared = prepareSideChatContext(refreshedCtx, {
    includeChangedFiles: captured.includeChangedFiles,
    maxTurns: captured.maxTurns,
  });
  const refreshedPreview = previewSideChatTokenBudget(captured.question, prepared, {
    sourceThreadId: captured.sourceThreadId,
    includeChangedFiles: captured.includeChangedFiles,
    maxTurns: captured.maxTurns,
  });
  const previousTokens = captured.displayedPreview?.breakdown.totalTokens ?? null;
  const promptChanged =
    captured.displayedPreview !== null &&
    refreshedPreview.prompt !== captured.displayedPreview.prompt;
  const threadSwitched = activeThreadId !== captured.sourceThreadId;

  if (refreshedPreview.breakdown.severity === 'over') {
    return {
      action: 'blocked',
      promptChanged,
      threadSwitched,
      previousTokens,
      refreshedPreview,
      refreshedCtx,
      notice:
        refreshedPreview.breakdown.warning ??
        'Refreshed context exceeds the token window; trim turns or files before asking.',
    };
  }

  if (promptChanged || threadSwitched) {
    const deltaText =
      previousTokens !== null
        ? `~${refreshedPreview.breakdown.totalTokens.toLocaleString('en-US')} tokens (was ~${previousTokens.toLocaleString('en-US')})`
        : `~${refreshedPreview.breakdown.totalTokens.toLocaleString('en-US')} tokens`;
    return {
      action: 'confirm',
      promptChanged,
      threadSwitched,
      previousTokens,
      refreshedPreview,
      refreshedCtx,
      notice: promptChanged
        ? `Thread context changed before sending: ${deltaText} (${refreshedPreview.breakdown.includedTurnCount} turns). Confirm to ask with this snapshot.`
        : `You switched threads while preparing this question (${deltaText}). Switch back and confirm to send.`,
    };
  }

  return {
    action: 'dispatch',
    promptChanged: false,
    threadSwitched: false,
    previousTokens,
    refreshedPreview,
    refreshedCtx,
    notice: null,
  };
}
