// Reviewer precision analytics, escaped-defect correlation, lens cost per
// confirmed finding, concise unresolved-only maintainer briefs, and recurring
// component defects across releases (OT-15.15, OT-15.16, OT-15.17, OT-15.24,
// OT-15.25).

import type { RepoRule, ReviewAgentState } from '../../lib/api/types';
import { safeJsonParse } from '../../lib/safeJson.ts';
import {
  isConfirmedDecision,
  isUnresolvedDecision,
  normalizeFindingPath,
  normalizeSeverity,
  normalizeTriggerText,
  type AnchoredFindingRecord,
  type DiffSide,
  type FindingDecision,
} from './reviewFindingsModel.ts';
import { pathMatchesGlob, type RepoRuleDirective, type RepoRuleSpec } from './reviewGovernance.ts';

// ---------------------------------------------------------------------------
// OT-15.15 — Compare reviewer precision using adjudicated results
// ---------------------------------------------------------------------------

export interface ReviewerPrecisionRow {
  reviewer: string;
  lens: string;
  true_positives: number;
  false_positives: number;
  waived_count: number;
  unadjudicated_count: number;
  precision: number | null;
}

export function compareReviewerPrecision(
  findings: readonly AnchoredFindingRecord[],
): ReviewerPrecisionRow[] {
  const buckets = new Map<string, ReviewerPrecisionRow>();

  for (const f of findings) {
    const key = `${f.reviewer}\u0000${f.lens}`;
    let row = buckets.get(key);
    if (!row) {
      row = {
        reviewer: f.reviewer,
        lens: f.lens,
        true_positives: 0,
        false_positives: 0,
        waived_count: 0,
        unadjudicated_count: 0,
        precision: null,
      };
      buckets.set(key, row);
    }
    if (isConfirmedDecision(f.decision)) row.true_positives++;
    else if (f.decision === 'false_positive') row.false_positives++;
    else if (f.decision === 'waived') row.waived_count++;
    else row.unadjudicated_count++;
  }

  const rows = [...buckets.values()].map((r) => {
    const denom = r.true_positives + r.false_positives;
    return {
      ...r,
      precision: denom === 0 ? null : r.true_positives / denom,
    };
  });

  return rows.sort((a, b) => {
    const ap = a.precision ?? -1;
    const bp = b.precision ?? -1;
    if (bp !== ap) return bp - ap;
    if (b.true_positives !== a.true_positives) return b.true_positives - a.true_positives;
    const revCmp = a.reviewer.localeCompare(b.reviewer);
    return revCmp !== 0 ? revCmp : a.lens.localeCompare(b.lens);
  });
}

// ---------------------------------------------------------------------------
// OT-15.16 — Track missed defects later traced to reviewed changes
// ---------------------------------------------------------------------------

export interface ReviewedChangeRecord {
  review_id: string;
  revision: string;
  covered_paths: string[];
  omitted_paths?: string[];
}

export interface EscapedDefect {
  defect_id: string;
  issue_ref: string;
  introduced_in_revision: string;
  path: string;
  line: number;
  side: DiffSide;
  summary: string;
  severity: string;
  detected_at: string;
}

export type EscapedDefectCause =
  | 'missed_by_covered_review'
  | 'file_omitted_from_review'
  | 'prior_finding_dismissed'
  | 'unreviewed_revision';

export interface EscapedDefectTrace {
  defect: EscapedDefect;
  traced_review_id: string | null;
  cause: EscapedDefectCause;
  related_finding_id: string | null;
}

export function trackMissedDefects(
  defects: readonly EscapedDefect[],
  reviews: readonly ReviewedChangeRecord[],
  findings: readonly AnchoredFindingRecord[],
): EscapedDefectTrace[] {
  return defects.map((d) => {
    const normPath = normalizeFindingPath(d.path);
    const matchingReview = reviews.find(
      (r) => r.revision.trim() === d.introduced_in_revision.trim(),
    );
    const dismissed = findings.find(
      (f) =>
        f.revision.trim() === d.introduced_in_revision.trim() &&
        normalizeFindingPath(f.path) === normPath &&
        f.side === d.side &&
        Math.abs(f.line - d.line) <= 5 &&
        (f.decision === 'false_positive' || f.decision === 'waived'),
    );

    if (!matchingReview) {
      return {
        defect: { ...d },
        traced_review_id: null,
        cause: 'unreviewed_revision',
        related_finding_id: null,
      };
    }

    if (dismissed) {
      return {
        defect: { ...d },
        traced_review_id: matchingReview.review_id,
        cause: 'prior_finding_dismissed',
        related_finding_id: dismissed.id,
      };
    }

    const wasOmitted = (matchingReview.omitted_paths ?? []).some(
      (p) => normalizeFindingPath(p) === normPath,
    );
    return {
      defect: { ...d },
      traced_review_id: matchingReview.review_id,
      cause: wasOmitted ? 'file_omitted_from_review' : 'missed_by_covered_review',
      related_finding_id: null,
    };
  });
}

/** Resolve the revision an escaped defect belongs to based on its diff side:
 *  `old` side resolves to `reviewedBaseRevision` when present, `new` side to
 *  `reviewedRevision` (OT-15.16). */
export function resolveIncidentRevision(
  side: DiffSide,
  reviewedRevision: string,
  reviewedBaseRevision?: string | null,
): string {
  if (side === 'old' && reviewedBaseRevision?.trim()) {
    return reviewedBaseRevision.trim();
  }
  return reviewedRevision.trim();
}

/** Build reviewed-change records covering BOTH head and base revisions (when
 *  present) so old-side incidents match prior dismissed base findings (OT-15.16). */
export function buildReviewedChangeRecords(opts: {
  reviewId: string;
  reviewedRevision: string;
  reviewedBaseRevision?: string | null;
  diffPaths: readonly string[];
  omittedPaths: readonly string[];
  anchoredFindings: readonly AnchoredFindingRecord[];
}): ReviewedChangeRecord[] {
  const coveredPaths =
    opts.diffPaths.length > 0
      ? [...opts.diffPaths]
      : [...new Set(opts.anchoredFindings.map((f) => f.path).filter(Boolean))];
  const head = opts.reviewedRevision.trim();
  const base = opts.reviewedBaseRevision?.trim() || null;
  const out: ReviewedChangeRecord[] = [
    {
      review_id: opts.reviewId,
      revision: head,
      covered_paths: coveredPaths,
      omitted_paths: [...opts.omittedPaths],
    },
  ];
  if (base && base !== head) {
    out.push({
      review_id: opts.reviewId,
      revision: base,
      covered_paths: coveredPaths,
      omitted_paths: [...opts.omittedPaths],
    });
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-15.17 — Show review cost per confirmed finding by lens
// ---------------------------------------------------------------------------

export interface LensRunCost {
  lens: string;
  /** `null` (or `cost_known: false`) indicates cost data is unavailable —
   *  distinct from an actual measured/entered `0` cost (OT-15.17). */
  cost_usd: number | null;
  input_tokens: number | null;
  output_tokens: number | null;
  duration_ms: number;
  cost_known?: boolean;
}

export interface LensCostRow {
  lens: string;
  total_cost_usd: number;
  total_tokens: number;
  total_duration_ms: number;
  confirmed_findings: number;
  /** True iff measured or manually entered cost evidence exists for this lens. */
  cost_known: boolean;
  cost_per_confirmed_usd: number | null;
  tokens_per_confirmed: number | null;
  zero_confirmed_warning: boolean;
}

/** Combine live review agents with manually entered / measured lens costs.
 *  Agents without measured or entered cost evidence emit `cost_known: false`
 *  (never fabricating `$0.0000` — OT-15.17). */
export function buildEffectiveLensCosts(
  reviewAgents: readonly Pick<ReviewAgentState, 'lens' | 'name'>[],
  manualCosts: readonly LensRunCost[] = [],
): LensRunCost[] {
  const manualLenses = new Set(manualCosts.map((c) => c.lens.trim()));
  const reviewers = reviewAgents.length > 1 ? reviewAgents.slice(0, -1) : reviewAgents;
  const unknownDefaults: LensRunCost[] = [];
  const seenDefault = new Set<string>();
  for (const a of reviewers) {
    const lens = (a.lens || a.name || 'general').trim();
    if (!lens || manualLenses.has(lens) || seenDefault.has(lens)) continue;
    seenDefault.add(lens);
    unknownDefaults.push({
      lens,
      cost_usd: null,
      input_tokens: null,
      output_tokens: null,
      duration_ms: 0,
      cost_known: false,
    });
  }
  return [...manualCosts, ...unknownDefaults];
}

export function computeLensCostPerConfirmed(
  runs: readonly LensRunCost[],
  findings: readonly AnchoredFindingRecord[],
): LensCostRow[] {
  const byLens = new Map<string, LensCostRow & { _hasKnownCost: boolean; _hasKnownTokens: boolean }>();

  const ensure = (lens: string) => {
    let row = byLens.get(lens);
    if (!row) {
      row = {
        lens,
        total_cost_usd: 0,
        total_tokens: 0,
        total_duration_ms: 0,
        confirmed_findings: 0,
        cost_known: false,
        cost_per_confirmed_usd: null,
        tokens_per_confirmed: null,
        zero_confirmed_warning: false,
        _hasKnownCost: false,
        _hasKnownTokens: false,
      };
      byLens.set(lens, row);
    }
    return row;
  };

  for (const run of runs) {
    const row = ensure(run.lens);
    const knownCost =
      run.cost_known !== false &&
      typeof run.cost_usd === 'number' &&
      Number.isFinite(run.cost_usd);
    if (knownCost) {
      row._hasKnownCost = true;
      row.total_cost_usd += Math.max(0, run.cost_usd as number);
    }
    const inKnown = typeof run.input_tokens === 'number' && Number.isFinite(run.input_tokens);
    const outKnown = typeof run.output_tokens === 'number' && Number.isFinite(run.output_tokens);
    if (run.cost_known !== false && (inKnown || outKnown)) {
      row._hasKnownTokens = true;
      row.total_tokens += Math.max(0, run.input_tokens ?? 0) + Math.max(0, run.output_tokens ?? 0);
    }
    row.total_duration_ms += Math.max(0, run.duration_ms);
  }

  for (const f of findings) {
    if (isConfirmedDecision(f.decision)) {
      ensure(f.lens).confirmed_findings++;
    }
  }

  const rows: LensCostRow[] = [...byLens.values()].map(({ _hasKnownCost, _hasKnownTokens, ...r }) => {
    if (!_hasKnownCost) {
      return {
        ...r,
        cost_known: false,
        cost_per_confirmed_usd: null,
        tokens_per_confirmed:
          _hasKnownTokens && r.confirmed_findings > 0
            ? Math.floor(r.total_tokens / r.confirmed_findings)
            : null,
        zero_confirmed_warning: false,
      };
    }
    if (r.confirmed_findings === 0) {
      return {
        ...r,
        cost_known: true,
        cost_per_confirmed_usd: null,
        tokens_per_confirmed: null,
        zero_confirmed_warning: r.total_cost_usd > 0 || r.total_tokens > 0,
      };
    }
    return {
      ...r,
      cost_known: true,
      cost_per_confirmed_usd: Number((r.total_cost_usd / r.confirmed_findings).toFixed(6)),
      tokens_per_confirmed: _hasKnownTokens ? Math.floor(r.total_tokens / r.confirmed_findings) : null,
      zero_confirmed_warning: false,
    };
  });

  return rows.sort((a, b) => {
    const ac = a.cost_per_confirmed_usd ?? Number.POSITIVE_INFINITY;
    const bc = b.cost_per_confirmed_usd ?? Number.POSITIVE_INFINITY;
    if (ac !== bc) return ac - bc;
    return a.lens.localeCompare(b.lens);
  });
}

// ---------------------------------------------------------------------------
// OT-15.24 — Export a concise unresolved-only brief for maintainers
// ---------------------------------------------------------------------------

export interface UnresolvedBriefItem {
  finding_id: string;
  severity: string;
  path: string;
  line: number;
  side: DiffSide;
  revision: string;
  decision: FindingDecision;
  lens: string;
  summary: string;
}

export interface UnresolvedBrief {
  title: string;
  reviewed_revision: string;
  total_findings: number;
  omitted_resolved_count: number;
  items: UnresolvedBriefItem[];
  markdown: string;
}

const SEV_ORDER: Record<string, number> = {
  critical: 0,
  high: 1,
  medium: 2,
  low: 3,
  info: 4,
};

export function exportUnresolvedBrief(
  title: string,
  reviewedRevision: string,
  findings: readonly AnchoredFindingRecord[],
): UnresolvedBrief {
  const items: UnresolvedBriefItem[] = findings
    .filter((f) => isUnresolvedDecision(f.decision))
    .map((f) => ({
      finding_id: f.id,
      severity: normalizeSeverity(f.severity),
      path: normalizeFindingPath(f.path),
      line: f.line,
      side: f.side,
      revision: f.revision,
      decision: f.decision,
      lens: f.lens,
      summary: f.title.trim() || f.body.split('\n')[0]?.trim() || f.id,
    }))
    .sort((a, b) => {
      const sCmp = (SEV_ORDER[a.severity] ?? 5) - (SEV_ORDER[b.severity] ?? 5);
      if (sCmp !== 0) return sCmp;
      const pCmp = a.path.localeCompare(b.path);
      if (pCmp !== 0) return pCmp;
      if (a.line !== b.line) return a.line - b.line;
      const sideCmp = a.side.localeCompare(b.side);
      return sideCmp !== 0 ? sideCmp : a.finding_id.localeCompare(b.finding_id);
    });

  const omittedResolvedCount = findings.length - items.length;
  const lines = [
    `# ${title}`,
    '',
    `Reviewed revision: \`${reviewedRevision}\` · ${items.length} unresolved (${omittedResolvedCount} resolved/dismissed omitted)`,
    '',
  ];
  if (items.length === 0) {
    lines.push('No unresolved findings.');
  } else {
    for (const item of items) {
      lines.push(
        `- **[${item.severity}]** \`${item.path}:${item.line}\` (${item.side} side · rev \`${item.revision}\` · \`${item.decision}\` · ${item.lens}) — ${item.summary}`,
      );
    }
  }

  return {
    title,
    reviewed_revision: reviewedRevision,
    total_findings: findings.length,
    omitted_resolved_count: omittedResolvedCount,
    items,
    markdown: `${lines.join('\n')}\n`,
  };
}

// ---------------------------------------------------------------------------
// OT-15.25 — Surface recurring defects by component across releases
// ---------------------------------------------------------------------------

export interface ComponentRule {
  component: string;
  path_glob: string;
}

export interface ReleaseFindingRecord {
  release: string;
  /** Review ID that produced this snapshot row (enables repo-wide aggregation
   *  across multiple reviews and prevents retagging one review from double-counting — OT-15.25). */
  review_id?: string;
  finding: AnchoredFindingRecord;
}

export type DefectTrend = 'increasing' | 'stable' | 'decreasing';

export interface RecurringComponentDefect {
  component: string;
  defect_signature: string;
  distinct_releases: string[];
  total_occurrences: number;
  trend: DefectTrend;
  findings: AnchoredFindingRecord[];
}

export function repoReleaseHistoryKey(repoScope: string): string {
  return `otto.review.releases.v1.${repoScope.trim() || 'default'}`;
}

/** Replace any prior snapshot rows belonging to `reviewId` with the deduplicated
 *  snapshot for `(reviewId, release)`, keeping snapshots from all other reviews
 *  in the same repository intact (OT-15.25). */
export function upsertRepoReleaseSnapshot(
  existing: readonly ReleaseFindingRecord[],
  reviewId: string,
  release: string,
  findings: readonly AnchoredFindingRecord[],
): ReleaseFindingRecord[] {
  const rel = release.trim();
  const rid = reviewId.trim();
  const kept = existing.filter((r) => {
    if (rid && r.review_id) return r.review_id !== rid;
    // Legacy rows without review_id: deduplicate by same finding id & release
    return !findings.some((f) => f.id === r.finding.id && r.release === rel);
  });
  if (!rel) return kept;
  const seenIds = new Set<string>();
  const added: ReleaseFindingRecord[] = [];
  for (const f of findings) {
    if (seenIds.has(f.id)) continue;
    seenIds.add(f.id);
    added.push({
      release: rel,
      review_id: rid || undefined,
      finding: { ...f, release: rel },
    });
  }
  return [...kept, ...added];
}

export function loadRepoReleaseHistory(repoScope: string): ReleaseFindingRecord[] {
  try {
    if (typeof localStorage === 'undefined') return [];
    const parsed = safeJsonParse<unknown>(localStorage.getItem(repoReleaseHistoryKey(repoScope)), []);
    return Array.isArray(parsed) ? (parsed as ReleaseFindingRecord[]) : [];
  } catch {
    return [];
  }
}

export function saveRepoReleaseHistory(
  repoScope: string,
  records: readonly ReleaseFindingRecord[],
): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(repoReleaseHistoryKey(repoScope), JSON.stringify(records));
  } catch {
    // Non-fatal in private/quota-limited storage.
  }
}

function inferComponent(f: AnchoredFindingRecord, rules: readonly ComponentRule[]): string {
  if (f.component?.trim()) return f.component.trim();
  const norm = normalizeFindingPath(f.path);
  for (const r of rules) {
    if (pathMatchesGlob(norm, r.path_glob)) return r.component;
  }
  const segs = norm.split('/').filter(Boolean);
  if (segs.length >= 2 && ['crates', 'src', 'packages', 'services'].includes(segs[0])) {
    return segs[1];
  }
  return segs[0] ?? 'root';
}

export function surfaceRecurringComponentDefects(
  records: readonly ReleaseFindingRecord[],
  releaseOrder: readonly string[],
  componentRules: readonly ComponentRule[] = [],
): RecurringComponentDefect[] {
  const rank = new Map<string, number>();
  releaseOrder.forEach((rel, idx) => rank.set(rel, idx));

  // Deduplicate repeated observations:
  // - Same `(review_id, finding.id)` retagged to a newer release keeps ONLY its latest observation.
  // - Same `(release, finding.id)` is never counted twice.
  const latestByReviewFinding = new Map<string, ReleaseFindingRecord>();
  const deduped: ReleaseFindingRecord[] = [];
  for (const rec of records) {
    if (rec.review_id) {
      latestByReviewFinding.set(`${rec.review_id}\u0000${rec.finding.id}`, rec);
    } else {
      deduped.push(rec);
    }
  }
  const mergedRecords: ReleaseFindingRecord[] = [...deduped, ...latestByReviewFinding.values()];
  const seenGlobal = new Set<string>();
  const uniqueRecords: ReleaseFindingRecord[] = [];
  for (const rec of mergedRecords) {
    // Same finding ID cannot count as two different releases even without review_id
    const idKey = `${rec.finding.id}`;
    if (seenGlobal.has(idKey)) continue;
    seenGlobal.add(idKey);
    uniqueRecords.push(rec);
  }

  const groups = new Map<string, { component: string; sig: string; items: ReleaseFindingRecord[] }>();
  for (const rec of uniqueRecords) {
    const component = inferComponent(rec.finding, componentRules);
    const sig = normalizeTriggerText(rec.finding.trigger_condition || rec.finding.title || rec.finding.body);
    const key = `${component}\u0000${sig}`;
    let g = groups.get(key);
    if (!g) {
      g = { component, sig, items: [] };
      groups.set(key, g);
    }
    g.items.push(rec);
  }

  const out: RecurringComponentDefect[] = [];
  for (const g of groups.values()) {
    const byRel = new Map<string, number>();
    for (const item of g.items) {
      byRel.set(item.release, (byRel.get(item.release) ?? 0) + 1);
    }
    if (byRel.size < 2) continue;

    const distinctReleases = [...byRel.keys()].sort((a, b) => {
      const ra = rank.get(a) ?? Number.MAX_SAFE_INTEGER;
      const rb = rank.get(b) ?? Number.MAX_SAFE_INTEGER;
      return ra !== rb ? ra - rb : a.localeCompare(b);
    });

    const firstCount = byRel.get(distinctReleases[0]) ?? 0;
    const lastCount = byRel.get(distinctReleases[distinctReleases.length - 1]) ?? 0;
    const trend: DefectTrend =
      lastCount > firstCount ? 'increasing' : lastCount < firstCount ? 'decreasing' : 'stable';

    const seenIds = new Set<string>();
    const findings: AnchoredFindingRecord[] = [];
    for (const item of g.items) {
      if (!seenIds.has(item.finding.id)) {
        seenIds.add(item.finding.id);
        findings.push({ ...item.finding });
      }
    }

    out.push({
      component: g.component,
      defect_signature: g.sig,
      distinct_releases: distinctReleases,
      total_occurrences: g.items.length,
      trend,
      findings,
    });
  }

  return out.sort((a, b) => {
    if (b.distinct_releases.length !== a.distinct_releases.length) {
      return b.distinct_releases.length - a.distinct_releases.length;
    }
    if (b.total_occurrences !== a.total_occurrences) {
      return b.total_occurrences - a.total_occurrences;
    }
    const cCmp = a.component.localeCompare(b.component);
    return cCmp !== 0 ? cCmp : a.defect_signature.localeCompare(b.defect_signature);
  });
}

/** Adapt a persisted workspace `RepoRule` row (`GET /workspaces/{ws}/repo-rules`)
 *  into a `RepoRuleSpec` for real contradiction detection (OT-15.14). */
export function mapApiRepoRuleToSpec(rule: RepoRule): RepoRuleSpec {
  const text = `${rule.title} ${rule.body}`.toLowerCase();
  let directive: RepoRuleDirective = 'flag';
  if (/\b(?:suppress|ignore|allow|skip|exempt|permit)\b/.test(text)) {
    directive = 'suppress';
  } else if (/\b(?:downgrade|warn\s+only|non-?blocking|info\s+only)\b/.test(text)) {
    directive = 'downgrade';
  } else if (
    /\b(?:block|forbid|ban|must\s+not|never|deny|reject)\b/.test(text) ||
    rule.severity === 'critical' ||
    rule.severity === 'high'
  ) {
    directive = 'block';
  }

  // Extract meaningful keywords (backticked identifiers or >3-char domain tokens).
  const keywords = new Set<string>();
  const backticks = `${rule.title} ${rule.body}`.matchAll(/`([^`]{2,48})`/g);
  for (const m of backticks) {
    const kw = m[1].trim();
    if (kw) keywords.add(kw);
  }
  if (keywords.size === 0) {
    const stop = new Set([
      'must', 'never', 'always', 'should', 'avoid', 'block', 'flag', 'suppress',
      'allow', 'ignore', 'rule', 'code', 'file', 'files', 'when', 'with', 'from',
      'that', 'this', 'into', 'only', 'check', 'using', 'used', 'allow',
    ]);
    for (const tok of text.split(/[^a-z0-9_]+/)) {
      if (tok.length >= 4 && !stop.has(tok)) {
        keywords.add(tok);
        if (keywords.size >= 5) break;
      }
    }
  }

  return {
    rule_id: rule.id,
    name: rule.title || rule.id,
    path_globs: rule.glob?.trim() ? [rule.glob.trim()] : ['**/*'],
    category: rule.category ?? null,
    keywords: [...keywords],
    directive,
    description: rule.body,
  };
}
