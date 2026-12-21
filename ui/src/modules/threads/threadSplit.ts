// OT-03.18: Let users split unrelated questions out of one long conversation
// into a new sibling thread with clean lineage metadata and zero duplicate
// sends or mutations to in-flight turns.

export interface SplittableTurn {
  id: string;
  threadId: string;
  ordinal: number;
  role: 'user' | 'assistant';
  text: string;
  inFlight?: boolean;
  createdAt?: string | null;
}

export interface ConversationSplitPlan {
  sourceThreadId: string;
  sourceTitle: string;
  splitTitle: string;
  keptTurns: SplittableTurn[];
  extractedTurns: SplittableTurn[];
  blockedInFlightTurnIds: string[];
  includeOriginSummary: boolean;
  valid: boolean;
  validationError: string | null;
}

export interface SplitThreadSeed {
  title: string;
  originThreadId: string;
  extractedTurnIds: string[];
  initialPrompt: string;
  meta: {
    surface: 'threads';
    split_from: {
      thread_id: string;
      turn_ids: string[];
      title: string;
    };
  };
}

function deriveSplitTitle(turns: readonly SplittableTurn[], fallback: string): string {
  const firstUser = turns.find((t) => t.role === 'user' && t.text.trim());
  const source = (firstUser?.text ?? turns[0]?.text ?? fallback).replace(/\s+/g, ' ').trim();
  if (!source) return 'Split conversation';
  return source.length > 56 ? `${source.slice(0, 55).trimEnd()}…` : source;
}

/** Plan splitting selected turns out of `sourceThreadId`. Refuses splitting an
 *  in-flight turn so live replies remain attached to the original thread. */
export function planConversationSplit(params: {
  sourceThreadId: string;
  sourceTitle: string;
  turns: readonly SplittableTurn[];
  selectedTurnIds: readonly string[];
  customTitle?: string;
  includeOriginSummary?: boolean;
}): ConversationSplitPlan {
  const { sourceThreadId, sourceTitle, turns, selectedTurnIds } = params;
  const ownTurns = turns
    .filter((t) => t.threadId === sourceThreadId)
    .slice()
    .sort((a, b) => a.ordinal - b.ordinal);
  const selectedSet = new Set(selectedTurnIds);

  const extractedTurns: SplittableTurn[] = [];
  const keptTurns: SplittableTurn[] = [];
  const blockedInFlightTurnIds: string[] = [];

  for (const t of ownTurns) {
    if (selectedSet.has(t.id)) {
      if (t.inFlight) {
        blockedInFlightTurnIds.push(t.id);
        keptTurns.push(t);
      } else {
        extractedTurns.push(t);
      }
    } else {
      keptTurns.push(t);
    }
  }

  let validationError: string | null = null;
  if (extractedTurns.length === 0) {
    validationError = blockedInFlightTurnIds.length > 0
      ? 'Cannot split an in-flight turn — wait for the reply to finish first.'
      : 'Select at least one completed question or turn to split out.';
  } else if (keptTurns.length === 0) {
    validationError = 'Keep at least one turn in the original conversation.';
  }

  const splitTitle = params.customTitle?.trim() || deriveSplitTitle(extractedTurns, sourceTitle);

  return {
    sourceThreadId,
    sourceTitle,
    splitTitle,
    keptTurns,
    extractedTurns,
    blockedInFlightTurnIds,
    includeOriginSummary: params.includeOriginSummary !== false,
    valid: validationError === null,
    validationError,
  };
}

/** Build the new sibling thread seed from a valid ConversationSplitPlan.
 *  Never triggers a send on the source thread. */
export function buildSplitThreadSeed(plan: ConversationSplitPlan): SplitThreadSeed | null {
  if (!plan.valid || plan.extractedTurns.length === 0) return null;
  const headerLines = plan.includeOriginSummary
    ? [
        `Split from “${plan.sourceTitle}” (otto://thread/${encodeURIComponent(plan.sourceThreadId)}).`,
        'Continue this topic independently without altering the original conversation:',
        '',
      ]
    : [];

  const transcriptLines = plan.extractedTurns.map(
    (t) => `${t.role === 'user' ? 'User' : 'Assistant'} (turn #${t.ordinal}): ${t.text.trim()}`,
  );

  return {
    title: plan.splitTitle,
    originThreadId: plan.sourceThreadId,
    extractedTurnIds: plan.extractedTurns.map((t) => t.id),
    initialPrompt: [...headerLines, ...transcriptLines].join('\n'),
    meta: {
      surface: 'threads',
      split_from: {
        thread_id: plan.sourceThreadId,
        turn_ids: plan.extractedTurns.map((t) => t.id),
        title: plan.sourceTitle,
      },
    },
  };
}
