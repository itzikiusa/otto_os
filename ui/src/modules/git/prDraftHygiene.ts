// Pass 5 PR Drafting, Authoring & Description Hygiene (pure TypeScript).
// Covers:
//   - OT-14.07: Detect references to closed issues in a generated description
//   - OT-14.08: Preserve manual PR edits when refreshing agent-drafted sections
//   - OT-14.11: Detect title references inconsistent with the linked task
//   - OT-14.27: Allow a user-selected drafting provider to summarize a large PR and list omitted files
import { parseMarkdownSections, renderMarkdownSections } from './prDraftSections.ts';
export * from './prDraftSections.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

// ── OT-14.07: Detect references to closed issues in a generated description ─

export type IssueLifecycleState = 'open' | 'closed' | 'done' | 'resolved' | 'merged' | 'unknown';

export interface KnownIssueRecord {
  /** Normalized key such as `#123`, `org/repo#123`, or `PROJ-456`. */
  key: string;
  state: IssueLifecycleState;
  title?: string;
  closedAt?: string | null;
  url?: string | null;
}

export interface ClosedIssueReferenceFinding {
  /** Exact matched token as written in the description (e.g. `Fixes #42` or `PROJ-99`). */
  rawMatch: string;
  /** Normalized issue key (`#42`, `PROJ-99`, `org/repo#42`). */
  issueKey: string;
  /** Whether the reference used an auto-closing keyword (`Fixes`, `Closes`, `Resolves`). */
  isClosingKeyword: boolean;
  closingKeyword: string | null;
  issueState: IssueLifecycleState;
  issueTitle: string | null;
  closedAt: string | null;
  /** Safe suggested replacement text (e.g. `Related to #42` or empty to remove). */
  suggestedReplacement: string;
  detail: string;
}

export interface ClosedIssueScanResult {
  revisionPin: RevisionPin;
  referencedKeys: string[];
  closedFindings: ClosedIssueReferenceFinding[];
  hasClosedReferences: boolean;
}

function stripCodeSpans(md: string): string {
  return md
    .replace(/```[\s\S]*?```/g, (m) => m.replace(/[^\n]/g, ' '))
    .replace(/`[^`\n]*`/g, (m) => ' '.repeat(m.length));
}

function normalizeIssueKey(raw: string): string {
  const t = raw.trim();
  if (/^#?\d+$/.test(t)) return `#${t.replace(/^#/, '')}`;
  if (/^[a-z0-9_.-]+\/[a-z0-9_.-]+#\d+$/i.test(t)) return t.toLowerCase();
  return t.toUpperCase();
}

function isClosedState(state: IssueLifecycleState): boolean {
  return state === 'closed' || state === 'done' || state === 'resolved' || state === 'merged';
}

const ISSUE_REF_RE =
  /(?:(?<kw>\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|ref(?:erence)?s?|relates?\s+to))\s*:?\s*)?(?<key>(?:[a-z0-9_.-]+\/[a-z0-9_.-]+)?#\d+|\b[A-Z][A-Z0-9]{1,9}-\d+\b)/gi;

const CLOSING_KW_RE = /^(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)$/i;

/** Extract unique normalized issue keys referenced outside code spans (OT-14.07). */
export function extractReferencedIssueKeys(description: string): string[] {
  const clean = stripCodeSpans(description);
  const keys = new Set<string>();
  for (const match of clean.matchAll(ISSUE_REF_RE)) {
    const rawKey = match.groups?.key;
    if (rawKey) keys.add(normalizeIssueKey(rawKey));
  }
  return [...keys];
}

/**
 * Resolve referenced GitHub (`#N`) and Jira (`KEY-N`) issue keys against their
 * respective trackers, separating known open/closed records from unavailable
 * lookups so CreatePr can accurately warn on closed issues and report
 * unavailable tracker lookups (OT-14.07).
 */
export async function resolveReferencedIssues(input: {
  keys: readonly string[];
  fetchGithubIssue?: (number: number) => Promise<{ state: string; title?: string | null; url?: string | null } | null>;
  fetchJiraIssue?: (key: string) => Promise<{ state: string; title?: string | null; url?: string | null } | null>;
}): Promise<{ knownIssues: KnownIssueRecord[]; unavailableKeys: string[] }> {
  const knownIssues: KnownIssueRecord[] = [];
  const unavailableKeys: string[] = [];
  const normState = (raw: string): IssueLifecycleState => {
    const s = raw.trim().toLowerCase();
    if (s === 'closed') return 'closed';
    if (s === 'done' || s === 'completed') return 'done';
    if (s === 'resolved') return 'resolved';
    if (s === 'merged') return 'merged';
    if (s === 'open' || s === 'opened' || s === 'to do' || s === 'in progress' || s === 'reopened') return 'open';
    return 'unknown';
  };
  await Promise.all(
    input.keys.map(async (raw) => {
      const key = normalizeIssueKey(raw);
      const ghMatch = /^#(\d+)$/.exec(key);
      if (ghMatch) {
        if (!input.fetchGithubIssue) {
          unavailableKeys.push(key);
          return;
        }
        try {
          const hit = await input.fetchGithubIssue(Number.parseInt(ghMatch[1], 10));
          if (!hit) {
            unavailableKeys.push(key);
            return;
          }
          knownIssues.push({
            key,
            state: normState(hit.state),
            title: hit.title ?? undefined,
            url: hit.url ?? null,
          });
        } catch {
          unavailableKeys.push(key);
        }
        return;
      }
      if (/^[A-Z][A-Z0-9]{1,9}-\d+$/.test(key)) {
        if (!input.fetchJiraIssue) {
          unavailableKeys.push(key);
          return;
        }
        try {
          const hit = await input.fetchJiraIssue(key);
          if (!hit) {
            unavailableKeys.push(key);
            return;
          }
          knownIssues.push({
            key,
            state: normState(hit.state),
            title: hit.title ?? undefined,
            url: hit.url ?? null,
          });
        } catch {
          unavailableKeys.push(key);
        }
        return;
      }
      unavailableKeys.push(key);
    }),
  );
  return { knownIssues, unavailableKeys: unavailableKeys.sort() };
}

/**
 * Scan a PR description (especially an agent-drafted description) for issue
 * references pointing to already-closed/resolved issues, pinned to `headSha`.
 */
export function detectClosedIssueReferences(
  description: string,
  knownIssues: readonly KnownIssueRecord[],
  headSha?: string | null,
): ClosedIssueScanResult {
  const pin = createRevisionPin(headSha);
  const byKey = new Map<string, KnownIssueRecord>();
  for (const issue of knownIssues) {
    byKey.set(normalizeIssueKey(issue.key), issue);
  }

  const clean = stripCodeSpans(description);
  const referencedKeys = new Set<string>();
  const closedFindings: ClosedIssueReferenceFinding[] = [];
  const seenFindingKey = new Set<string>();

  for (const match of clean.matchAll(ISSUE_REF_RE)) {
    const rawKey = match.groups?.key;
    if (!rawKey) continue;
    const kw = match.groups?.kw?.trim() ?? null;
    const key = normalizeIssueKey(rawKey);
    referencedKeys.add(key);

    const record = byKey.get(key);
    if (!record || !isClosedState(record.state)) continue;

    const dedupe = `${kw?.toLowerCase() ?? ''}:${key}`;
    if (seenFindingKey.has(dedupe)) continue;
    seenFindingKey.add(dedupe);

    const isClosing = kw !== null && CLOSING_KW_RE.test(kw);
    const suggestedReplacement = isClosing ? `Related to ${rawKey}` : '';
    closedFindings.push({
      rawMatch: match[0].trim(),
      issueKey: key,
      isClosingKeyword: isClosing,
      closingKeyword: kw,
      issueState: record.state,
      issueTitle: record.title ?? null,
      closedAt: record.closedAt ?? null,
      suggestedReplacement,
      detail: isClosing
        ? `${key} is already ${record.state}${record.title ? ` (“${record.title}”)` : ''}; using “${kw}” may re-link a finished issue.`
        : `${key} is already ${record.state}${record.title ? ` (“${record.title}”)` : ''}; confirm whether this reference is intentional.`,
    });
  }

  return {
    revisionPin: pin,
    referencedKeys: [...referencedKeys],
    closedFindings,
    hasClosedReferences: closedFindings.length > 0,
  };
}

export function applyClosedIssueFix(input: {
  description: string;
  finding: ClosedIssueReferenceFinding;
  mode: 'downgrade_to_related' | 'remove';
  revisionPin: RevisionPin;
  liveHeadSha: string | null | undefined;
}): { verdict: RevisionGuardVerdict; description: string; applied: boolean } {
  const verdict = evaluateRevisionPin(
    input.revisionPin,
    input.liveHeadSha,
    undefined,
    'updating closed issue reference',
  );
  if (!verdict.retainsIntendedRevision) {
    return { verdict, description: input.description, applied: false };
  }
  const replacement = input.mode === 'downgrade_to_related' ? input.finding.suggestedReplacement : '';
  const updated = input.description
    .replace(input.finding.rawMatch, replacement)
    .replace(/[ \t]{2,}/g, ' ')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
  return { verdict, description: updated, applied: true };
}

// ── OT-14.08: Preserve manual PR edits when refreshing agent-drafted sections ─

export type MergedSectionOutcome =
  | 'agent_refreshed'
  | 'manual_preserved'
  | 'manual_added_preserved'
  | 'agent_added'
  | 'conflict';

export interface MergedDraftSection {
  key: string;
  heading: string;
  outcome: MergedSectionOutcome;
  /** Chosen body after merge (for conflicts, defaults to keeping manual text until resolved). */
  body: string;
  manualBody: string | null;
  incomingAgentBody: string | null;
}

export interface PreserveManualRefreshResult {
  revisionPin: RevisionPin;
  verdict: RevisionGuardVerdict;
  mergedDescription: string;
  sections: MergedDraftSection[];
  preservedManualKeys: string[];
  refreshedAgentKeys: string[];
  conflictKeys: string[];
}

/**
 * 3-way section merge when refreshing an agent-drafted PR description:
 * - Untouched agent sections update cleanly to the new agent draft.
 * - Manually edited sections (where the new agent draft didn't change) and
 *   manually added sections are preserved verbatim.
 * - Sections edited by BOTH the user and the new agent draft are preserved as
 *   manual-first and explicitly flagged as `'conflict'` for user resolution.
 * - Also verifies whether a second head arrived between previous and new draft.
 */
export function refreshAgentDraftPreservingManualEdits(input: {
  previousAgentDraft: string;
  currentUserDraft: string;
  incomingAgentDraft: string;
  previousHeadSha: string;
  incomingHeadSha: string;
  liveHeadSha?: string | null;
}): PreserveManualRefreshResult {
  const pin = createRevisionPin(input.incomingHeadSha);
  const verdict = evaluateRevisionPin(
    createRevisionPin(input.previousHeadSha),
    input.liveHeadSha ?? input.incomingHeadSha,
    undefined,
    'refreshing agent-drafted sections',
  );

  const prevList = parseMarkdownSections(input.previousAgentDraft);
  const currList = parseMarkdownSections(input.currentUserDraft);
  const nextList = parseMarkdownSections(input.incomingAgentDraft);

  const prevMap = new Map(prevList.map((s) => [s.key, s]));
  const currMap = new Map(currList.map((s) => [s.key, s]));
  const nextMap = new Map(nextList.map((s) => [s.key, s]));

  // Preserve current user section ordering, then append brand-new agent sections.
  const orderedKeys: string[] = [];
  for (const s of currList) if (!orderedKeys.includes(s.key)) orderedKeys.push(s.key);
  for (const s of nextList) if (!orderedKeys.includes(s.key)) orderedKeys.push(s.key);

  const sections: MergedDraftSection[] = [];
  const preservedManualKeys: string[] = [];
  const refreshedAgentKeys: string[] = [];
  const conflictKeys: string[] = [];

  for (const key of orderedKeys) {
    const prev = prevMap.get(key) ?? null;
    const curr = currMap.get(key) ?? null;
    const next = nextMap.get(key) ?? null;

    if (curr && !prev && !next) {
      // Purely manual section added by the author.
      preservedManualKeys.push(key);
      sections.push({
        key,
        heading: curr.heading,
        outcome: 'manual_added_preserved',
        body: curr.body,
        manualBody: curr.body,
        incomingAgentBody: null,
      });
      continue;
    }

    if (!curr && next) {
      // Brand new section proposed by the refreshed agent draft.
      refreshedAgentKeys.push(key);
      sections.push({
        key,
        heading: next.heading,
        outcome: 'agent_added',
        body: next.body,
        manualBody: null,
        incomingAgentBody: next.body,
      });
      continue;
    }

    if (curr && !next) {
      // User kept/edited a section that the new agent draft omitted -> preserve user text!
      preservedManualKeys.push(key);
      sections.push({
        key,
        heading: curr.heading,
        outcome: 'manual_preserved',
        body: curr.body,
        manualBody: curr.body,
        incomingAgentBody: null,
      });
      continue;
    }

    if (curr && next) {
      const userEdited = prev ? curr.body !== prev.body : curr.body !== next.body;
      const agentChanged = prev ? next.body !== prev.body : true;

      if (!userEdited) {
        refreshedAgentKeys.push(key);
        sections.push({
          key,
          heading: next.heading || curr.heading,
          outcome: 'agent_refreshed',
          body: next.body,
          manualBody: null,
          incomingAgentBody: next.body,
        });
      } else if (!agentChanged || curr.body === next.body) {
        preservedManualKeys.push(key);
        sections.push({
          key,
          heading: curr.heading || next.heading,
          outcome: 'manual_preserved',
          body: curr.body,
          manualBody: curr.body,
          incomingAgentBody: next.body,
        });
      } else {
        // Both user and agent changed this section: default to keeping user's text and surface conflict.
        conflictKeys.push(key);
        preservedManualKeys.push(key);
        sections.push({
          key,
          heading: curr.heading || next.heading,
          outcome: 'conflict',
          body: curr.body,
          manualBody: curr.body,
          incomingAgentBody: next.body,
        });
      }
    }
  }

  return {
    revisionPin: pin,
    verdict,
    mergedDescription: renderMarkdownSections(sections),
    sections,
    preservedManualKeys,
    refreshedAgentKeys,
    conflictKeys,
  };
}

/**
 * Apply a single conflict resolution incrementally to `currentDescription` so
 * intervening manual edits to other sections (e.g. Testing) AND earlier
 * conflict resolutions are NEVER overwritten (OT-14.08).
 */
export function applyConflictResolutionToDescription(input: {
  currentDescription: string;
  mergeResult: PreserveManualRefreshResult;
  sectionKey: string;
  choice: 'keep_manual' | 'take_agent' | 'append_both';
}): { description: string; nextResult: PreserveManualRefreshResult } {
  const targetSection = input.mergeResult.sections.find((s) => s.key === input.sectionKey);
  if (!targetSection || targetSection.outcome !== 'conflict') {
    return { description: input.currentDescription, nextResult: input.mergeResult };
  }

  const currentSections = parseMarkdownSections(input.currentDescription);
  const currentTarget = currentSections.find((s) => s.key === input.sectionKey);
  const currentManualBody = currentTarget?.body ?? targetSection.manualBody ?? targetSection.body;

  let resolvedBody = currentManualBody;
  if (input.choice === 'take_agent' && targetSection.incomingAgentBody !== null) {
    resolvedBody = targetSection.incomingAgentBody;
  } else if (input.choice === 'append_both' && targetSection.incomingAgentBody !== null) {
    resolvedBody = currentManualBody
      ? `${currentManualBody}\n\n${targetSection.incomingAgentBody}`
      : targetSection.incomingAgentBody;
  }

  let replaced = false;
  const mergedCurrent = currentSections.map((s) => {
    if (s.key !== input.sectionKey) return s;
    replaced = true;
    return { ...s, body: resolvedBody };
  });
  if (!replaced) {
    mergedCurrent.push({
      key: targetSection.key,
      heading: targetSection.heading,
      body: resolvedBody,
    });
  }

  const nextOutcome: MergedSectionOutcome =
    input.choice === 'take_agent' ? 'agent_refreshed' : 'manual_preserved';
  const nextSections: MergedDraftSection[] = input.mergeResult.sections.map((s) =>
    s.key === input.sectionKey
      ? { ...s, outcome: nextOutcome, body: resolvedBody, manualBody: resolvedBody }
      : s,
  );
  const nextConflictKeys = input.mergeResult.conflictKeys.filter((k) => k !== input.sectionKey);
  const nextDescription = renderMarkdownSections(mergedCurrent);

  return {
    description: nextDescription,
    nextResult: {
      ...input.mergeResult,
      mergedDescription: nextDescription,
      sections: nextSections,
      conflictKeys: nextConflictKeys,
    },
  };
}

/** Resolve a single conflicted section from a section-preserving refresh. */
export function resolveMergedSectionConflict(
  result: PreserveManualRefreshResult,
  sectionKey: string,
  choice: 'keep_manual' | 'take_agent' | 'append_both',
  currentDescription?: string,
): string {
  if (currentDescription !== undefined) {
    return applyConflictResolutionToDescription({
      currentDescription,
      mergeResult: result,
      sectionKey,
      choice,
    }).description;
  }
  const updated = result.sections.map((s) => {
    if (s.key !== sectionKey || s.outcome !== 'conflict') return s;
    if (choice === 'take_agent' && s.incomingAgentBody !== null) {
      return { ...s, body: s.incomingAgentBody };
    }
    if (choice === 'append_both' && s.manualBody !== null && s.incomingAgentBody !== null) {
      return { ...s, body: `${s.manualBody}\n\n${s.incomingAgentBody}` };
    }
    return { ...s, body: s.manualBody ?? s.body };
  });
  return renderMarkdownSections(updated);
}

// ── OT-14.11: Detect title references inconsistent with the linked task ─────

export type TitleTaskConsistencyKind =
  | 'consistent'
  | 'mismatched_key'
  | 'missing_linked_key'
  | 'multiple_conflicting_keys'
  | 'no_linked_task';

export interface TitleTaskConsistencyResult {
  revisionPin: RevisionPin;
  kind: TitleTaskConsistencyKind;
  consistent: boolean;
  linkedTaskKey: string | null;
  linkedTaskSource: 'explicit' | 'branch' | 'description' | null;
  titleKeys: string[];
  suggestedTitle: string | null;
  headline: string;
  detail: string;
}

const TASK_KEY_PAT = /\b([A-Z][A-Z0-9]{1,9}-\d+)\b|#(\d+)\b/g;

function extractTaskKeys(text: string): string[] {
  const keys = new Set<string>();
  for (const m of text.matchAll(TASK_KEY_PAT)) {
    if (m[1]) keys.add(m[1].toUpperCase());
    else if (m[2]) keys.add(`#${m[2]}`);
  }
  return [...keys];
}

function extractBranchTaskKey(branch: string | null | undefined): string | null {
  if (!branch) return null;
  const jira = /\b([A-Za-z][A-Za-z0-9]{1,9}-\d+)\b/.exec(branch);
  if (jira) return jira[1].toUpperCase();
  const num = /(?:^|\/|-)(?:issue|gh|fix|feat|bug)[/-](\d+)\b/i.exec(branch);
  if (num) return `#${num[1]}`;
  return null;
}

/**
 * Check whether the PR title references the same task/issue key as the linked
 * task (explicit linked task ID, branch task key, or description closing ref).
 */
export function checkTitleTaskConsistency(input: {
  title: string;
  linkedTaskKey?: string | null;
  sourceBranch?: string | null;
  description?: string | null;
  headSha?: string | null;
}): TitleTaskConsistencyResult {
  const pin = createRevisionPin(input.headSha);
  const titleKeys = extractTaskKeys(input.title);

  let linkedKey: string | null = null;
  let linkedSource: TitleTaskConsistencyResult['linkedTaskSource'] = null;
  if (input.linkedTaskKey && input.linkedTaskKey.trim()) {
    linkedKey = normalizeIssueKey(input.linkedTaskKey);
    linkedSource = 'explicit';
  } else {
    const fromBranch = extractBranchTaskKey(input.sourceBranch);
    if (fromBranch) {
      linkedKey = fromBranch;
      linkedSource = 'branch';
    } else if (input.description) {
      const descKeys = extractTaskKeys(stripCodeSpans(input.description));
      if (descKeys.length === 1) {
        linkedKey = descKeys[0];
        linkedSource = 'description';
      }
    }
  }

  if (!linkedKey) {
    return {
      revisionPin: pin,
      kind: 'no_linked_task',
      consistent: true,
      linkedTaskKey: null,
      linkedTaskSource: null,
      titleKeys,
      suggestedTitle: null,
      headline: 'No linked task detected',
      detail: 'No explicit task key was linked to compare against the PR title.',
    };
  }

  const normalizedTitleKeys = titleKeys.map(normalizeIssueKey);
  const foreignKeys = normalizedTitleKeys.filter((k) => k !== linkedKey);
  const hasLinked = normalizedTitleKeys.includes(linkedKey);

  if (hasLinked && foreignKeys.length === 0) {
    return {
      revisionPin: pin,
      kind: 'consistent',
      consistent: true,
      linkedTaskKey: linkedKey,
      linkedTaskSource: linkedSource,
      titleKeys: normalizedTitleKeys,
      suggestedTitle: null,
      headline: `Title matches linked task ${linkedKey}`,
      detail: `The PR title references ${linkedKey}, consistent with the linked task.`,
    };
  }

  if (!hasLinked && foreignKeys.length > 0) {
    const firstForeign = titleKeys[0];
    const suggestedTitle = input.title.replace(firstForeign, linkedKey);
    return {
      revisionPin: pin,
      kind: 'mismatched_key',
      consistent: false,
      linkedTaskKey: linkedKey,
      linkedTaskSource: linkedSource,
      titleKeys: normalizedTitleKeys,
      suggestedTitle,
      headline: `Title references ${foreignKeys.join(', ')} instead of linked task ${linkedKey}`,
      detail: `The linked task (${linkedSource}) is ${linkedKey}, but the title cites ${foreignKeys.join(', ')}.`,
    };
  }

  if (hasLinked && foreignKeys.length > 0) {
    return {
      revisionPin: pin,
      kind: 'multiple_conflicting_keys',
      consistent: false,
      linkedTaskKey: linkedKey,
      linkedTaskSource: linkedSource,
      titleKeys: normalizedTitleKeys,
      suggestedTitle: input.title,
      headline: `Title mixes linked task ${linkedKey} with ${foreignKeys.join(', ')}`,
      detail: `Confirm whether ${foreignKeys.join(', ')} belongs in this PR title alongside ${linkedKey}.`,
    };
  }

  const trimmed = input.title.trim();
  const suggestedTitle = trimmed ? `${linkedKey}: ${trimmed}` : `${linkedKey}: `;
  return {
    revisionPin: pin,
    kind: 'missing_linked_key',
    consistent: false,
    linkedTaskKey: linkedKey,
    linkedTaskSource: linkedSource,
    titleKeys: [],
    suggestedTitle,
    headline: `Title omits linked task ${linkedKey}`,
    detail: `The linked task (${linkedSource}) is ${linkedKey}, which isn’t referenced in the PR title.`,
  };
}

export function applyTitleTaskAlignment(input: {
  consistency: TitleTaskConsistencyResult;
  liveHeadSha: string | null | undefined;
}): { verdict: RevisionGuardVerdict; title: string | null; applied: boolean } {
  const verdict = evaluateRevisionPin(
    input.consistency.revisionPin,
    input.liveHeadSha,
    undefined,
    'aligning PR title with linked task',
  );
  if (!verdict.retainsIntendedRevision || !input.consistency.suggestedTitle) {
    return { verdict, title: null, applied: false };
  }
  return { verdict, title: input.consistency.suggestedTitle, applied: true };
}

export * from './prDraftProviders.ts';
