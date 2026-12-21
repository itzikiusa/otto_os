// Pure descendant directive & acknowledgement engine for Threads (OT-03.02).
// Issues versioned requirement updates to selected active descendants, tracks
// per-descendant adoption, automatically holds stale/incompatible results for
// review, and gates merge/accept until explicitly approved, re-run, or discarded.

import { newId } from '../../lib/id.ts';
import { plural } from '../../lib/plural.ts';
import {
  MAX_REVISIONS_PER_PARENT,
  compactPreview,
  directiveTag,
  type AdoptionBadgeInfo,
  type DeliveryOutcome,
  type DescendantAdoptionState,
  type DescendantDirective,
  type DescendantDirectiveEntry,
  type DescendantMergeGate,
  type DescendantSnapshot,
  type DescendantTurnSample,
  type DirectiveCounts,
  type DirectiveLedger,
  type IssueDirectiveInput,
  type ReconcileOptions,
} from './descendantDirectiveTypes.ts';

export {
  DIRECTIVE_LEDGER_STORAGE_KEY,
  createEmptyLedger,
  directiveTag,
  directivesForParent,
  formatDirectivePrompt,
  latestDirectiveForParent,
  loadDirectiveLedger,
  parseDirectiveLedger,
  saveDirectiveLedger,
  serializeDirectiveLedger,
  type AdoptionBadgeInfo,
  type DeliveryOutcome,
  type DescendantAdoptionState,
  type DescendantDirective,
  type DescendantDirectiveEntry,
  type DescendantMergeGate,
  type DescendantSnapshot,
  type DescendantTurnSample,
  type DirectiveCounts,
  type DirectiveDeliveryStatus,
  type DirectiveLedger,
  type IssueDirectiveInput,
  type ReconcileOptions,
  type ReviewHoldResolution,
} from './descendantDirectiveTypes.ts';

const DONE_STATUSES = new Set(['idle', 'ready', 'done', 'completed', 'closed', 'dormant']);

const INCOMPATIBLE_OUTPUT_PATTERNS: readonly RegExp[] = [
  /\b(?:cannot|can[\u0027\u2019]t|unable\s+to|won[\u0027\u2019]t|will\s+not|refus(?:e|es|ed|ing)\s+to|declin(?:e|es|ed|ing)(?:\s+to)?|reject(?:s|ed|ing)?)\s+(?:adopt|apply|satisfy|comply\s+with|meet|follow|switch|change|use|implement)\b/i,
  /\b(?:will\s+ignore|ignoring|ignored|ignore)\s+(?:this\s+)?(?:change|update|directive|requirement|rev(?:ision)?\s*#?\d+)\b/i,
  /\b(?:not|never)\s+(?:adopting|applying|following|switching\s+to|complying\s+with)\s+(?:this\s+)?(?:change|update|directive|requirement|rev(?:ision)?\s*#?\d+)\b/i,
  /\b(?:incompatible|conflicts?)\s+with\s+(?:rev(?:ision)?\s*#?\d+|directive|updated\s+requirement|new\s+requirement)/i,
  /\b(?:not\s+compatible|out\s+of\s+sync)\s+with\s+(?:rev(?:ision)?\s*#?\d+|directive|updated\s+requirement)/i,
  /\brequirement\s+conflict\b/i,
];

const POSITIVE_ACK_VERB_RE =
  /\b(?:adopted|adopting|acknowledged|acknowledging|applied|applying|confirmed|confirming|following|implemented|implementing|switched\s+to|switching\s+to|updated\s+to|will\s+(?:adopt|apply|follow))\b/i;

const DIRECTIVE_OBJECT_WORDS =
  '(?:(?:the|this|updated|new|corrected|latest)\\s+){0,3}(?:(?:directive|requirement|instruction|update|change|correction)\\s+)?';

/** Reconcile checkbox target selection without mutating state when membership is
 *  unchanged (prevents Svelte reactive effect update loops on deselect). */
export function reconcileSelectedTargetIds(
  liveIds: readonly string[],
  currentSelected: readonly string[],
  selectionTouched: boolean,
): string[] | null {
  const next = selectionTouched
    ? (() => {
        const liveSet = new Set(liveIds);
        return currentSelected.filter((id) => liveSet.has(id));
      })()
    : [...liveIds];
  if (next.length === currentSelected.length && next.every((id, idx) => id === currentSelected[idx])) {
    return null;
  }
  return next;
}

const NEGATION_BEFORE_ACK_RE =
  /\b(?:not|no|never|cannot|can[\u0027\u2019]t|won[\u0027\u2019]t|will\s+not|unable\s+to|refus(?:e|es|ed|ing)|ignor(?:e|es|ed|ing)|declin(?:e|es|ed|ing)|reject(?:s|ed|ing)?|skip(?:s|ped|ping)?|didn[\u0027\u2019]t|did\s+not|haven[\u0027\u2019]t|have\s+not|without)\s+(?:yet\s+|be\s+)?(?:adopted|adopting|adopt|acknowledged|acknowledging|acknowledge|applied|applying|apply|confirmed|confirming|confirm|following|follow|implemented|implementing|implement|switched|switching|switch|updated|updating|update)\b/i;

function parseIsoMs(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : null;
}

function updateDirectiveInLedger(
  ledger: DirectiveLedger,
  parentThreadId: string,
  directiveId: string,
  updater: (d: DescendantDirective) => DescendantDirective,
): DirectiveLedger {
  const list = ledger.byParent[parentThreadId];
  if (!list) return ledger;
  let changed = false;
  const nextList = list.map((d) => {
    if (d.directiveId !== directiveId) return d;
    const updated = updater(d);
    if (updated !== d) changed = true;
    return updated;
  });
  return changed ? { version: 1, byParent: { ...ledger.byParent, [parentThreadId]: nextList } } : ledger;
}

/** Issue a new versioned directive targeting selected active descendants. */
export function issueDescendantDirective(
  ledger: DirectiveLedger,
  input: IssueDirectiveInput,
): { ledger: DirectiveLedger; directive: DescendantDirective } {
  const cleanInstruction = input.instruction.trim();
  if (!cleanInstruction) throw new Error('Write an updated requirement or instruction first.');

  const existing = ledger.byParent[input.parentThreadId] ?? [];
  const prev = existing.length > 0 ? existing[existing.length - 1] : null;
  const revision = prev ? prev.revision + 1 : 1;
  const directiveId = input.directiveId?.trim() || `dir-${revision}-${newId().slice(0, 8)}`;
  const issuedAt = input.issuedAt ?? new Date().toISOString();
  const selectedSet = new Set(input.selectedIds);
  const entries: Record<string, DescendantDirectiveEntry> = {};
  const targetIds: string[] = [];

  for (const d of input.descendants) {
    const prevEntry = prev?.entries[d.id];
    const isSelected = selectedSet.has(d.id);
    if (isSelected) targetIds.push(d.id);
    entries[d.id] = {
      descendantId: d.id,
      title: d.title,
      provider: d.provider ?? null,
      selected: isSelected,
      state: isSelected ? 'pending' : 'skipped',
      adoptedRevision: prevEntry?.adoptedRevision ?? null,
      resultRevision: prevEntry?.resultRevision ?? prevEntry?.adoptedRevision ?? null,
      baselineTurnId: d.latestTurnId ?? null,
      observedTurnId: null,
      deliveryStatus: isSelected ? 'queued' : 'not_sent',
      deliveryError: null,
      heldForReview: false,
      holdReason: null,
      resolution: null,
      resolvedAt: null,
      updatedAt: issuedAt,
      evidencePreview: compactPreview(d.latestOutputText),
    };
  }

  for (const id of input.selectedIds) {
    if (entries[id]) continue;
    targetIds.push(id);
    const prevEntry = prev?.entries[id];
    entries[id] = {
      descendantId: id,
      title: prevEntry?.title ?? id,
      provider: prevEntry?.provider ?? null,
      selected: true,
      state: 'pending',
      adoptedRevision: prevEntry?.adoptedRevision ?? null,
      resultRevision: prevEntry?.resultRevision ?? null,
      baselineTurnId: null,
      observedTurnId: null,
      deliveryStatus: 'queued',
      deliveryError: null,
      heldForReview: false,
      holdReason: null,
      resolution: null,
      resolvedAt: null,
      updatedAt: issuedAt,
      evidencePreview: null,
    };
  }

  const directive: DescendantDirective = {
    directiveId,
    parentThreadId: input.parentThreadId,
    revision,
    instruction: cleanInstruction,
    issuedAt,
    supersedesDirectiveId: prev?.directiveId ?? null,
    targetIds,
    entries,
  };
  const nextList = [...existing, directive].slice(-MAX_REVISIONS_PER_PARENT);
  return { directive, ledger: { version: 1, byParent: { ...ledger.byParent, [input.parentThreadId]: nextList } } };
}

/** Record prompt delivery outcomes; failed deliveries are held for review automatically. */
export function recordDirectiveDelivery(
  ledger: DirectiveLedger,
  parentThreadId: string,
  directiveId: string,
  outcomes: readonly DeliveryOutcome[],
  nowIso = new Date().toISOString(),
): DirectiveLedger {
  const byId = new Map(outcomes.map((o) => [o.descendantId, o]));
  return updateDirectiveInLedger(ledger, parentThreadId, directiveId, (directive) => {
    let changed = false;
    const nextEntries = { ...directive.entries };
    for (const [id, entry] of Object.entries(directive.entries)) {
      const outcome = byId.get(id);
      if (!outcome || !entry.selected) continue;
      changed = true;
      if (outcome.ok) {
        nextEntries[id] = { ...entry, deliveryStatus: 'delivered', deliveryError: null, updatedAt: nowIso };
      } else {
        const err = outcome.error?.trim() || 'Descendant could not receive the updated instruction.';
        nextEntries[id] = {
          ...entry,
          state: 'diverged',
          deliveryStatus: 'failed',
          deliveryError: err,
          heldForReview: true,
          holdReason: `Couldn’t deliver rev ${directive.revision}: ${err}`,
          updatedAt: nowIso,
        };
      }
    }
    return changed ? { ...directive, entries: nextEntries } : directive;
  });
}

function mentionsRevision(text: string, revision: number, directiveId: string): boolean {
  if (text.includes(directiveId)) return true;
  return new RegExp(`\\b(?:rev(?:ision)?|directive)\\s*#?${revision}\\b`, 'i').test(text);
}

/** Genuine positive adoption must explicitly tie back to this directive/revision
 *  AND state unambiguous adoption of the directive/revision itself (not an
 *  unrelated object like "Confirmed document rev 2") without negation or refusal. */
export function hasPositiveAcknowledgement(text: string, revision: number, directiveId: string): boolean {
  const clean = text.trim();
  if (!clean) return false;
  if (!mentionsRevision(clean, revision, directiveId)) return false;
  if (defaultConflictReason(clean, revision) !== null) return false;
  if (NEGATION_BEFORE_ACK_RE.test(clean)) return false;
  if (directiveId && clean.includes(directiveId) && POSITIVE_ACK_VERB_RE.test(clean)) {
    return true;
  }
  const directTargetRe = new RegExp(
    `\\b(?:adopted|adopting|acknowledged|acknowledging|applied|applying|confirmed|confirming|following|implemented|implementing|switched\\s+to|switching\\s+to|updated\\s+to|will\\s+(?:adopt|apply|follow))\\s+${DIRECTIVE_OBJECT_WORDS}(?:rev(?:ision)?|directive)\\s*#?${revision}\\b`,
    'i',
  );
  if (directTargetRe.test(clean)) return true;
  // Also allow "<directive/rev N> ... (adopted|applied|acknowledged|implemented|confirmed)"
  // when rev N is the grammatical subject (e.g. "Rev 2 adopted", "Directive rev 2 is applied").
  const subjectTargetRe = new RegExp(
    `(?:^|[.!?;:\\n]\\s*)(?:(?:the|this|updated)\\s+)?(?:directive\\s+)?(?:rev(?:ision)?|directive)\\s*#?${revision}\\b[^.!?;\\n]{0,40}\\b(?:adopted|acknowledged|applied|implemented|confirmed|active|in\\s+effect)\\b`,
    'i',
  );
  return subjectTargetRe.test(clean);
}

function mentionedOlderRevision(text: string, currentRevision: number): number | null {
  let highestOlder: number | null = null;
  for (const m of text.matchAll(/\b(?:rev(?:ision)?|directive)\s*#?(\d+)\b/gi)) {
    const n = Number(m[1]);
    if (Number.isInteger(n) && n > 0 && n < currentRevision && (highestOlder === null || n > highestOlder)) {
      highestOlder = n;
    }
  }
  return highestOlder;
}

function defaultConflictReason(text: string, revision: number): string | null {
  for (const re of INCOMPATIBLE_OUTPUT_PATTERNS) {
    if (re.test(text)) return `Output reported a conflict with rev ${revision} — held for review.`;
  }
  return null;
}

function findTurnsAfterDirective(
  turns: readonly DescendantTurnSample[],
  directive: DescendantDirective,
): { injectedIndex: number; postTurn: DescendantTurnSample | null; latestAssistant: DescendantTurnSample | null } {
  const tag = directiveTag(directive);
  let injectedIndex = -1;
  let latestAssistant: DescendantTurnSample | null = null;
  for (let i = 0; i < turns.length; i++) {
    const t = turns[i];
    if (t.role === 'assistant') latestAssistant = t;
    if (t.role === 'user' && (t.text.includes(tag) || t.text.includes(directive.directiveId))) injectedIndex = i;
  }
  let postTurn: DescendantTurnSample | null = null;
  if (injectedIndex >= 0) {
    // Bind strictly to the assistant reply to this directive turn; NEVER cross
    // into an intervening unrelated user exchange later in the conversation.
    for (let i = injectedIndex + 1; i < turns.length; i++) {
      const t = turns[i];
      if (t.role === 'user') break;
      if (t.role === 'assistant' && t.text.trim().length > 0) {
        postTurn = t;
      }
    }
  }
  return { injectedIndex, postTurn, latestAssistant };
}

function makeHeld(
  entry: DescendantDirectiveEntry,
  snap: DescendantSnapshot,
  state: 'diverged' | 'incompatible',
  reason: string,
  turnId: string | null,
  resultRevision: number | null,
  preview: string | null,
  nowIso: string,
): DescendantDirectiveEntry {
  return {
    ...entry,
    title: snap.title,
    provider: snap.provider ?? null,
    state,
    resultRevision,
    observedTurnId: turnId,
    heldForReview: true,
    holdReason: reason,
    resolution: null,
    resolvedAt: null,
    updatedAt: nowIso,
    evidencePreview: preview,
  };
}

function makeAcknowledged(
  entry: DescendantDirectiveEntry,
  snap: DescendantSnapshot,
  revision: number,
  turnId: string | null,
  preview: string | null,
  nowIso: string,
): DescendantDirectiveEntry {
  return {
    ...entry,
    title: snap.title,
    provider: snap.provider ?? null,
    state: 'acknowledged',
    adoptedRevision: revision,
    resultRevision: revision,
    observedTurnId: turnId,
    deliveryStatus: 'delivered',
    deliveryError: null,
    heldForReview: false,
    holdReason: null,
    resolution: null,
    resolvedAt: null,
    updatedAt: nowIso,
    evidencePreview: preview,
  };
}

/** Reconcile a directive's adoption state against live descendant snapshots. */
export function reconcileDirectiveWithSnapshots(
  ledger: DirectiveLedger,
  parentThreadId: string,
  directiveId: string,
  snapshots: readonly DescendantSnapshot[],
  opts: ReconcileOptions = {},
): DirectiveLedger {
  const nowIso = opts.nowIso ?? new Date().toISOString();
  const snapById = new Map(snapshots.map((s) => [s.id, s]));

  return updateDirectiveInLedger(ledger, parentThreadId, directiveId, (directive) => {
    const issuedMs = parseIsoMs(directive.issuedAt);
    let changed = false;
    const nextEntries = { ...directive.entries };

    for (const [id, entry] of Object.entries(directive.entries)) {
      const snap = snapById.get(id);
      if (!snap) continue;
      const metaChanged = snap.title !== entry.title || (snap.provider ?? null) !== entry.provider;

      if (!entry.selected || entry.resolution === 'approved' || entry.resolution === 'discarded') {
        if (metaChanged) {
          changed = true;
          nextEntries[id] = { ...entry, title: snap.title, provider: snap.provider ?? null };
        }
        continue;
      }

      const turns = snap.turns ?? [];
      const { injectedIndex, postTurn, latestAssistant } = findTurnsAfterDirective(turns, directive);
      const latestTurnId = snap.latestTurnId ?? latestAssistant?.turnId ?? null;
      const latestTurnAt = snap.latestTurnAt ?? latestAssistant?.completedAt ?? null;
      const latestOutput = (snap.latestOutputText ?? latestAssistant?.text ?? '').trim();
      const preview = compactPreview(postTurn?.text ?? latestOutput) ?? entry.evidencePreview;

      const isDone = DONE_STATUSES.has(snap.status);

      if (postTurn) {
        const conflict = opts.detectConflict?.(directive, snap, postTurn.text) ?? defaultConflictReason(postTurn.text, directive.revision);
        if (conflict) {
          if (
            entry.state !== 'incompatible' ||
            !entry.heldForReview ||
            entry.observedTurnId !== postTurn.turnId ||
            entry.holdReason !== conflict ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeHeld(entry, snap, 'incompatible', conflict, postTurn.turnId, entry.resultRevision, preview, nowIso);
          }
          continue;
        }
        const olderRev = !mentionsRevision(postTurn.text, directive.revision, directive.directiveId)
          ? mentionedOlderRevision(postTurn.text, directive.revision)
          : null;
        if (olderRev !== null) {
          const reason = `Result referenced rev ${olderRev} instead of rev ${directive.revision} — held for review.`;
          if (
            entry.state !== 'diverged' ||
            !entry.heldForReview ||
            entry.observedTurnId !== postTurn.turnId ||
            entry.resultRevision !== olderRev ||
            entry.holdReason !== reason ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeHeld(entry, snap, 'diverged', reason, postTurn.turnId, olderRev, preview, nowIso);
          }
          continue;
        }
        if (hasPositiveAcknowledgement(postTurn.text, directive.revision, directive.directiveId)) {
          if (
            entry.state !== 'acknowledged' ||
            entry.adoptedRevision !== directive.revision ||
            entry.observedTurnId !== postTurn.turnId ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeAcknowledged(entry, snap, directive.revision, postTurn.turnId, preview, nowIso);
          }
          continue;
        }
        // Post-directive reply lacked explicit positive acknowledgement:
        // hold for review once the turn completes, or keep pending while still working.
        if (isDone) {
          const reason = `Reply after rev ${directive.revision} did not positively acknowledge adoption — held for review.`;
          if (
            entry.state !== 'diverged' ||
            !entry.heldForReview ||
            entry.observedTurnId !== postTurn.turnId ||
            entry.holdReason !== reason ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeHeld(entry, snap, 'diverged', reason, postTurn.turnId, entry.resultRevision, preview, nowIso);
          }
        } else if (metaChanged || entry.evidencePreview !== preview || entry.observedTurnId !== postTurn.turnId) {
          changed = true;
          nextEntries[id] = {
            ...entry,
            title: snap.title,
            provider: snap.provider ?? null,
            observedTurnId: postTurn.turnId,
            evidencePreview: preview,
            updatedAt: nowIso,
          };
        }
        continue;
      }

      const hasNewTurn = Boolean(latestTurnId && latestTurnId !== entry.baselineTurnId);
      const latestTurnMs = parseIsoMs(latestTurnAt);
      const completedAfterIssued = issuedMs !== null && latestTurnMs !== null && latestTurnMs >= issuedMs;
      const canUseFallbackOutput =
        latestOutput.length > 0 &&
        (turns.length === 0 || injectedIndex >= 0) &&
        (hasNewTurn || completedAfterIssued);

      if (canUseFallbackOutput) {
        const conflict = opts.detectConflict?.(directive, snap, latestOutput) ?? defaultConflictReason(latestOutput, directive.revision);
        if (conflict) {
          if (
            entry.state !== 'incompatible' ||
            !entry.heldForReview ||
            entry.observedTurnId !== latestTurnId ||
            entry.holdReason !== conflict ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeHeld(entry, snap, 'incompatible', conflict, latestTurnId, entry.resultRevision, preview, nowIso);
          }
          continue;
        }
        // Preserve an active refusal hold across unrelated later exchanges until
        // an explicit rerun/directive injection receives direct adoption.
        if (
          !(entry.state === 'incompatible' && entry.heldForReview) &&
          hasPositiveAcknowledgement(latestOutput, directive.revision, directive.directiveId)
        ) {
          if (
            entry.state !== 'acknowledged' ||
            entry.adoptedRevision !== directive.revision ||
            entry.observedTurnId !== latestTurnId ||
            metaChanged
          ) {
            changed = true;
            nextEntries[id] = makeAcknowledged(entry, snap, directive.revision, latestTurnId, preview, nowIso);
          }
          continue;
        }
      }

      if (entry.state === 'acknowledged') {
        if (metaChanged) {
          changed = true;
          nextEntries[id] = { ...entry, title: snap.title, provider: snap.provider ?? null };
        }
        continue;
      }

      const olderRev = latestOutput ? mentionedOlderRevision(latestOutput, directive.revision) : null;
      const finishedStale =
        (turns.length > 0 && injectedIndex === -1 && (hasNewTurn || isDone)) ||
        (issuedMs !== null && latestTurnMs !== null && latestTurnMs < issuedMs && isDone) ||
        (olderRev !== null && (hasNewTurn || isDone)) ||
        (hasNewTurn && isDone && !hasPositiveAcknowledgement(latestOutput, directive.revision, directive.directiveId));

      if (finishedStale) {
        const staleRev = olderRev ?? entry.adoptedRevision ?? (directive.revision > 1 ? directive.revision - 1 : 0);
        const revDesc = staleRev > 0 ? `rev ${staleRev}` : 'pre-directive requirements';
        const reason = `Completed output against ${revDesc} before adopting rev ${directive.revision} — held for review.`;
        const resultRev = staleRev > 0 ? staleRev : null;
        if (
          entry.state !== 'diverged' ||
          !entry.heldForReview ||
          entry.observedTurnId !== latestTurnId ||
          entry.resultRevision !== resultRev ||
          entry.holdReason !== reason ||
          metaChanged
        ) {
          changed = true;
          nextEntries[id] = makeHeld(entry, snap, 'diverged', reason, latestTurnId, resultRev, preview, nowIso);
        }
        continue;
      }

      if (metaChanged) {
        changed = true;
        nextEntries[id] = { ...entry, title: snap.title, provider: snap.provider ?? null };
      }
    }

    return changed ? { ...directive, entries: nextEntries } : directive;
  });
}

/** Manually mark a descendant's adoption state or flag it incompatible. */
export function markDescendantAdoption(
  ledger: DirectiveLedger,
  parentThreadId: string,
  directiveId: string,
  descendantId: string,
  state: Exclude<DescendantAdoptionState, 'skipped'>,
  opts?: { reason?: string | null; evidencePreview?: string | null; nowIso?: string },
): DirectiveLedger {
  const nowIso = opts?.nowIso ?? new Date().toISOString();
  return updateDirectiveInLedger(ledger, parentThreadId, directiveId, (directive) => {
    const entry = directive.entries[descendantId];
    if (!entry) return directive;
    const isHeld = state === 'diverged' || state === 'incompatible';
    return {
      ...directive,
      entries: {
        ...directive.entries,
        [descendantId]: {
          ...entry,
          selected: true,
          state,
          adoptedRevision: state === 'acknowledged' ? directive.revision : entry.adoptedRevision,
          resultRevision: state === 'acknowledged' ? directive.revision : entry.resultRevision,
          heldForReview: isHeld,
          holdReason: isHeld
            ? (opts?.reason?.trim() || (state === 'incompatible'
              ? `Flagged incompatible with rev ${directive.revision} — held for review.`
              : `Output diverged from rev ${directive.revision} — held for review.`))
            : null,
          resolution: null,
          resolvedAt: null,
          updatedAt: nowIso,
          evidencePreview: opts?.evidencePreview !== undefined ? compactPreview(opts.evidencePreview) : entry.evidencePreview,
        },
      },
    };
  });
}

/** Resolve a held descendant result (`approve`, `rerun`, or `discard`). */
export function resolveHeldDescendant(
  ledger: DirectiveLedger,
  parentThreadId: string,
  directiveId: string,
  descendantId: string,
  action: 'approve' | 'rerun' | 'discard',
  nowIso = new Date().toISOString(),
): DirectiveLedger {
  return updateDirectiveInLedger(ledger, parentThreadId, directiveId, (directive) => {
    const entry = directive.entries[descendantId];
    if (!entry) return directive;
    const nextEntry: DescendantDirectiveEntry = action === 'approve'
      ? { ...entry, heldForReview: false, resolution: 'approved', resolvedAt: nowIso, updatedAt: nowIso }
      : action === 'rerun'
        ? {
            ...entry,
            state: 'pending',
            deliveryStatus: 'queued',
            deliveryError: null,
            heldForReview: false,
            holdReason: null,
            resolution: 'rerun_requested',
            resolvedAt: null,
            baselineTurnId: entry.observedTurnId ?? entry.baselineTurnId,
            updatedAt: nowIso,
          }
        : { ...entry, heldForReview: false, resolution: 'discarded', resolvedAt: nowIso, updatedAt: nowIso };
    return { ...directive, entries: { ...directive.entries, [descendantId]: nextEntry } };
  });
}

export function summarizeDirectiveCounts(directive: DescendantDirective | null | undefined): DirectiveCounts {
  const counts: DirectiveCounts = {
    targeted: 0, adopted: 0, pending: 0, heldForReview: 0,
    diverged: 0, incompatible: 0, skipped: 0, approved: 0, discarded: 0, total: 0,
  };
  if (!directive) return counts;
  for (const entry of Object.values(directive.entries)) {
    counts.total++;
    if (!entry.selected || entry.state === 'skipped') { counts.skipped++; continue; }
    counts.targeted++;
    if (entry.heldForReview) counts.heldForReview++;
    if (entry.resolution === 'approved') counts.approved++;
    else if (entry.resolution === 'discarded') counts.discarded++;
    if (entry.state === 'acknowledged') counts.adopted++;
    else if (entry.state === 'pending') counts.pending++;
    else if (entry.state === 'diverged') counts.diverged++;
    else if (entry.state === 'incompatible') counts.incompatible++;
  }
  return counts;
}

export function formatDirectiveSummaryLine(directive: DescendantDirective | null | undefined): string {
  if (!directive) return '';
  const c = summarizeDirectiveCounts(directive);
  const parts: string[] = [`${c.adopted}/${c.targeted} adopted`];
  if (c.pending > 0) parts.push(`${c.pending} pending`);
  if (c.heldForReview > 0) parts.push(`${c.heldForReview} held for review`);
  if (c.approved > 0) parts.push(`${c.approved} approved`);
  if (c.discarded > 0) parts.push(`${c.discarded} discarded`);
  if (c.skipped > 0) parts.push(`${c.skipped} skipped`);
  return parts.join(' · ');
}

export function evaluateDescendantMergeGate(
  directive: DescendantDirective | null | undefined,
  descendantId?: string,
): DescendantMergeGate {
  if (!directive) return { allowed: true, reason: null, heldIds: [], pendingIds: [], discardedIds: [] };
  const entries = descendantId
    ? (directive.entries[descendantId] ? [directive.entries[descendantId]] : [])
    : Object.values(directive.entries).filter((e) => e.selected);
  const heldIds: string[] = [];
  const pendingIds: string[] = [];
  const discardedIds: string[] = [];
  for (const e of entries) {
    if (!e.selected) continue;
    if (e.heldForReview) heldIds.push(e.descendantId);
    else if (e.resolution === 'discarded') discardedIds.push(e.descendantId);
    else if (e.state === 'pending') pendingIds.push(e.descendantId);
  }
  if (heldIds.length > 0) {
    return {
      allowed: false,
      reason: `${plural(heldIds.length, 'descendant result')} held for review against rev ${directive.revision}. Approve, re-run, or discard before merging.`,
      heldIds, pendingIds, discardedIds,
    };
  }
  if (descendantId && discardedIds.length > 0) {
    return {
      allowed: false,
      reason: `This descendant’s stale result was discarded. Re-run with rev ${directive.revision} to produce a mergeable result.`,
      heldIds, pendingIds, discardedIds,
    };
  }
  if (pendingIds.length > 0) {
    return {
      allowed: false,
      reason: `${plural(pendingIds.length, 'descendant')} still awaiting adoption of rev ${directive.revision}.`,
      heldIds, pendingIds, discardedIds,
    };
  }
  return { allowed: true, reason: null, heldIds, pendingIds, discardedIds };
}

export function canMergeDescendant(directive: DescendantDirective | null | undefined, descendantId: string): boolean {
  return evaluateDescendantMergeGate(directive, descendantId).allowed;
}

export function adoptionBadgeInfo(entry: DescendantDirectiveEntry, currentRevision: number): AdoptionBadgeInfo {
  if (!entry.selected || entry.state === 'skipped') {
    return { tone: 'neutral', label: 'Skipped', statusKey: 'skipped', hint: `Not selected for rev ${currentRevision}.` };
  }
  if (entry.resolution === 'approved') {
    return { tone: 'ok', label: 'Approved', statusKey: 'approved', hint: `Held result explicitly approved by you for rev ${currentRevision}.` };
  }
  if (entry.resolution === 'discarded') {
    return { tone: 'neutral', label: 'Discarded', statusKey: 'discarded', hint: 'Stale result discarded; excluded from merge.' };
  }
  if (entry.state === 'acknowledged') {
    const rev = entry.adoptedRevision ?? currentRevision;
    return { tone: 'ok', label: `Adopted rev ${rev}`, statusKey: 'acknowledged', hint: `Adopted directive rev ${rev}.` };
  }
  if (entry.state === 'incompatible') {
    return { tone: 'bad', label: 'Held · Incompatible', statusKey: 'incompatible', hint: entry.holdReason ?? `Incompatible with rev ${currentRevision} — held for review.` };
  }
  if (entry.state === 'diverged') {
    const stale = entry.resultRevision ? `rev ${entry.resultRevision}` : 'stale';
    return { tone: 'warn', label: `Held · ${stale}`, statusKey: 'diverged', hint: entry.holdReason ?? `Diverged from rev ${currentRevision} — held for review.` };
  }
  return {
    tone: 'info',
    label: entry.resolution === 'rerun_requested' ? `Re-running rev ${currentRevision}` : 'Pending',
    statusKey: 'pending',
    hint: `Waiting for descendant to adopt rev ${currentRevision}.`,
  };
}
