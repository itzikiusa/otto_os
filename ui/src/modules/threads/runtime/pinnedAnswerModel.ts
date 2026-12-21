// OT-03.15: Pure per-thread pinned-answer model so one assistant answer can be
// pinned beside the composer while drafting follow-ups, isolated strictly per
// threadId across sibling switches and late replies.

export interface PinnedAnswerRef {
  threadId: string;
  itemId: string;
  turnId: string | null;
  turnNumber: number | null;
  agentLabel: string;
  excerpt: string;
  fullText: string;
  pinnedAt: string;
  collapsed: boolean;
}

export interface PinnedAnswerRegistry {
  byThread: Record<string, PinnedAnswerRef>;
}

export function createPinnedAnswerRegistry(): PinnedAnswerRegistry {
  return { byThread: {} };
}

function excerptOf(raw: string, maxChars = 280): string {
  const clean = raw.replace(/\r\n?/g, '\n').trim();
  if (clean.length <= maxChars) return clean;
  return `${clean.slice(0, Math.max(1, maxChars - 1)).trimEnd()}…`;
}

/** Pin ONE answer for `threadId` (replaces any previous pin on the same thread
 *  without touching sibling threads). */
export function pinAnswerForThread(
  registry: PinnedAnswerRegistry,
  input: {
    threadId: string;
    itemId: string;
    turnId?: string | null;
    turnNumber?: number | null;
    agentLabel: string;
    text: string;
    pinnedAt?: string;
  },
): PinnedAnswerRegistry {
  const fullText = input.text.replace(/\r\n?/g, '\n').trim();
  if (!input.threadId || !input.itemId || !fullText) return registry;
  const next: PinnedAnswerRef = {
    threadId: input.threadId,
    itemId: input.itemId,
    turnId: input.turnId ?? null,
    turnNumber: input.turnNumber ?? null,
    agentLabel: input.agentLabel.trim() || 'Agent',
    excerpt: excerptOf(fullText),
    fullText,
    pinnedAt: input.pinnedAt ?? new Date().toISOString(),
    collapsed: false,
  };
  return {
    byThread: {
      ...registry.byThread,
      [input.threadId]: next,
    },
  };
}

export function unpinAnswerForThread(
  registry: PinnedAnswerRegistry,
  threadId: string,
): PinnedAnswerRegistry {
  if (!(threadId in registry.byThread)) return registry;
  const { [threadId]: _drop, ...rest } = registry.byThread;
  return { byThread: rest };
}

export function togglePinnedAnswerCollapsed(
  registry: PinnedAnswerRegistry,
  threadId: string,
): PinnedAnswerRegistry {
  const cur = registry.byThread[threadId];
  if (!cur) return registry;
  return {
    byThread: {
      ...registry.byThread,
      [threadId]: { ...cur, collapsed: !cur.collapsed },
    },
  };
}

export function getPinnedAnswer(
  registry: PinnedAnswerRegistry,
  threadId: string | null | undefined,
): PinnedAnswerRef | null {
  if (!threadId) return null;
  return registry.byThread[threadId] ?? null;
}

/** Quote the pinned answer into the thread's composer text (only when threadId matches). */
export function quotePinnedAnswerIntoDraft(
  pin: PinnedAnswerRef | null,
  targetThreadId: string,
  draftText: string,
): { applied: boolean; nextText: string } {
  if (!pin || pin.threadId !== targetThreadId) {
    return { applied: false, nextText: draftText };
  }
  const turnNote = pin.turnNumber != null ? ` (turn #${pin.turnNumber})` : '';
  const quoted = pin.excerpt
    .split('\n')
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n');
  const block = `Referring to ${pin.agentLabel}${turnNote}:\n${quoted}\n\n`;
  const prefix = draftText.trim() ? `${draftText.trimEnd()}\n\n` : '';
  return { applied: true, nextText: `${prefix}${block}` };
}
