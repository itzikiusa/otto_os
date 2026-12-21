// Structured-thread Browser Ask draft attachment (OT-03.31):
// Binds the exact target structured thread ID and workspace boundary at
// capture time so switching focus preserves the original draft with its source
// URL and excerpt, and NEVER auto-sends or leaks to siblings or terminals.

import { addComposerContext, browserAskContext, type ComposerContext } from './composerContext.ts';
import type { BrowserAskDraftPayload, BrowserDraftTarget } from '../../../lib/browserPort.ts';

export type { BrowserAskDraftPayload, BrowserDraftTarget };

export interface BrowserDraftBuffer {
  text: string;
  context: ComposerContext[];
  flushSave?: () => void;
}

export interface AttachBrowserDraftDeps {
  activeWorkspaceId: string | null;
  isStructuredThread: (threadId: string) => boolean;
  threadWorkspaceId: (threadId: string) => string | null;
  getDraft: (threadId: string) => BrowserDraftBuffer;
  maxContextItems?: number;
}

export interface AttachBrowserDraftResult {
  attached: boolean;
  threadId: string;
  context?: ComposerContext;
  reason?: string;
}

/** Resolve which structured thread receives an in-progress Browser Ask draft.
 *  When the user starts drafting/selecting on a thread, `pinned` keeps that
 *  intended thread even if focus moves to a sibling — EXCEPT across a
 *  workspace switch, where stale workspace targets are strictly dropped. */
export function resolveCapturedDraftTarget(
  pinned: BrowserDraftTarget | null,
  current: BrowserDraftTarget | null,
  activeWorkspaceId: string | null,
): BrowserDraftTarget | null {
  if (pinned) {
    if (activeWorkspaceId && pinned.workspaceId && pinned.workspaceId !== activeWorkspaceId) {
      return current && (!current.workspaceId || current.workspaceId === activeWorkspaceId) ? current : null;
    }
    return pinned;
  }
  if (!current) return null;
  if (activeWorkspaceId && current.workspaceId && current.workspaceId !== activeWorkspaceId) return null;
  return current;
}

/** Attach Browser Ask context (source URL, excerpt, marks, optional question)
 *  strictly into the intended structured thread's draft. Never sends a prompt
 *  and never writes to sibling threads, terminals, or another workspace. */
export function attachBrowserAskToDraft(
  payload: BrowserAskDraftPayload,
  deps: AttachBrowserDraftDeps,
): AttachBrowserDraftResult {
  const targetId = payload.targetThreadId.trim();
  const url = payload.url.trim();
  if (!targetId) return { attached: false, threadId: '', reason: 'No target thread selected.' };
  if (!url) return { attached: false, threadId: targetId, reason: 'Open a page first.' };

  if (!deps.isStructuredThread(targetId)) {
    return { attached: false, threadId: targetId, reason: 'Target is not a structured thread.' };
  }

  const threadWs = deps.threadWorkspaceId(targetId);
  if (deps.activeWorkspaceId && payload.targetWorkspaceId && payload.targetWorkspaceId !== deps.activeWorkspaceId) {
    return { attached: false, threadId: targetId, reason: 'Workspace changed — browser context was not attached across workspaces.' };
  }
  if (deps.activeWorkspaceId && threadWs && threadWs !== deps.activeWorkspaceId) {
    return { attached: false, threadId: targetId, reason: 'Target thread belongs to another workspace.' };
  }
  if (payload.targetWorkspaceId && threadWs && payload.targetWorkspaceId !== threadWs) {
    return { attached: false, threadId: targetId, reason: 'Target thread workspace mismatch.' };
  }

  const draft = deps.getDraft(targetId);
  const ctx = browserAskContext({
    url,
    title: payload.title,
    excerpt: payload.excerpt,
    marks: payload.marks,
    pageText: payload.pageText,
  });

  const cap = deps.maxContextItems ?? 32;
  const existing = draft.context.find((c) => c.id === ctx.id);
  if (!existing && draft.context.length >= cap) {
    return { attached: false, threadId: targetId, reason: 'Message context full. Remove a context item before adding another.' };
  }

  draft.context = addComposerContext(draft.context, ctx);

  const q = payload.question.trim();
  if (q) {
    const current = draft.text.trimEnd();
    if (!current) {
      draft.text = q;
    } else if (current !== q && !current.endsWith(`\n${q}`)) {
      draft.text = `${current}\n\n${q}`;
    }
  }

  draft.flushSave?.();
  return { attached: true, threadId: targetId, context: ctx };
}
