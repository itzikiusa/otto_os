// Reactive store & delivery bridge for Threads descendant directives (OT-03.02).
// Persists the revision ledger via safeJson + guarded storage, collects live
// snapshots from runtimeThreads / runtimeViews / transcript / ws.sessions,
// delivers versioned updates to selected descendants, and announces state edges.

import { announce } from '../../lib/announce.svelte';
import { api } from '../../lib/api/client';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { transcript } from '../../lib/stores/transcript.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import {
  directivesForParent,
  formatDirectivePrompt,
  formatDirectiveSummaryLine,
  issueDescendantDirective,
  latestDirectiveForParent,
  loadDirectiveLedger,
  markDescendantAdoption,
  reconcileDirectiveWithSnapshots,
  recordDirectiveDelivery,
  resolveHeldDescendant,
  saveDirectiveLedger,
  summarizeDirectiveCounts,
  type DeliveryOutcome,
  type DescendantAdoptionState,
  type DescendantDirective,
  type DescendantSnapshot,
  type DescendantTurnSample,
  type DirectiveLedger,
} from './descendantDirectives';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { runtimeViews } from './runtime/runtimeView.svelte';
import { anyThread } from './threadRelay';
import { delegatedParentId } from './threadsHelpers';
import { threads } from './threadsStore.svelte';

function runtimeTurnsOf(threadId: string): {
  turns: DescendantTurnSample[];
  latestTurnId: string | null;
  latestTurnAt: string | null;
  latestOutputText: string | null;
} {
  const proj = runtimeViews.projections[threadId];
  if (!proj) return { turns: [], latestTurnId: null, latestTurnAt: null, latestOutputText: null };

  const turnMeta = new Map(proj.turns.map((t) => [t.id, t]));
  const grouped = new Map<string, { role: 'user' | 'assistant'; parts: string[]; completedAt: string | null }>();
  const order: string[] = [];

  for (const item of proj.items) {
    if (item.parent_item_id) continue;
    if (item.type !== 'user_message' && item.type !== 'assistant_message') continue;
    const text = item.text?.trim();
    if (!text) continue;
    const role: 'user' | 'assistant' = item.type === 'user_message' ? 'user' : 'assistant';
    const key = `${item.turn_id}:${role}`;
    let slot = grouped.get(key);
    if (!slot) {
      const meta = item.turn_id ? turnMeta.get(item.turn_id) : undefined;
      slot = {
        role,
        parts: [],
        completedAt: meta?.completed_at ?? item.completed_at ?? item.updated_at ?? null,
      };
      grouped.set(key, slot);
      order.push(key);
    }
    slot.parts.push(text);
  }

  const turns: DescendantTurnSample[] = order.map((key) => {
    const slot = grouped.get(key)!;
    const turnId = key.slice(0, key.lastIndexOf(':'));
    return {
      turnId,
      role: slot.role,
      text: slot.parts.join('\n\n'),
      completedAt: slot.completedAt,
    };
  });

  const lastAssistant = [...turns].reverse().find((t) => t.role === 'assistant') ?? null;
  return {
    turns,
    latestTurnId: lastAssistant?.turnId ?? null,
    latestTurnAt: lastAssistant?.completedAt ?? null,
    latestOutputText: lastAssistant?.text ?? null,
  };
}

function transcriptTurnsOf(threadId: string): {
  turns: DescendantTurnSample[];
  latestTurnId: string | null;
  latestTurnAt: string | null;
  latestOutputText: string | null;
} {
  const conv = transcript.peek(threadId);
  if (!conv || conv.missed || conv.error || conv.unavailable) {
    return { turns: [], latestTurnId: null, latestTurnAt: null, latestOutputText: null };
  }
  const turns: DescendantTurnSample[] = [];
  for (const t of conv.turns) {
    if (t.role !== 'user' && t.role !== 'assistant') continue;
    const text = t.blocks
      .filter((b): b is Extract<typeof b, { kind: 'text' }> => b.kind === 'text')
      .map((b) => b.md.trim())
      .filter(Boolean)
      .join('\n\n');
    if (!text) continue;
    turns.push({ turnId: t.id, role: t.role, text, completedAt: t.ts ?? null });
  }
  const lastAssistant = [...turns].reverse().find((t) => t.role === 'assistant') ?? null;
  return {
    turns,
    latestTurnId: lastAssistant?.turnId ?? null,
    latestTurnAt: lastAssistant?.completedAt ?? null,
    latestOutputText: lastAssistant?.text ?? null,
  };
}

/** Collect active descendant snapshots (structured children + delegated workers)
 *  under `parentThreadId`, each included once. */
export function collectDescendantSnapshots(parentThreadId: string | null | undefined): DescendantSnapshot[] {
  if (!parentThreadId) return [];
  const out: DescendantSnapshot[] = [];
  const seen = new Set<string>([parentThreadId]);

  const rtChildren = [
    ...runtimeThreads.allChildrenOf(parentThreadId),
    ...runtimeThreads.group(parentThreadId).filter((r) => r.parent_id === parentThreadId),
  ];
  for (const rt of rtChildren) {
    if (seen.has(rt.id) || rt.status === 'closed') continue;
    seen.add(rt.id);
    const info = runtimeTurnsOf(rt.id);
    out.push({
      id: rt.id,
      title: rt.title || 'Subagent',
      provider: rt.provider,
      status: rt.status === 'idle' && rt.background_tasks?.length ? 'working' : rt.status,
      latestTurnId: info.latestTurnId,
      latestTurnAt: info.latestTurnAt ?? rt.last_active_at ?? null,
      latestOutputText: info.latestOutputText,
      turns: info.turns,
    });
  }

  for (const s of ws.sessions) {
    if (s.archived || seen.has(s.id) || delegatedParentId(s) !== parentThreadId) continue;
    seen.add(s.id);
    const info = s.meta?.runtime === 'structured' ? runtimeTurnsOf(s.id) : transcriptTurnsOf(s.id);
    out.push({
      id: s.id,
      title: s.title || 'Worker',
      provider: s.provider,
      status: ws.statusMap[s.id] ?? s.status,
      latestTurnId: info.latestTurnId,
      latestTurnAt: info.latestTurnAt,
      latestOutputText: info.latestOutputText,
      turns: info.turns,
    });
  }

  return out;
}

async function deliverPromptToDescendant(
  descendantId: string,
  text: string,
  parentThreadId: string,
): Promise<DeliveryOutcome> {
  try {
    if (runtimeThreads.get(descendantId)) {
      await runtimeThreads.prompt(descendantId, { text, delivery: 'queue' });
      return { descendantId, ok: true };
    }
    const terminalFrom = ws.getSession(parentThreadId);
    await api.post(`/sessions/${encodeURIComponent(descendantId)}/message`, {
      text,
      ...(terminalFrom ? { from_session_id: terminalFrom.id } : {}),
    });
    return { descendantId, ok: true };
  } catch (e) {
    return { descendantId, ok: false, error: loadErrorText(e) };
  }
}

class DescendantDirectivesStore {
  ledger = $state.raw<DirectiveLedger>(loadDirectiveLedger());

  private commit(next: DirectiveLedger): void {
    if (next === this.ledger) return;
    this.ledger = next;
    saveDirectiveLedger(next);
  }

  historyFor(parentThreadId: string | null | undefined): readonly DescendantDirective[] {
    return directivesForParent(this.ledger, parentThreadId);
  }

  latestFor(parentThreadId: string | null | undefined): DescendantDirective | null {
    return latestDirectiveForParent(this.ledger, parentThreadId);
  }

  reconcile(parentThreadId: string, snapshots: readonly DescendantSnapshot[]): void {
    const latest = latestDirectiveForParent(this.ledger, parentThreadId);
    if (!latest || snapshots.length === 0) return;
    const prevHeld = summarizeDirectiveCounts(latest).heldForReview;
    const next = reconcileDirectiveWithSnapshots(this.ledger, parentThreadId, latest.directiveId, snapshots);
    if (next === this.ledger) return;
    this.commit(next);
    const updated = latestDirectiveForParent(next, parentThreadId);
    const nextHeld = summarizeDirectiveCounts(updated).heldForReview;
    if (nextHeld > prevHeld && updated) {
      announce(
        `Directive rev ${updated.revision}: ${formatDirectiveSummaryLine(updated)}.`,
        { assertive: false },
      );
    }
  }

  async issue(opts: {
    parentThreadId: string;
    instruction: string;
    descendants: readonly DescendantSnapshot[];
    selectedIds: readonly string[];
  }): Promise<{ directive: DescendantDirective; deliveredCount: number; failedCount: number }> {
    const parentTitle = anyThread(opts.parentThreadId)?.title ?? null;
    const { ledger: issuedLedger, directive } = issueDescendantDirective(this.ledger, {
      parentThreadId: opts.parentThreadId,
      instruction: opts.instruction,
      descendants: opts.descendants,
      selectedIds: opts.selectedIds,
    });
    this.commit(issuedLedger);

    const prompt = formatDirectivePrompt(directive, parentTitle);
    const outcomes = await Promise.all(
      directive.targetIds.map((id) => deliverPromptToDescendant(id, prompt, opts.parentThreadId)),
    );
    const afterDelivery = recordDirectiveDelivery(
      this.ledger,
      opts.parentThreadId,
      directive.directiveId,
      outcomes,
    );
    this.commit(afterDelivery);

    const deliveredCount = outcomes.filter((o) => o.ok).length;
    const failedCount = outcomes.length - deliveredCount;
    const updated = latestDirectiveForParent(afterDelivery, opts.parentThreadId) ?? directive;

    if (deliveredCount > 0) {
      threads.recordLocalPeerEvent({
        kind: 'broadcast',
        fromSessionId: opts.parentThreadId,
        fromTitle: parentTitle ?? 'Parent thread',
        toSessionId: null,
        toTitle: `${plural(deliveredCount, 'descendant')} (rev ${directive.revision})`,
        summary: directive.instruction,
      });
    }

    announce(
      failedCount > 0
        ? `Issued directive rev ${directive.revision} to ${plural(deliveredCount, 'descendant')}; ${plural(failedCount, 'descendant')} held for review.`
        : `Issued directive rev ${directive.revision} to ${plural(deliveredCount, 'descendant')}.`,
    );

    return { directive: updated, deliveredCount, failedCount };
  }

  async resolveHold(
    parentThreadId: string,
    directiveId: string,
    descendantId: string,
    action: 'approve' | 'rerun' | 'discard',
  ): Promise<boolean> {
    const directive = this.historyFor(parentThreadId).find((d) => d.directiveId === directiveId);
    if (!directive) return false;
    const entry = directive.entries[descendantId];
    const next = resolveHeldDescendant(this.ledger, parentThreadId, directiveId, descendantId, action);
    this.commit(next);

    if (action === 'rerun') {
      const parentTitle = anyThread(parentThreadId)?.title ?? null;
      const prompt = formatDirectivePrompt(directive, parentTitle);
      const outcome = await deliverPromptToDescendant(descendantId, prompt, parentThreadId);
      const after = recordDirectiveDelivery(this.ledger, parentThreadId, directiveId, [outcome]);
      this.commit(after);
      announce(
        outcome.ok
          ? `Re-sent rev ${directive.revision} to ${entry?.title ?? 'descendant'}.`
          : `Couldn’t re-send rev ${directive.revision} to ${entry?.title ?? 'descendant'}; held for review.`,
      );
      return outcome.ok;
    }

    announce(
      action === 'approve'
        ? `Approved held result from ${entry?.title ?? 'descendant'}.`
        : `Discarded stale result from ${entry?.title ?? 'descendant'}.`,
    );
    return true;
  }

  markAdoption(
    parentThreadId: string,
    directiveId: string,
    descendantId: string,
    state: Exclude<DescendantAdoptionState, 'skipped'>,
    reason?: string,
  ): void {
    const next = markDescendantAdoption(this.ledger, parentThreadId, directiveId, descendantId, state, { reason });
    this.commit(next);
    const updated = this.historyFor(parentThreadId).find((d) => d.directiveId === directiveId);
    if (updated) {
      announce(`Directive rev ${updated.revision}: ${formatDirectiveSummaryLine(updated)}.`);
    }
  }
}

export const descendantDirectives = new DescendantDirectivesStore();
