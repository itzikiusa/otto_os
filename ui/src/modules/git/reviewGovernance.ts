// Review finding governance & repository rule safety (OT-15.11, OT-15.12,
// OT-15.13, OT-15.14):
// - Track unresolved findings whose source branch disappeared.
// - Expire accepted risks on their recorded review date.
// - Preview affected future reviews before adopting a repository rule.
// - Identify contradictory repository rules with concrete examples.

import {
  isUnresolvedDecision,
  normalizeFindingPath,
  type AnchoredFindingRecord,
  type DiffSide,
  type FindingDecision,
} from './reviewFindingsModel.ts';

// ---------------------------------------------------------------------------
// Path glob matching (shared by governance, scope hygiene, analytics)
// ---------------------------------------------------------------------------

function segmentMatches(text: string, pat: string): boolean {
  if (pat === '*') return true;
  const n = text.length;
  const m = pat.length;
  const dp: boolean[][] = Array.from({ length: n + 1 }, () => Array<boolean>(m + 1).fill(false));
  dp[0][0] = true;
  for (let j = 0; j < m; j++) {
    if (pat[j] === '*') dp[0][j + 1] = dp[0][j];
  }
  for (let i = 0; i < n; i++) {
    for (let j = 0; j < m; j++) {
      if (pat[j] === '*') {
        dp[i + 1][j + 1] = dp[i + 1][j] || dp[i][j + 1];
      } else if (pat[j] === '?' || pat[j] === text[i]) {
        dp[i + 1][j + 1] = dp[i][j];
      }
    }
  }
  return dp[n][m];
}

export function pathMatchesGlob(path: string, glob: string): boolean {
  const normPath = normalizeFindingPath(path);
  const normGlob = normalizeFindingPath(glob);
  if (!normGlob || normGlob === '*' || normGlob === '**' || normGlob === '**/*') return true;
  const pathSegs = normPath.split('/').filter(Boolean);
  const globSegs = normGlob.split('/').filter(Boolean);
  const n = pathSegs.length;
  const m = globSegs.length;
  const dp: boolean[][] = Array.from({ length: n + 1 }, () => Array<boolean>(m + 1).fill(false));
  dp[0][0] = true;
  for (let j = 0; j < m; j++) {
    if (globSegs[j] === '**') dp[0][j + 1] = dp[0][j];
  }
  for (let i = 0; i < n; i++) {
    for (let j = 0; j < m; j++) {
      if (globSegs[j] === '**') {
        dp[i + 1][j + 1] = dp[i + 1][j] || dp[i][j + 1];
      } else if (segmentMatches(pathSegs[i], globSegs[j])) {
        dp[i + 1][j + 1] = dp[i][j];
      }
    }
  }
  return dp[n][m];
}

// ---------------------------------------------------------------------------
// OT-15.11 — Track unresolved findings whose source branch disappeared
// ---------------------------------------------------------------------------

export type BranchLifecycleStatus = 'active' | 'disappeared' | 'unavailable' | 'unknown';

export interface RemoteBranchStatusMap {
  readonly statusByBranch: Readonly<Record<string, BranchLifecycleStatus>>;
  readonly fallbackUnavailable?: boolean;
}

export interface BranchTrackedFinding {
  finding: AnchoredFindingRecord;
  source_branch: string | null;
  branch_status: BranchLifecycleStatus;
  orphaned_since: string | null;
  preserved_revision: string;
}

export function trackOrphanedBranchFindings(
  findings: readonly AnchoredFindingRecord[],
  liveBranches: ReadonlySet<string> | RemoteBranchStatusMap,
  observedAt: string,
): BranchTrackedFinding[] {
  return findings.map((f) => {
    const branch = f.source_branch?.trim() || null;
    let branchStatus: BranchLifecycleStatus;
    if (!branch) {
      branchStatus = 'unknown';
    } else if ('statusByBranch' in liveBranches) {
      const explicit = liveBranches.statusByBranch[branch];
      branchStatus = explicit ?? (liveBranches.fallbackUnavailable ? 'unavailable' : 'unknown');
    } else {
      branchStatus = liveBranches.has(branch) ? 'active' : 'disappeared';
    }
    const orphanedSince =
      branchStatus === 'disappeared' && isUnresolvedDecision(f.decision) ? observedAt : null;
    return {
      finding: { ...f },
      source_branch: branch,
      branch_status: branchStatus,
      orphaned_since: orphanedSince,
      preserved_revision: f.revision,
    };
  });
}

// ---------------------------------------------------------------------------
// OT-15.12 — Expire accepted risks on their recorded review date
// ---------------------------------------------------------------------------

export interface AcceptedRiskRecord {
  finding: AnchoredFindingRecord;
  /** ISO-8601 date YYYY-MM-DD (or full timestamp). */
  review_date: string;
  risk_owner: string;
  rationale: string;
  expired: boolean;
  previous_decision: FindingDecision | null;
  reopened_reason: string | null;
}

export interface RiskExpiryReport {
  evaluated_on: string;
  expired_count: number;
  active_count: number;
  records: AcceptedRiskRecord[];
}

function dayPrefix(iso: string): string {
  const t = iso.trim();
  return t.length >= 10 ? t.slice(0, 10) : t;
}

export function evaluateAcceptedRiskExpiries(
  records: readonly AcceptedRiskRecord[],
  nowDate: string,
): RiskExpiryReport {
  const nowDay = dayPrefix(nowDate);
  let expiredCount = 0;
  let activeCount = 0;

  const updated = records.map((rec) => {
    const dueDay = dayPrefix(rec.review_date);
    const eligible = rec.finding.decision === 'waived' || rec.finding.decision === 'accepted';
    if (eligible && dueDay && nowDay && dueDay <= nowDay) {
      expiredCount++;
      return {
        ...rec,
        finding: { ...rec.finding, decision: 'open' as FindingDecision },
        expired: true,
        previous_decision: rec.finding.decision,
        reopened_reason: `accepted_risk_expired on ${nowDay} (review date ${dueDay})`,
      };
    }
    activeCount++;
    return {
      ...rec,
      finding: { ...rec.finding },
      expired: false,
    };
  });

  return {
    evaluated_on: nowDate,
    expired_count: expiredCount,
    active_count: activeCount,
    records: updated,
  };
}

/** Idempotently expire all accepted/waived risks whose recorded `review_date`
 *  is on or before `nowDate`, transitioning ONLY due findings via `reopenFinding`
 *  and preserving later risks untouched (OT-15.12). */
export async function expireDueAcceptedRisks<TResult = unknown>(
  findings: readonly AnchoredFindingRecord[],
  riskDates: Readonly<Record<string, string>>,
  nowDate: string,
  reopenFinding: (findingId: string, payload: { reason: string; review_date: string }) => Promise<TResult>,
): Promise<{
  report: RiskExpiryReport;
  reopenedIds: string[];
  results: TResult[];
}> {
  const records: AcceptedRiskRecord[] = findings
    .filter((f) => (f.decision === 'waived' || f.decision === 'accepted') && Boolean(riskDates[f.id]?.trim()))
    .map((f) => ({
      finding: f,
      review_date: riskDates[f.id],
      risk_owner: f.reviewer,
      rationale: f.title,
      expired: false,
      previous_decision: null,
      reopened_reason: null,
    }));

  const report = evaluateAcceptedRiskExpiries(records, nowDate);
  const due = report.records.filter((r) => r.expired);
  const reopenedIds: string[] = [];
  const results: TResult[] = [];
  for (const rec of due) {
    const res = await reopenFinding(rec.finding.id, {
      reason: rec.reopened_reason ?? 'accepted_risk_expired',
      review_date: rec.review_date,
    });
    reopenedIds.push(rec.finding.id);
    results.push(res);
  }
  return { report, reopenedIds, results };
}

// ---------------------------------------------------------------------------
// OT-15.13 & OT-15.14 — Repository rule adoption preview & contradiction check
// ---------------------------------------------------------------------------

export type RepoRuleDirective = 'block' | 'flag' | 'downgrade' | 'suppress';
export type NoiseRiskLevel = 'low' | 'medium' | 'high';

export interface RepoRuleSpec {
  rule_id: string;
  name: string;
  path_globs: string[];
  category?: string | null;
  keywords: string[];
  directive: RepoRuleDirective;
  description: string;
}

export interface RulePreviewMatch {
  finding_id: string;
  path: string;
  line: number;
  revision: string;
  side: DiffSide;
  current_decision: FindingDecision;
  projected_effect: string;
}

export interface RuleAdoptionPreview {
  rule_id: string;
  total_historical_findings: number;
  matched_findings: RulePreviewMatch[];
  affected_future_paths: string[];
  match_rate_pct: number;
  noise_risk: NoiseRiskLevel;
}

export interface RuleSampleCase {
  path: string;
  category: string;
  snippet: string;
}

export interface RuleContradictionExample {
  path: string;
  category: string;
  snippet: string;
  rule_a_effect: string;
  rule_b_effect: string;
}

export interface RuleContradiction {
  rule_a_id: string;
  rule_b_id: string;
  reason: string;
  examples: RuleContradictionExample[];
}

function isEnforcing(d: RepoRuleDirective): boolean {
  return d === 'block' || d === 'flag';
}

function isPermissive(d: RepoRuleDirective): boolean {
  return d === 'suppress';
}

function ruleMatchesPath(rule: RepoRuleSpec, path: string): boolean {
  if (rule.path_globs.length === 0) return true;
  return rule.path_globs.some((g) => pathMatchesGlob(path, g));
}

function ruleMatchesFinding(rule: RepoRuleSpec, f: AnchoredFindingRecord): boolean {
  if (!ruleMatchesPath(rule, f.path)) return false;
  const cat = rule.category?.trim().toLowerCase();
  if (cat && f.lens.trim().toLowerCase() !== cat) return false;
  if (rule.keywords.length === 0) return true;
  const hay = `${f.trigger_condition} ${f.title} ${f.body}`.toLowerCase();
  return rule.keywords.some((kw) => kw.trim() && hay.includes(kw.trim().toLowerCase()));
}

function ruleMatchesSample(rule: RepoRuleSpec, sample: RuleSampleCase): boolean {
  if (!ruleMatchesPath(rule, sample.path)) return false;
  const cat = rule.category?.trim().toLowerCase();
  if (cat && sample.category.trim().toLowerCase() !== cat) return false;
  if (rule.keywords.length === 0) return true;
  const hay = sample.snippet.toLowerCase();
  return rule.keywords.some((kw) => kw.trim() && hay.includes(kw.trim().toLowerCase()));
}

export function previewRepoRuleAdoption(
  candidate: RepoRuleSpec,
  historicalFindings: readonly AnchoredFindingRecord[],
  upcomingPaths: readonly string[],
): RuleAdoptionPreview {
  const effectByDirective: Record<RepoRuleDirective, string> = {
    block: 'would_promote_to_blocking_rule',
    flag: 'would_flag_in_future_reviews',
    downgrade: 'would_downgrade_severity',
    suppress: 'would_suppress_in_future_reviews',
  };

  const matched: RulePreviewMatch[] = [];
  for (const f of historicalFindings) {
    if (ruleMatchesFinding(candidate, f)) {
      matched.push({
        finding_id: f.id,
        path: f.path,
        line: f.line,
        revision: f.revision,
        side: f.side,
        current_decision: f.decision,
        projected_effect: effectByDirective[candidate.directive],
      });
    }
  }

  const affectedPaths = [
    ...new Set(
      upcomingPaths
        .filter((p) => ruleMatchesPath(candidate, p))
        .map((p) => normalizeFindingPath(p)),
    ),
  ].sort();

  const total = historicalFindings.length;
  const matchRatePct = total === 0 ? 0 : Math.floor((matched.length * 100) / total);
  const noiseRisk: NoiseRiskLevel =
    isEnforcing(candidate.directive) && matchRatePct >= 60
      ? 'high'
      : matchRatePct >= 25 || affectedPaths.length >= 10
        ? 'medium'
        : 'low';

  return {
    rule_id: candidate.rule_id,
    total_historical_findings: total,
    matched_findings: matched,
    affected_future_paths: affectedPaths,
    match_rate_pct: matchRatePct,
    noise_risk: noiseRisk,
  };
}

function rulesOverlapSemantically(a: RepoRuleSpec, b: RepoRuleSpec): boolean {
  const ca = a.category?.trim().toLowerCase();
  const cb = b.category?.trim().toLowerCase();
  if (ca && cb && ca !== cb) return false;

  const kwOverlap =
    a.keywords.length === 0 ||
    b.keywords.length === 0 ||
    a.keywords.some((ka) => {
      const lka = ka.trim().toLowerCase();
      return b.keywords.some((kb) => {
        const lkb = kb.trim().toLowerCase();
        return Boolean(lka && lkb && (lka.includes(lkb) || lkb.includes(lka)));
      });
    });
  if (!kwOverlap) return false;

  return (
    a.path_globs.length === 0 ||
    b.path_globs.length === 0 ||
    a.path_globs.some((ga) =>
      b.path_globs.some((gb) => ga === gb || pathMatchesGlob(ga, gb) || pathMatchesGlob(gb, ga)),
    )
  );
}

export function detectContradictoryRules(
  rules: readonly RepoRuleSpec[],
  samples: readonly RuleSampleCase[],
): RuleContradiction[] {
  const contradictions: RuleContradiction[] = [];
  for (let i = 0; i < rules.length; i++) {
    for (let j = i + 1; j < rules.length; j++) {
      const a = rules[i];
      const b = rules[j];
      const opposing =
        (isEnforcing(a.directive) && isPermissive(b.directive)) ||
        (isEnforcing(b.directive) && isPermissive(a.directive));
      if (!opposing) continue;

      const examples: RuleContradictionExample[] = samples
        .filter((s) => ruleMatchesSample(a, s) && ruleMatchesSample(b, s))
        .map((s) => ({
          path: normalizeFindingPath(s.path),
          category: s.category,
          snippet: s.snippet,
          rule_a_effect: `${a.name} (${a.directive})`,
          rule_b_effect: `${b.name} (${b.directive})`,
        }));

      if (examples.length === 0 && rulesOverlapSemantically(a, b)) {
        examples.push({
          path: a.path_globs[0] ?? b.path_globs[0] ?? '**/*',
          category: a.category ?? b.category ?? 'general',
          snippet: a.keywords[0] ?? b.keywords[0] ?? '<any matching code>',
          rule_a_effect: `${a.name} (${a.directive})`,
          rule_b_effect: `${b.name} (${b.directive})`,
        });
      }

      if (examples.length > 0) {
        contradictions.push({
          rule_a_id: a.rule_id,
          rule_b_id: b.rule_id,
          reason: `Rule "${a.name}" (${a.directive}) contradicts rule "${b.name}" (${b.directive}) on overlapping scope.`,
          examples,
        });
      }
    }
  }
  return contradictions;
}
