// Runtime timeline message actions (OT-03.08, OT-03.18, OT-03.22, OT-03.29):
// - Click delegation for validated `otto://thread/<id>[?turn=<turnId>]` links
// - Split completed turn into a new sibling thread (preserving in-flight work)
// - Request reviewer clarification on a quoted result (attaching draft to source thread)

import type { ProviderTurn, TurnItem } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { requestTurnFocus } from '../../../lib/turnFocus';
import { activateThreadSourceLink, parseThreadSourceLink } from '../childQuoteRelay';
import { threads } from '../threadsStore.svelte';
import { reviewClarifications } from './reviewClarificationStore.svelte';
import { runtimeThreads } from './runtimeThreads.svelte';
import { buildRuntimeSplitPlan } from './timelineInsights';

const splittingKeys = new Set<string>();

/** Navigate to an `otto://thread/<id>[?turn=<turnId>]` source link using the
 *  thread-bound turn-focus coordinator so older turns outside the rendered
 *  window load history pages, expand folds, and scroll after mount (OT-03.08). */
export function navigateThreadSourceLink(
  href: string | null | undefined,
  deps: {
    selectThread: (threadId: string) => void;
    queueTurnFocus: (threadId: string, turnId: string) => unknown;
  } = {
    selectThread: (threadId) => threads.selectThread(threadId),
    queueTurnFocus: (threadId, turnId) => requestTurnFocus(threadId, turnId),
  },
): boolean {
  const parsed = parseThreadSourceLink(href);
  if (!parsed) return false;
  // Queue the turn-focus request BEFORE switching panes so an immediately or
  // asynchronously mounted RuntimeThread picks it up and loads older history if needed.
  if (parsed.turnId) deps.queueTurnFocus(parsed.threadId, parsed.turnId);
  return activateThreadSourceLink(href, {
    selectThread: deps.selectThread,
    // Handled authoritatively by `queueTurnFocus` + `runtimeTurnFocus`.
    focusTurn: undefined,
  });
}

/** Intercept clicks on internal `otto://thread/...` links inside rendered chat
 *  Markdown, navigating to the originating thread and focusing its turn even
 *  after sibling focus switches (OT-03.08, OT-03.29). */
export function handleThreadSourceLinkClick(e: MouseEvent): boolean {
  const target = e.target as Element | null;
  const anchor = target?.closest<HTMLAnchorElement>('a[href^="otto://thread/"]');
  if (!anchor) return false;
  const href = anchor.getAttribute('href');
  if (!parseThreadSourceLink(href)) return false;
  e.preventDefault();
  e.stopPropagation();
  return navigateThreadSourceLink(href);
}

/** Svelte action attaching delegated `otto://thread/...` link clicks cleanly
 *  without static-element onclick warnings. */
export function threadLinkClicks(node: HTMLElement): { destroy: () => void } {
  node.addEventListener('click', handleThreadSourceLinkClick);
  return {
    destroy() {
      node.removeEventListener('click', handleThreadSourceLinkClick);
    },
  };
}

/** Split a completed turn out of a long conversation into a new sibling thread
 *  with lineage metadata while leaving unrelated in-flight turns intact (OT-03.18). */
export async function splitTurnToSiblingThread(params: {
  sessionId: string;
  items: readonly TurnItem[];
  turns: readonly ProviderTurn[];
  selectedItemId: string;
}): Promise<string | null> {
  const key = `${params.sessionId}:${params.selectedItemId}`;
  if (splittingKeys.has(key)) return null;
  const source = runtimeThreads.get(params.sessionId);
  if (!source) return null;

  const { plan, seed } = buildRuntimeSplitPlan({
    sourceThreadId: params.sessionId,
    sourceTitle: source.title,
    items: params.items,
    turns: params.turns,
    selectedItemId: params.selectedItemId,
  });

  if (!plan.valid || !seed) {
    toasts.warn('Cannot split turn', plan.validationError ?? 'Select a completed turn to split out.');
    return null;
  }

  splittingKeys.add(key);
  try {
    const created = await runtimeThreads.start(source.workspace_id, {
      provider: source.provider,
      cwd: source.cwd,
      title: seed.title,
      prompt: seed.initialPrompt,
      model: source.model ?? null,
    });
    threads.selectThread(created.id, { split: true });
    toasts.info('Split into sibling thread', created.title);
    return created.id;
  } catch (e) {
    toastError('Couldn’t split conversation', e);
    return null;
  } finally {
    splittingKeys.delete(key);
  }
}

/** Prompt the reviewer for a targeted clarification question on a quoted result
 *  and attach the draft to the owning source thread without auto-sending (OT-03.22). */
export async function requestReviewClarification(params: {
  currentThreadId: string;
  sourceThreadId: string;
  sourceTurnId: string;
  quotedResult: string;
}): Promise<boolean> {
  const question = await confirmer.promptText(
    'Ask the source thread to clarify this quoted result. The draft is attached to that thread’s composer for review before sending.',
    {
      title: 'Request clarification',
      confirmLabel: 'Attach to draft',
      initial: '',
      placeholder: 'What needs clarification?',
      validate: (v) => (v.trim() ? null : 'Write a clarification question first'),
    },
  );
  if (!question?.trim()) return false;

  const targetId = params.sourceThreadId || params.currentThreadId;
  const draft = runtimeDrafts.for(targetId);
  const res = reviewClarifications.requestAndAttach({
    targetThreadId: targetId,
    sourceThreadId: params.sourceThreadId,
    sourceTurnId: params.sourceTurnId,
    quotedResult: params.quotedResult,
    reviewerName: auth.me?.display_name?.trim() || auth.me?.username || 'Reviewer',
    question: question.trim(),
    draft,
  });
  if (!res.attached) {
    toasts.warn('Clarification not attached', res.reason ?? 'Already attached to draft.');
    return false;
  }
  toasts.info('Clarification draft attached', 'Review and send it from the source thread composer.');
  if (targetId !== params.currentThreadId) {
    threads.selectThread(targetId, { split: true });
  }
  return true;
}
