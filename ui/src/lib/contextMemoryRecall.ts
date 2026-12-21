// Local recall rehearsal, search-term explainability, chained merge decision
// history, and transcript-derived correction proposals (OT-07.19, 20, 22, 23).
import { estimateTokens } from './contextMemoryTypes.ts';
import {
  extractMemoryLanguage,
  extractMemoryRepository,
  isCanonicalDecision,
  isExcludedFromInjection,
  normalizeLang,
  releaseHasLanded,
  type DecisionHistoryEntry,
  type TranscriptExcerptRef,
  type WorkspaceMemoryRecord,
} from './contextMemoryCurate.ts';
import { newId } from './id.ts';

// ── OT-07.20: Explain the search terms behind each recalled memory ──────────

export interface MatchedTermDetail {
  term: string;
  matchedIn: Array<'title' | 'body' | 'tags' | 'entities' | 'source_ref'>;
  weight: number;
  snippet: string | null;
}

export interface RecallExplanation {
  queryTerms: string[];
  matchedTerms: MatchedTermDetail[];
  unmatchedTerms: string[];
  coverageRatio: number;
  boostFactors: string[];
  summary: string;
}

export function tokenizeSearchTerms(query: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of query.split(/[^a-zA-Z0-9]+/)) {
    const term = raw.trim().toLowerCase();
    if (term.length < 2 || seen.has(term)) continue;
    seen.add(term);
    out.push(term);
  }
  return out;
}

function snippetAround(text: string, termLower: string): string | null {
  const idx = text.toLowerCase().indexOf(termLower);
  if (idx === -1) return null;
  const start = Math.max(0, idx - 32);
  const end = Math.min(text.length, idx + termLower.length + 48);
  return text.slice(start, end).replace(/\s+/g, ' ').trim();
}

export function explainRecallSearchTerms(
  query: string,
  memory: WorkspaceMemoryRecord,
): RecallExplanation {
  const queryTerms = tokenizeSearchTerms(query);
  const titleL = memory.title.toLowerCase();
  const bodyL = memory.body.toLowerCase();
  const tagsL = memory.tags.map((t) => t.toLowerCase());

  const matchedTerms: MatchedTermDetail[] = [];
  const unmatchedTerms: string[] = [];
  const tagOnlyTerms: string[] = [];

  for (const term of queryTerms) {
    const matchedIn: MatchedTermDetail['matchedIn'] = [];
    let weight = 0;
    if (titleL.includes(term)) {
      matchedIn.push('title');
      weight += 3;
    }
    if (bodyL.includes(term)) {
      matchedIn.push('body');
      weight += 1;
    }
    if (matchedIn.length === 0) {
      unmatchedTerms.push(term);
      if (tagsL.some((t) => t.includes(term))) {
        tagOnlyTerms.push(term);
      }
    } else {
      matchedTerms.push({
        term,
        matchedIn,
        weight,
        snippet: snippetAround(memory.body, term) ?? snippetAround(memory.title, term),
      });
    }
  }

  const coverageRatio = queryTerms.length === 0 ? 0 : matchedTerms.length / queryTerms.length;
  const boostFactors: string[] = [];
  if (isCanonicalDecision(memory)) boostFactors.push('canonical_decision');
  const lang = extractMemoryLanguage(memory);
  if (lang) boostFactors.push(`language:${lang}`);
  const repo = extractMemoryRepository(memory);
  if (repo) boostFactors.push(`repository:${repo}`);
  for (const t of tagOnlyTerms) boostFactors.push(`tag_only_unindexed:${t}`);

  const summary =
    matchedTerms.length === 0
      ? 'No retrieval term hits in title or body'
      : `Matched ${matchedTerms.length}/${queryTerms.length} terms: ${matchedTerms
          .map((m) => `'${m.term}' (${m.matchedIn.join('+')})`)
          .join(', ')}`;

  return { queryTerms, matchedTerms, unmatchedTerms, coverageRatio, boostFactors, summary };
}

// ── OT-07.19: Rehearse recall locally using a sample prompt (zero writes) ───

export interface RecallRehearsalRequest {
  workspaceId: string;
  prompt: string;
  viewer?: string | null;
  language?: string;
  repository?: string;
  tokenBudget?: number;
  k?: number;
  landedReleases?: string[];
  includeStale?: boolean;
}

export interface RehearsedMemoryHit {
  memoryId: string;
  workspaceId: string;
  title: string;
  score: number;
  estimatedTokens: number;
  includedInBudget: boolean;
  excludedReason: string | null;
  stale: boolean;
  canonical: boolean;
  explanation: RecallExplanation;
}

export interface RecallRehearsalResult {
  workspaceId: string;
  prompt: string;
  extractedTerms: string[];
  selected: RehearsedMemoryHit[];
  skipped: RehearsedMemoryHit[];
  totalTokensUsed: number;
  tokenBudget: number;
  renderedPreviewMd: string;
}

export function rehearseLocalRecall(
  memories: readonly WorkspaceMemoryRecord[],
  req: RecallRehearsalRequest,
): RecallRehearsalResult {
  const extractedTerms = tokenizeSearchTerms(req.prompt);
  const tokenBudget = req.tokenBudget && req.tokenBudget > 0 ? req.tokenBudget : 1_500;
  const k = req.k && req.k > 0 ? req.k : 10;
  const landed = req.landedReleases ?? [];
  const wantLang = req.language?.trim() ? normalizeLang(req.language) : null;
  const wantRepo = req.repository?.trim() ? req.repository.trim().toLowerCase() : null;

  const candidates: RehearsedMemoryHit[] = [];
  const skipped: RehearsedMemoryHit[] = [];

  for (const m of memories) {
    if (m.workspaceId !== req.workspaceId) continue;
    if (m.visibility !== 'shared' && (!req.viewer || m.createdBy !== req.viewer)) continue;

    const explanation = explainRecallSearchTerms(req.prompt, m);
    const estimatedTokens = estimateTokens(m.title) + estimateTokens(m.body) + 8;
    const canonical = isCanonicalDecision(m);
    let stale = m.state === 'stale';
    let excludedReason: string | null = null;

    if (!m.active) excludedReason = 'memory is inactive';
    else if (isExcludedFromInjection(m)) excludedReason = 'private scratch note excluded from injection';
    else if (m.state === 'quarantined') {
      stale = true;
      excludedReason = 'quarantined pending review';
    } else if (m.state === 'contradicted') {
      stale = true;
      excludedReason = 'contradicted by newer decision';
    } else if (stale && !req.includeStale) {
      excludedReason = 'marked stale';
    } else if (
      m.temporaryUntilRelease &&
      landed.some((rel) => releaseHasLanded(rel, m.temporaryUntilRelease!.untilRelease))
    ) {
      stale = true;
      excludedReason = `temporary decision expired when release ${m.temporaryUntilRelease.untilRelease} landed`;
    } else if (wantLang && extractMemoryLanguage(m) !== wantLang) {
      excludedReason = `filtered out by language (${wantLang})`;
    } else if (wantRepo && extractMemoryRepository(m) !== wantRepo) {
      excludedReason = `filtered out by repository (${wantRepo})`;
    } else if (extractedTerms.length > 0 && explanation.matchedTerms.length === 0) {
      excludedReason = 'no search terms matched';
    }

    const termScore = explanation.matchedTerms.reduce((acc, t) => acc + t.weight, 0);
    const score =
      termScore +
      explanation.coverageRatio * 2 +
      m.confidence * m.salience * 0.5 +
      (canonical ? 0.75 : 0);

    const hit: RehearsedMemoryHit = {
      memoryId: m.id,
      workspaceId: m.workspaceId,
      title: m.title,
      score,
      estimatedTokens,
      includedInBudget: false,
      excludedReason,
      stale,
      canonical,
      explanation,
    };

    if (excludedReason) skipped.push(hit);
    else candidates.push(hit);
  }

  candidates.sort((a, b) => b.score - a.score || a.memoryId.localeCompare(b.memoryId));

  const selected: RehearsedMemoryHit[] = [];
  let totalTokensUsed = 0;
  for (const hit of candidates) {
    if (selected.length >= k) {
      skipped.push({ ...hit, excludedReason: `exceeded top-k limit (${k})` });
      continue;
    }
    if (totalTokensUsed + hit.estimatedTokens > tokenBudget) {
      skipped.push({ ...hit, excludedReason: `exceeded token budget (${tokenBudget})` });
      continue;
    }
    totalTokensUsed += hit.estimatedTokens;
    selected.push({ ...hit, includedInBudget: true });
  }

  const renderedPreviewMd =
    selected.length === 0
      ? ''
      : `## Rehearsed Workspace Memory\n\n${selected
          .map((h) => `- **${h.title}** (${h.explanation.summary})`)
          .join('\n')}`;

  return {
    workspaceId: req.workspaceId,
    prompt: req.prompt,
    extractedTerms,
    selected,
    skipped,
    totalTokensUsed,
    tokenBudget,
    renderedPreviewMd,
  };
}

// ── OT-07.22: Keep decision history when merging equivalent notes ───────────

export function mergeEquivalentNotesWithHistory(
  sources: readonly WorkspaceMemoryRecord[],
  input: { title: string; body: string; mergedBy: string },
): { merged: WorkspaceMemoryRecord; supersededIds: string[] } {
  if (sources.length < 2) {
    throw new Error('Merging requires at least two source notes');
  }
  const workspaceId = sources[0].workspaceId;
  if (sources.some((s) => s.workspaceId !== workspaceId)) {
    throw new Error('Cannot merge notes across different project workspaces');
  }

  const seen = new Set<string>();
  const history: DecisionHistoryEntry[] = [];
  const pushEntry = (e: DecisionHistoryEntry) => {
    const key = `${e.memoryId}@${e.version}`;
    if (seen.has(key)) return;
    seen.add(key);
    history.push(e);
  };

  for (const src of sources) {
    for (const prior of src.decisionHistory ?? []) pushEntry(prior);
    pushEntry({
      memoryId: src.id,
      title: src.title,
      body: src.body,
      version: src.version,
      state: src.state,
      createdBy: src.createdBy,
      createdAt: src.createdAt,
      updatedAt: src.updatedAt,
      sourceRef: src.sourceRef,
      canonical: isCanonicalDecision(src),
      temporaryUntilRelease: src.temporaryUntilRelease?.untilRelease,
    });
  }

  history.sort(
    (a, b) =>
      a.createdAt.localeCompare(b.createdAt) ||
      a.updatedAt.localeCompare(b.updatedAt) ||
      a.memoryId.localeCompare(b.memoryId),
  );

  const now = new Date().toISOString();
  const visibility = sources.every((s) => s.visibility === 'shared') ? 'shared' : 'private';
  const tags = Array.from(new Set(sources.flatMap((s) => s.tags)));
  const entities = Array.from(new Set(sources.flatMap((s) => s.entities)));
  const canonicalSource = sources.find((s) => s.canonical?.status === 'canonical')?.canonical;

  const merged: WorkspaceMemoryRecord = {
    id: newId(),
    workspaceId,
    recordType: 'item',
    kind: sources[0].kind,
    title: input.title.trim(),
    body: input.body.trim(),
    tags,
    entities,
    sourceKind: 'manual',
    sourceRef: sources[0].sourceRef,
    visibility,
    state: 'accepted',
    active: true,
    version: 1,
    confidence: sources[0].confidence,
    salience: sources[0].salience,
    createdBy: input.mergedBy,
    createdAt: now,
    updatedAt: now,
    accessCount: 0,
    language: sources[0].language,
    repository: sources[0].repository,
    canonical: canonicalSource,
    decisionHistory: history,
  };
  return { merged, supersededIds: sources.map((s) => s.id) };
}

// ── OT-07.23: Allow a reviewer to propose a correction from a transcript ────

export function proposeTranscriptCorrection(input: {
  workspaceId: string;
  reviewerId: string;
  targetMemory?: WorkspaceMemoryRecord | null;
  proposedTitle: string;
  proposedBody: string;
  rationale: string;
  transcriptRef: TranscriptExcerptRef;
  tags?: string[];
}): WorkspaceMemoryRecord {
  if (input.targetMemory && input.targetMemory.workspaceId !== input.workspaceId) {
    throw new Error('Target memory belongs to a different workspace');
  }
  if (!input.proposedBody.trim() || !input.transcriptRef.quote.trim()) {
    throw new Error('Transcript correction requires both proposed body and transcript quote');
  }
  const now = new Date().toISOString();
  const sourceRef = `session:${input.transcriptRef.sessionId}#turn-${input.transcriptRef.turnIndex}`;
  return {
    id: newId(),
    workspaceId: input.workspaceId,
    recordType: 'item',
    kind: input.targetMemory?.kind ?? 'decision',
    title: input.proposedTitle.trim(),
    body: input.proposedBody.trim(),
    tags: Array.from(new Set([...(input.tags ?? []), 'transcript-correction'])),
    entities: [],
    sourceKind: 'transcript',
    sourceRef,
    visibility: 'shared',
    state: 'suggested',
    active: true,
    version: 1,
    confidence: 0.9,
    salience: 0.9,
    createdBy: input.reviewerId,
    createdAt: now,
    updatedAt: now,
    accessCount: 0,
    transcriptCorrection: {
      proposalId: newId(),
      workspaceId: input.workspaceId,
      targetMemoryId: input.targetMemory?.id,
      reviewerId: input.reviewerId,
      rationale: input.rationale.trim(),
      transcriptRef: input.transcriptRef,
      status: 'pending',
      proposedAt: now,
    },
  };
}

export function acceptTranscriptCorrection(
  proposal: WorkspaceMemoryRecord,
  approverId: string,
  targetMemory?: WorkspaceMemoryRecord | null,
): { accepted: WorkspaceMemoryRecord; supersededTarget: WorkspaceMemoryRecord | null } {
  if (!proposal.transcriptCorrection) {
    throw new Error('Memory is not a transcript correction proposal');
  }
  const now = new Date().toISOString();
  const history = [...(targetMemory?.decisionHistory ?? [])];
  if (targetMemory) {
    history.push({
      memoryId: targetMemory.id,
      title: targetMemory.title,
      body: targetMemory.body,
      version: targetMemory.version,
      state: targetMemory.state,
      createdBy: targetMemory.createdBy,
      createdAt: targetMemory.createdAt,
      updatedAt: targetMemory.updatedAt,
      sourceRef: targetMemory.sourceRef,
      canonical: isCanonicalDecision(targetMemory),
      temporaryUntilRelease: targetMemory.temporaryUntilRelease?.untilRelease,
    });
  }
  const accepted: WorkspaceMemoryRecord = {
    ...proposal,
    state: 'accepted',
    updatedAt: now,
    decisionHistory: history.length > 0 ? history : proposal.decisionHistory,
    transcriptCorrection: {
      ...proposal.transcriptCorrection,
      status: 'accepted',
      reviewedBy: approverId,
      reviewedAt: now,
    },
  };
  const supersededTarget = targetMemory
    ? { ...targetMemory, state: 'stale' as const, updatedAt: now }
    : null;
  return { accepted, supersededTarget };
}
