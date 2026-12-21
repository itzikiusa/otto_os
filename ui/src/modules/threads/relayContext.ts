// Pure helpers for relaying decisions & recent output between linked threads:
// extracts the latest assistant output with its source turn provenance from a
// loaded transcript or runtime projection, pulls out explicit constraints,
// builds a compact preview for the relay card, and formats a structured,
// editable handoff draft for Otto's Message sheet.

import type { ProviderTurn, Turn, TurnItem } from '../../lib/api/types';
import { buildThreadSourceLink, diffLinkedExcerpt, type LinkedExcerptDiff } from './childQuoteRelay.ts';

export type RelayExcerptMode = 'lead' | 'last_paragraph';

function stripAnsi(raw: string): string {
  return raw
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
    .replace(/\r\n?/g, '\n');
}

export function relayContentVersion(turnId: string | null | undefined, rawText: string): string {
  const input = `${turnId ?? ''}\0${stripAnsi(rawText).trim()}`;
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return `v1-${input.length}-${(h >>> 0).toString(16).padStart(8, '0')}`;
}

export interface RelaySourceTurn {
  threadId?: string | null;
  threadTitle?: string | null;
  turnId: string | null;
  turnNumber: number | null;
  text: string;
}

/** Latest non-empty assistant turn (with source turn id & 1-based ordinal) from a loaded transcript. */
export function latestTranscriptDecision(
  turns: readonly Turn[],
  meta?: { threadId?: string | null; threadTitle?: string | null },
): RelaySourceTurn | null {
  let assistantOrdinal = 0;
  const ordinals = new Map<number, number>();
  for (let i = 0; i < turns.length; i++) {
    if (turns[i].role === 'assistant') ordinals.set(i, ++assistantOrdinal);
  }
  for (let i = turns.length - 1; i >= 0; i--) {
    const t = turns[i];
    if (t.role !== 'assistant') continue;
    const parts: string[] = [];
    for (const b of t.blocks) {
      if (b.kind === 'text') {
        const clean = stripAnsi(b.md).trim();
        if (clean) parts.push(clean);
      }
    }
    if (parts.length > 0) {
      return {
        threadId: meta?.threadId ?? null,
        threadTitle: meta?.threadTitle ?? null,
        turnId: t.id || null,
        turnNumber: ordinals.get(i) ?? i + 1,
        text: parts.join('\n\n'),
      };
    }
  }
  return null;
}

/** Latest non-empty assistant text block from a loaded transcript's turns. */
export function latestTranscriptAnswer(turns: readonly Turn[]): string {
  return latestTranscriptDecision(turns)?.text ?? '';
}

/** Latest non-empty assistant decision (with source turn id & ordinal) from a runtime projection. */
export function latestRuntimeDecision(
  projection: { items: readonly TurnItem[]; turns: readonly ProviderTurn[] } | null | undefined,
  meta?: { threadId?: string | null; threadTitle?: string | null },
): RelaySourceTurn | null {
  if (!projection) return null;
  const messages = projection.items.filter(
    (i): i is Extract<TurnItem, { type: 'assistant_message' }> =>
      !i.parent_item_id && i.type === 'assistant_message' && !!stripAnsi(i.text).trim(),
  );
  if (messages.length === 0) return null;
  const answeredTurnIds = new Set(messages.map((m) => m.turn_id));
  let latest: ProviderTurn | undefined;
  for (const t of projection.turns) {
    if ((!latest || t.ordinal > latest.ordinal) && answeredTurnIds.has(t.id)) latest = t;
  }
  const picked = latest ? messages.filter((m) => m.turn_id === latest!.id) : messages.slice(-1);
  const text = picked.map((m) => stripAnsi(m.text).trim()).filter(Boolean).join('\n\n');
  if (!text) return null;
  const turnId = latest?.id ?? picked[0]?.turn_id ?? null;
  const turnNumber = latest?.ordinal != null ? latest.ordinal : null;
  return {
    threadId: meta?.threadId ?? null,
    threadTitle: meta?.threadTitle ?? null,
    turnId,
    turnNumber,
    text,
  };
}

const CONSTRAINT_SECTION_RE = /^(?:#{1,6}\s*|\*{1,2})?(?:explicit\s+)?(?:constraints?|guardrails?|requirements?|non-?goals?|invariants?|boundaries|must\s+not|do\s+not)(?:\*{1,2})?\s*:?\s*$/i;
const CONSTRAINT_INLINE_SECTION_RE = /^(?:#{1,6}\s*|\*{1,2})?(?:explicit\s+)?(?:constraints?|guardrails?|requirements?|non-?goals?|invariants?|boundaries)(?:\*{1,2})?\s*:\s*(.+)$/i;
const CONSTRAINT_DIRECTIVE_RE = /^(?:(?:[-*•]|\d+[.)])\s+)?(?:\*{1,2})?(constraint|guardrail|must\s+not|must|do\s+not|don['’]t|never|avoid|keep|only|limit|scope|required|non-?goal)(?:\*{1,2})?\s*:\s*(.+)$/i;
const LIST_ITEM_RE = /^(?:[-*•]|\d+[.)])\s+(.+)$/;
const HEADING_RE = /^(?:#{1,6}\s+|\*{2}[^*]+\*{2}\s*:?$|[A-Z][A-Za-z0-9 /_-]{1,36}:\s*$)/;

function cleanConstraintLine(raw: string, maxLen = 180): string {
  const oneLine = raw.replace(/\s+/g, ' ').replace(/^\*{1,2}|\*{1,2}$/g, '').trim();
  if (!oneLine) return '';
  return oneLine.length > maxLen ? `${oneLine.slice(0, maxLen - 1).trimEnd()}…` : oneLine;
}

/** Extract explicit constraints from structured decision text without inventing
 *  or paraphrasing implicit prose. */
export function extractExplicitConstraints(raw: string, maxConstraints = 6): string[] {
  const clean = stripAnsi(raw);
  if (!clean.trim() || maxConstraints <= 0) return [];
  const lines = clean.split('\n');
  const out: string[] = [];
  const seen = new Set<string>();
  const push = (candidate: string): void => {
    if (out.length >= maxConstraints) return;
    const item = cleanConstraintLine(candidate);
    if (!item) return;
    const key = item.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    out.push(item);
  };

  let inSection = false;
  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (!trimmed) {
      inSection = false;
      continue;
    }
    if (CONSTRAINT_SECTION_RE.test(trimmed)) {
      inSection = true;
      continue;
    }
    const inlineSec = CONSTRAINT_INLINE_SECTION_RE.exec(trimmed);
    if (inlineSec) {
      inSection = false;
      for (const part of inlineSec[1].split(/\s*;\s*/)) push(part);
      continue;
    }
    const directive = CONSTRAINT_DIRECTIVE_RE.exec(trimmed);
    if (directive) {
      inSection = false;
      const label = directive[1].trim();
      const body = directive[2].trim();
      const keepVerb = /^(?:must|must\s+not|do\s+not|don['’]t|never|avoid|keep|only|limit)$/i.test(label);
      push(keepVerb ? `${label}: ${body}` : body);
      continue;
    }
    if (inSection) {
      const listMatch = LIST_ITEM_RE.exec(trimmed);
      if (listMatch) {
        push(listMatch[1]);
        continue;
      }
      if (HEADING_RE.test(trimmed)) {
        inSection = false;
      } else {
        push(trimmed);
      }
    }
  }
  return out;
}

export interface RelayProvenance {
  sourceThreadId?: string | null;
  sourceThreadTitle?: string | null;
  sourceTurnId?: string | null;
  sourceTurnNumber?: number | null;
  sourceLink?: string | null;
  omittedChars?: number;
  excerptMode?: RelayExcerptMode;
  contentVersion?: string | null;
  constraints?: readonly string[];
}

export interface RelayContextSummary {
  /** Cleaned excerpt suitable for quoting in a handoff message (capped). */
  snippet: string;
  /** Compact 1-line preview for the context badge. */
  preview: string;
  /** Total cleaned character count of the full source turn text. */
  totalChars: number;
  /** Exact character count omitted from `snippet` (0 when full text fits). */
  omittedChars: number;
  /** Final non-empty paragraph of the source turn (for conclusion/decision focus). */
  lastParagraph: string;
  /** True when the source turn has more than one paragraph. */
  hasMultipleParagraphs: boolean;
  /** Which slice mode produced `snippet`. */
  excerptMode: RelayExcerptMode;
  /** Navigable link (`otto://thread/<id>?turn=<turnId>`) to the exact source turn. */
  sourceLink: string | null;
  /** Stable version token of (sourceTurnId, full source text) for stale-source checks. */
  contentVersion: string;
  /** Source thread ID when captured from a structured/transcript turn. */
  sourceThreadId?: string | null;
  /** Source turn ID when available. */
  sourceTurnId?: string | null;
  /** Source turn ordinal / 1-based number when available. */
  sourceTurnNumber?: number | null;
  /** Explicit constraints extracted from the source turn (or attached manually). */
  constraints: string[];
}

export function mergeConstraints(
  extracted: readonly string[],
  extra?: readonly string[] | null,
  maxConstraints = 8,
): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const list of [extracted, extra ?? []]) {
    for (const raw of list) {
      if (out.length >= maxConstraints) return out;
      const item = cleanConstraintLine(raw);
      if (!item) continue;
      const key = item.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(item);
    }
  }
  return out;
}

/** Produce a bounded snippet, single-line preview, omitted char count, last
 *  paragraph, navigable source link, content version, and explicit constraints. */
export function summarizeRelayContext(
  raw: string,
  maxChars = 420,
  provenance?: Omit<RelayProvenance, 'sourceThreadTitle'>,
  opts?: { excerptMode?: RelayExcerptMode },
): RelayContextSummary | null {
  const clean = stripAnsi(raw).trim();
  if (!clean) return null;
  const paragraphs = clean
    .split(/\n\s*\n+/)
    .map((p) => p.trim())
    .filter(Boolean);
  const lastParagraph = paragraphs.length > 0 ? paragraphs[paragraphs.length - 1] : clean;
  const hasMultipleParagraphs = paragraphs.length > 1;
  const excerptMode: RelayExcerptMode = opts?.excerptMode ?? 'lead';

  let snippet: string;
  let omittedChars = 0;
  if (excerptMode === 'last_paragraph') {
    if (lastParagraph.length > maxChars) {
      const cut = lastParagraph.slice(0, Math.max(1, maxChars - 1)).trimEnd();
      snippet = `${cut}…`;
      omittedChars = Math.max(0, clean.length - cut.length);
    } else {
      snippet = lastParagraph;
      omittedChars = Math.max(0, clean.length - lastParagraph.length);
    }
  } else if (clean.length > maxChars) {
    const cut = clean.slice(0, Math.max(1, maxChars - 1)).trimEnd();
    snippet = `${cut}…`;
    omittedChars = Math.max(0, clean.length - cut.length);
  } else {
    snippet = clean;
    omittedChars = 0;
  }

  const previewSource = excerptMode === 'last_paragraph' ? lastParagraph : clean;
  const oneLine = previewSource.replace(/\s+/g, ' ');
  const preview = oneLine.length > 84 ? `${oneLine.slice(0, 81).trimEnd()}…` : oneLine;
  const constraints = mergeConstraints(extractExplicitConstraints(clean), provenance?.constraints);
  const sourceLink =
    provenance?.sourceLink ??
    (provenance?.sourceThreadId
      ? buildThreadSourceLink(provenance.sourceThreadId, provenance.sourceTurnId)
      : null);
  const contentVersion = relayContentVersion(provenance?.sourceTurnId, clean);

  return {
    snippet,
    preview,
    totalChars: clean.length,
    omittedChars,
    lastParagraph,
    hasMultipleParagraphs,
    excerptMode,
    sourceLink,
    contentVersion,
    ...(provenance?.sourceThreadId !== undefined ? { sourceThreadId: provenance.sourceThreadId } : {}),
    ...(provenance?.sourceTurnId !== undefined ? { sourceTurnId: provenance.sourceTurnId } : {}),
    ...(provenance?.sourceTurnNumber !== undefined ? { sourceTurnNumber: provenance.sourceTurnNumber } : {}),
    constraints,
  };
}

/** Compact metadata label for the relay preview ("Turn #3 · 2 constraints · 140 omitted"). */
export function formatRelayProvenanceBadge(
  summary: Pick<RelayContextSummary, 'sourceTurnId' | 'sourceTurnNumber' | 'constraints'> & {
    omittedChars?: number;
  },
): string {
  const parts: string[] = [];
  if (summary.sourceTurnNumber != null) parts.push(`Turn #${summary.sourceTurnNumber}`);
  else if (summary.sourceTurnId) parts.push(`Turn ${summary.sourceTurnId.slice(0, 12)}`);
  const n = summary.constraints?.length ?? 0;
  if (n > 0) parts.push(n === 1 ? '1 constraint' : `${n} constraints`);
  if (summary.omittedChars && summary.omittedChars > 0) parts.push(`${summary.omittedChars} chars omitted`);
  return parts.join(' · ');
}

/** Format a quoted handoff draft referencing the sender thread's decision,
 *  navigable source-turn link, omitted character count, and explicit constraints.
 *  Calling with two arguments preserves the simple quoted format for legacy callers. */
export function buildRelayWithOutputDraft(
  fromTitle: string,
  snippet: string,
  provenance?: RelayProvenance,
): string {
  const label = fromTitle.trim() || 'Previous thread';
  const quoted = snippet
    .trim()
    .split('\n')
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n');

  if (!provenance) {
    return `Context from “${label}”:\n${quoted}\n\n`;
  }

  const metaParts: string[] = [];
  if (provenance.sourceThreadId) metaParts.push(`thread ${provenance.sourceThreadId}`);
  if (provenance.sourceTurnNumber != null && provenance.sourceTurnId) {
    metaParts.push(`turn #${provenance.sourceTurnNumber} (${provenance.sourceTurnId})`);
  } else if (provenance.sourceTurnNumber != null) {
    metaParts.push(`turn #${provenance.sourceTurnNumber}`);
  } else if (provenance.sourceTurnId) {
    metaParts.push(`turn ${provenance.sourceTurnId}`);
  }

  const sourceLink =
    provenance.sourceLink ??
    (provenance.sourceThreadId
      ? buildThreadSourceLink(provenance.sourceThreadId, provenance.sourceTurnId)
      : null);
  const turnLabel =
    provenance.sourceTurnNumber != null
      ? `turn #${provenance.sourceTurnNumber}`
      : provenance.sourceTurnId
        ? `turn ${provenance.sourceTurnId}`
        : 'source';
  const sourceLine = sourceLink ? `\nSource: [${label} · ${turnLabel}](${sourceLink})` : '';
  const omittedNote =
    provenance.omittedChars && provenance.omittedChars > 0
      ? `\n*(${provenance.omittedChars} characters omitted${provenance.excerptMode === 'last_paragraph' ? ' — showing last paragraph' : ''})*`
      : '';

  const constraints = mergeConstraints([], provenance.constraints);
  const header = metaParts.length > 0
    ? `Decision from “${label}” (${metaParts.join(', ')}):`
    : `Decision from “${label}”:`;
  const constraintsBlock = constraints.length > 0
    ? `\n\nExplicit constraints:\n${constraints.map((c) => `- ${c}`).join('\n')}`
    : '';
  return `${header}${sourceLine}\n${quoted}${omittedNote}${constraintsBlock}\n\n`;
}

/** Compose a relay message from a separated source excerpt and author note,
 *  preserving multiline formatting without ever duplicating stale excerpts. */
export function composeRelayMessage(excerpt: string, authorNote: string): string {
  const cleanExcerpt = excerpt.replace(/\r\n?/g, '\n').trimEnd();
  const cleanNote = authorNote.replace(/\r\n?/g, '\n').trim();
  if (!cleanExcerpt) return cleanNote;
  if (!cleanNote) return `${cleanExcerpt}\n\n`;
  return `${cleanExcerpt}\n\n${cleanNote}`;
}

function collapseWs(s: string): string {
  return s.replace(/\s+/g, ' ').trim();
}

/** Extract any author note appended to an initial relay excerpt, tolerating
 *  both preserved multiline text AND whitespace-flattened single-line edits so
 *  the stale excerpt is NEVER re-appended as "Your edits" (OT-03.26). */
export function extractAuthorNoteFromRelay(oldInitial: string, editedText: string): string {
  const normOld = oldInitial.replace(/\r\n?/g, '\n');
  const normEdited = editedText.replace(/\r\n?/g, '\n');
  if (normEdited.trim() === normOld.trim()) return '';
  if (normOld && normEdited.startsWith(normOld)) {
    return normEdited.slice(normOld.length).trim();
  }
  const trimmedOld = normOld.trim();
  if (trimmedOld && normEdited.trimStart().startsWith(trimmedOld)) {
    const startIdx = normEdited.indexOf(trimmedOld);
    const prefix = normEdited.slice(0, startIdx).trim();
    const suffix = normEdited.slice(startIdx + trimmedOld.length).trim();
    return [prefix, suffix].filter(Boolean).join('\n\n');
  }
  // Single-line inputs flatten newlines into spaces; recover the appended note cleanly.
  const flatOld = collapseWs(normOld);
  const flatEdited = collapseWs(normEdited);
  if (flatOld && flatEdited.startsWith(flatOld)) {
    return flatEdited.slice(flatOld.length).trim();
  }
  return normEdited.trim();
}

/** Merge author edits made in the relay prompt sheet onto a refreshed source
 *  draft when the source turn updates while the sheet is open, preserving
 *  every author note/addition without duplicating the stale excerpt. */
export function mergeAuthorEditsWithRefreshedRelay(
  oldInitial: string,
  editedText: string,
  freshInitial: string,
): string {
  const normOld = oldInitial.replace(/\r\n?/g, '\n');
  const normEdited = editedText.replace(/\r\n?/g, '\n');
  const normFresh = freshInitial.replace(/\r\n?/g, '\n');
  if (normEdited.trim() === normOld.trim()) return normFresh;
  if (normOld && normEdited.startsWith(normOld)) {
    return `${normFresh}${normEdited.slice(normOld.length)}`;
  }
  const trimmedOld = normOld.trim();
  if (trimmedOld && normEdited.trimStart().startsWith(trimmedOld)) {
    const startIdx = normEdited.indexOf(trimmedOld);
    const prefix = normEdited.slice(0, startIdx);
    const suffix = normEdited.slice(startIdx + trimmedOld.length);
    const cleanSuffix = suffix.replace(/^\n+/, '');
    return `${prefix}${normFresh}${cleanSuffix}`;
  }
  const flatOld = collapseWs(normOld);
  const flatEdited = collapseWs(normEdited);
  if (flatOld && flatEdited.startsWith(flatOld)) {
    const note = flatEdited.slice(flatOld.length).trim();
    return composeRelayMessage(normFresh, note);
  }
  return `${normFresh.trimEnd()}\n\n--- Your edits ---\n${normEdited.trim()}\n`;
}

export interface RelaySourceSnapshotReading {
  turnId: string | null;
  turnNumber: number | null;
  contentVersion: string;
  rebuiltInitial: string;
}

/** Source-turn freshness guard carried through the relay message sheet. */
export interface RelaySourceGuard {
  sourceThreadId: string;
  sourceTurnId: string | null;
  sourceTurnNumber: number | null;
  contentVersion: string;
  /** Re-read the live source turn & rebuild the initial quoted block just before dispatch. */
  readCurrent: () => RelaySourceSnapshotReading | null;
}

export interface GuardedRelayChoiceOption {
  label: string;
  value: string;
  kind?: 'primary' | 'danger' | 'normal';
}

export interface RelayReviewModalInput {
  title: string;
  message: string;
  confirmLabel: string;
  excerpt: string;
  authorNote: string;
  placeholder: string;
  /** Present when the source excerpt changed while editing so the author can
   *  inspect line-level additions/removals before confirming (OT-03.26). */
  diff: LinkedExcerptDiff | null;
}

export interface RelayReviewModalResult {
  /** Author note kept separate from the multiline source excerpt. */
  authorNote: string;
  /** Final composed message to send (or null if cancelled). */
  composedText: string;
}

export interface GuardedRelayDeps {
  fromTitle: string;
  toLabel: string;
  all: boolean;
  broadcastCount: number;
  /** Preferred multiline review dialog keeping source excerpt and author note
   *  separate and rendering `diffLinkedExcerpt` on refresh (OT-03.26). */
  reviewRelay?: (opts: RelayReviewModalInput) => Promise<RelayReviewModalResult | null>;
  promptText: (
    message: string,
    opts: {
      title: string;
      confirmLabel: string;
      initial: string;
      placeholder: string;
      validate: (v: string) => string | null;
    },
  ) => Promise<string | null>;
  choose: (
    message: string,
    opts: { title: string; options: GuardedRelayChoiceOption[] },
  ) => Promise<{ value: string | null; remember: boolean }>;
  dispatch: (text: string) => Promise<boolean>;
}

/** Run the relay message sheet with live source-version verification.
 *  - Preserves multiline excerpts and separates author notes (OT-03.26).
 *  - Presents `diffLinkedExcerpt` when the source turn updates mid-edit.
 *  - Treats an unavailable source (`readCurrent() === null`) as unverified and
 *    requires a retry or explicit renewed confirmation before dispatch (OT-03.29). */
export async function runGuardedMessageRelay(
  initial: string,
  sourceGuard: RelaySourceGuard | undefined,
  deps: GuardedRelayDeps,
): Promise<boolean> {
  let currentInitial = initial.replace(/\r\n?/g, '\n');
  let authorNote = '';
  let draftText = currentInitial;
  let pendingDiff: LinkedExcerptDiff | null = null;
  let snapshotTurnId = sourceGuard?.sourceTurnId ?? null;
  let snapshotVersion = sourceGuard?.contentVersion ?? null;
  let sheetMessage = `Send a message from “${deps.fromTitle}” to ${deps.toLabel}.`;
  let sheetTitle = deps.all ? 'Message all open threads in this project' : 'Message thread';

  while (true) {
    let edited: string | null = null;
    if (deps.reviewRelay) {
      const reviewed = await deps.reviewRelay({
        title: sheetTitle,
        message: sheetMessage,
        confirmLabel: deps.all ? `Send to ${deps.broadcastCount}` : 'Send',
        excerpt: currentInitial,
        authorNote,
        placeholder: currentInitial
          ? 'Add an optional note or question for the receiving thread…'
          : 'Hand off context, ask it to check something…',
        diff: pendingDiff,
      });
      if (!reviewed) return false;
      authorNote = reviewed.authorNote;
      edited = reviewed.composedText;
    } else {
      edited = await deps.promptText(sheetMessage, {
        title: sheetTitle,
        confirmLabel: deps.all ? `Send to ${deps.broadcastCount}` : 'Send',
        initial: draftText,
        placeholder: 'Hand off context, ask it to check something…',
        validate: (v) => (v.trim() ? null : 'Write a message first'),
      });
    }
    if (!edited?.trim()) return false;

    if (!sourceGuard) {
      return deps.dispatch(edited);
    }

    const live = sourceGuard.readCurrent();
    if (live === null) {
      const unverified = await deps.choose(
        'The source output is currently unavailable (it may have been removed or disconnected) and could not be verified before sending. Refresh and check again, or explicitly confirm sending the unverified excerpt.',
        {
          title: 'Source turn unavailable before send',
          options: [
            { label: 'Recheck source', value: 'recheck', kind: 'primary' },
            { label: 'Send unverified draft anyway', value: 'send_unverified', kind: 'normal' },
          ],
        },
      );
      if (unverified.value === 'send_unverified') {
        return deps.dispatch(edited);
      }
      if (unverified.value === 'recheck') {
        if (!deps.reviewRelay) draftText = edited;
        sheetTitle = 'Source unverified — review before send';
        sheetMessage = `Couldn’t verify the source turn from “${deps.fromTitle}”. Confirm again to recheck or send to ${deps.toLabel}.`;
        continue;
      }
      return false;
    }

    const changed =
      live.contentVersion !== snapshotVersion || live.turnId !== snapshotTurnId;

    if (!changed) {
      return deps.dispatch(edited);
    }

    const diff = diffLinkedExcerpt(currentInitial, live.rebuiltInitial);
    const turnChanged = live.turnId !== snapshotTurnId;
    const changeSummary = turnChanged
      ? `The source thread moved to a newer turn${live.turnNumber != null ? ` (#${live.turnNumber})` : ''} while this message sheet was open (${diff.summary}).`
      : `The source turn output changed while this message sheet was open (${diff.summary}).`;
    const decision = await deps.choose(
      `${changeSummary} Review the refreshed preview (your note is preserved) or confirm sending your current draft as-is.`,
      {
        title: 'Source turn changed before send',
        options: [
          { label: 'Review refreshed preview', value: 'refresh', kind: 'primary' },
          { label: 'Send my draft as-is', value: 'send_as_is', kind: 'normal' },
        ],
      },
    );

    if (decision.value === 'send_as_is') {
      return deps.dispatch(edited);
    }
    if (decision.value === 'refresh') {
      if (deps.reviewRelay) {
        pendingDiff = diff;
        currentInitial = live.rebuiltInitial.replace(/\r\n?/g, '\n');
        draftText = composeRelayMessage(currentInitial, authorNote);
      } else {
        authorNote = extractAuthorNoteFromRelay(currentInitial, edited);
        draftText = mergeAuthorEditsWithRefreshedRelay(currentInitial, edited, live.rebuiltInitial);
        currentInitial = live.rebuiltInitial.replace(/\r\n?/g, '\n');
        pendingDiff = diff;
      }
      snapshotTurnId = live.turnId;
      snapshotVersion = live.contentVersion;
      sheetTitle = 'Review refreshed relay message';
      sheetMessage = `Updated source context from “${deps.fromTitle}” (${diff.summary}). Your note was preserved — confirm to send to ${deps.toLabel}.`;
      continue;
    }
    return false;
  }
}
