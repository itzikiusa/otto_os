import type {
  FindingDecision,
  ReviewOutcome,
  SecurityFinding,
  SecurityScanDetail,
} from '../../../lib/api/types';
import { reachLabels, reachState, repoDisplayName } from './securityViewModel.ts';
import { outcomeLabel } from './reviewOutcome.ts';

export type ContinuityChangedField =
  | 'evidence'
  | 'installed_version'
  | 'fixed_version'
  | 'dependency_scope'
  | 'reported_span';

export interface PriorDecisionSummary {
  state: 'in_progress' | 'not_relevant' | 'false_positive';
  label: string;
  reason?: string;
  falsePositive?: boolean;
  repoId?: string;
  prNumber?: number;
  outcome?: ReviewOutcome;
}

export type CarryoverDecision = Exclude<FindingDecision, { state: 'reopen' }>;

export interface ContinuityEntry {
  kind: 'carried' | 'reviewed' | 'reopened' | 'ambiguous' | 'uncertain_carryover' | 'reimport_proposal' | 'unmatched_import';
  carryoverKind?: 'file_rename' | 'formatting_edit';
  current: SecurityFinding;
  prior?: SecurityFinding;
  priorScanId: string;
  priorDecision?: PriorDecisionSummary;
  currentDecision?: PriorDecisionSummary;
  changedFields: ContinuityChangedField[];
  reasons: string[];
  /** Reviewer-confirmed carryover payload — populated ONLY for unambiguous proposals / uncertain carryovers. */
  proposalDecision?: CarryoverDecision;
}

export interface ContinuityReport {
  priorScanId: string;
  currentImported: boolean;
  carried: ContinuityEntry[];
  reviewed: ContinuityEntry[];
  reopened: ContinuityEntry[];
  ambiguous: ContinuityEntry[];
  uncertainCarryovers: ContinuityEntry[];
  proposals: ContinuityEntry[];
  unmatchedImports: ContinuityEntry[];
}

export const OCCURRENCE_KEY_COVERAGE: ReadonlyArray<{
  recordType: string;
  keyScope: 'occurrence' | 'report' | 'project';
  note: string;
}> = [
  {
    recordType: 'Local SAST finding (unique non-empty source span)',
    keyScope: 'occurrence',
    note: 'Carries across line shifts, unrelated edits, and root reordering; reopens if the span or evidence changes.',
  },
  {
    recordType: 'Local SCA dependency finding (package + installed version)',
    keyScope: 'occurrence',
    note: 'Carries when root, manifest, version, and evidence match; reopens on version, scope, or reachability change.',
  },
  {
    recordType: 'Imported SARIF report',
    keyScope: 'report',
    note: 'No stable occurrence keys. Reimports stay open and never silently hide new results; reviewer-confirmed proposals require exact root, path, location, rule, and producer match.',
  },
  {
    recordType: 'Legacy report created before occurrence keys',
    keyScope: 'report',
    note: 'New decisions stay scoped to that report; earlier project suppressions retain their original Project suppression scope until restored.',
  },
  {
    recordType: 'Repeated identical blocks, missing spans, DAST, Edge, or Secrets',
    keyScope: 'report',
    note: 'Ambiguous or non-span records stay report-scoped so two similar occurrences cannot inherit one another’s decision.',
  },
];

/** Imported SARIF reports are saved with empty engine runs and SARIF provenance. */
export function isImportedReport(detail: SecurityScanDetail | null | undefined): boolean {
  if (!detail) return false;
  return detail.scan.engines.length === 0
    && detail.findings.some((f) => Boolean(f.sarif_source) || f.engine === 'sarif');
}

export function priorDecisionOf(
  detail: SecurityScanDetail,
  fingerprint: string,
): PriorDecisionSummary | null {
  const pr = detail.annotations.in_progress?.[fingerprint];
  if (pr) {
    return {
      state: 'in_progress',
      label: `In progress · PR #${pr.number}`,
      repoId: pr.repo_id,
      prNumber: pr.number,
    };
  }
  const reason = detail.annotations.suppressions[fingerprint];
  if (reason) {
    const falsePositive = (detail.annotations.false_positives ?? []).includes(fingerprint);
    const outcome = detail.annotations.outcomes?.[fingerprint];
    const label = falsePositive ? 'False positive' : (outcomeLabel(outcome) || 'Not relevant');
    return {
      state: falsePositive ? 'false_positive' : 'not_relevant',
      label,
      reason,
      falsePositive,
      outcome,
    };
  }
  return null;
}

function producerOf(f: SecurityFinding): string {
  return (f.sarif_source?.name || f.engine || '').trim().toLowerCase();
}

function scopeKey(f: SecurityFinding): string {
  return JSON.stringify([f.root, f.path, f.check, f.rule, producerOf(f), f.package_name ?? '']);
}

function depIdentityKey(f: SecurityFinding): string {
  return JSON.stringify([f.check, producerOf(f), f.rule, f.package_name ?? '']);
}

function renameCandidateKey(f: SecurityFinding): string {
  return JSON.stringify([
    f.root,
    f.check,
    producerOf(f),
    f.rule,
    f.severity,
    f.relevance ?? 'applicable',
    reachState(f),
    f.package_name ?? '',
    f.installed_version ?? '',
  ]);
}

function isFormattingOnlyCandidate(prev: SecurityFinding, cur: SecurityFinding): boolean {
  return cur.line != null && prev.line != null
    && cur.line === prev.line
    && (cur.end_line ?? cur.line) === (prev.end_line ?? prev.line)
    && cur.description === prev.description
    && (cur.mitigation_reason ?? '') === (prev.mitigation_reason ?? '');
}

function formatSpan(f: SecurityFinding): string {
  if (!f.line) return `${f.path} (no line)`;
  return f.end_line && f.end_line !== f.line ? `${f.path}:${f.line}-${f.end_line}` : `${f.path}:${f.line}`;
}

function toProposalDecision(prior: PriorDecisionSummary): CarryoverDecision {
  if (prior.state === 'in_progress' && prior.repoId && prior.prNumber) {
    return { state: 'in_progress', repo_id: prior.repoId, number: prior.prNumber };
  }
  return {
    state: 'not_relevant',
    reason: prior.reason || 'Carried over after reviewer confirmation',
    false_positive: prior.state === 'false_positive',
  };
}

function hasSufficientImportProvenance(cur: SecurityFinding, prev: SecurityFinding): boolean {
  const hasProducer = Boolean(cur.sarif_source?.name?.trim()) || (cur.engine !== 'sarif' && Boolean(cur.engine.trim()));
  if (!hasProducer || producerOf(cur) !== producerOf(prev)) return false;
  if (cur.root !== prev.root || cur.path !== prev.path || cur.rule !== prev.rule) return false;
  if (cur.check === 'vulnerability') {
    return Boolean(cur.package_name && cur.installed_version
      && cur.package_name === prev.package_name && cur.installed_version === prev.installed_version);
  }
  return cur.line != null && prev.line != null
    && cur.line === prev.line
    && (cur.end_line ?? cur.line) === (prev.end_line ?? prev.line);
}

function diffRecordedFields(prev: SecurityFinding, cur: SecurityFinding): {
  changedFields: ContinuityChangedField[];
  reasons: string[];
} {
  const changedFields: ContinuityChangedField[] = [];
  const reasons: string[] = [];
  const addField = (field: ContinuityChangedField) => {
    if (!changedFields.includes(field)) changedFields.push(field);
  };

  if ((prev.installed_version ?? null) !== (cur.installed_version ?? null)) {
    addField('installed_version');
    reasons.push(`Installed version changed (${prev.installed_version ?? 'unknown'} → ${cur.installed_version ?? 'unknown'})`);
  }
  if ((prev.fixed_version ?? null) !== (cur.fixed_version ?? null)) {
    addField('fixed_version');
    reasons.push(`Fixed version changed (${prev.fixed_version ?? 'none'} → ${cur.fixed_version ?? 'none'})`);
  }
  const prevReach = reachState(prev);
  const curReach = reachState(cur);
  if (prevReach !== curReach || Boolean(prev.reachability?.truncated) !== Boolean(cur.reachability?.truncated)) {
    addField('evidence');
    reasons.push(`Evidence changed (${reachLabels[prevReach]} → ${reachLabels[curReach]})`);
  }
  if (prev.severity !== cur.severity) {
    addField('evidence');
    reasons.push(`Severity changed (${prev.severity} → ${cur.severity})`);
  }
  if ((prev.relevance ?? 'applicable') !== (cur.relevance ?? 'applicable')) {
    addField('evidence');
    reasons.push(`Relevance changed (${prev.relevance ?? 'applicable'} → ${cur.relevance ?? 'applicable'})`);
  }
  return { changedFields, reasons };
}

/**
 * Pure read-only continuity analysis between a currently viewed completed report
 * and a prior completed report in the same project.
 *
 * Never fabricates identity across different roots or ambiguous repeated blocks,
 * and never applies any decision automatically.
 */
export function analyzeReviewContinuity(
  current: SecurityScanDetail,
  prior: SecurityScanDetail,
): ContinuityReport {
  const currentImported = isImportedReport(current);
  const priorScanId = prior.scan.id;
  const carried: ContinuityEntry[] = [];
  const reviewed: ContinuityEntry[] = [];
  const reopened: ContinuityEntry[] = [];
  const ambiguous: ContinuityEntry[] = [];
  const uncertainCarryovers: ContinuityEntry[] = [];
  const proposals: ContinuityEntry[] = [];
  const unmatchedImports: ContinuityEntry[] = [];

  const currentScopeCounts = new Map<string, number>();
  for (const f of current.findings) {
    const k = scopeKey(f);
    currentScopeCounts.set(k, (currentScopeCounts.get(k) ?? 0) + 1);
  }
  const priorScopeCounts = new Map<string, number>();
  for (const f of prior.findings) {
    const k = scopeKey(f);
    priorScopeCounts.set(k, (priorScopeCounts.get(k) ?? 0) + 1);
  }

  const reviewedPrior = prior.findings
    .map((finding) => ({ finding, decision: priorDecisionOf(prior, finding.fingerprint) }))
    .filter((item): item is { finding: SecurityFinding; decision: PriorDecisionSummary } => item.decision !== null);

  const priorByScope = new Map<string, Array<{ finding: SecurityFinding; decision: PriorDecisionSummary }>>();
  for (const item of reviewedPrior) {
    const k = scopeKey(item.finding);
    const list = priorByScope.get(k) ?? [];
    list.push(item);
    priorByScope.set(k, list);
  }

  const openCurrent: SecurityFinding[] = [];
  for (const cur of current.findings) {
    const curDecision = priorDecisionOf(current, cur.fingerprint);
    if (curDecision) {
      // Current annotations also contain new decisions. Never attribute one
      // to another report or pick the first of several similar occurrences.
      const key = scopeKey(cur);
      const match = currentScopeCounts.get(key) === 1 && priorScopeCounts.get(key) === 1
        ? priorByScope.get(key)?.[0] : undefined;
      const prev = match?.finding;
      const pd = match?.decision;
      const diff = prev ? diffRecordedFields(prev, cur) : { changedFields: [], reasons: [] };
      const entry = { current: cur, prior: prev, priorScanId, priorDecision: pd, ...diff };
      const shift = prev?.line && cur.line && prev.line !== cur.line
        && (prev.end_line ?? prev.line) - prev.line === (cur.end_line ?? cur.line) - cur.line;
      const sameDecision = pd && pd.state === curDecision.state && pd.outcome === curDecision.outcome
        && pd.reason === curDecision.reason && pd.repoId === curDecision.repoId && pd.prNumber === curDecision.prNumber;
      if (prev && sameDecision && !diff.changedFields.length && !currentImported
        && (prev.fingerprint === cur.fingerprint || shift || cur.check === 'vulnerability')) {
        carried.push({ ...entry, kind: 'carried', reasons: [shift
          ? `Carried across line shift (${formatSpan(prev)} → ${formatSpan(cur)})`
          : 'Carried from prior report with matching occurrence key.'] });
      } else {
        reviewed.push({ ...entry, kind: 'reviewed', currentDecision: curDecision });
      }
    } else {
      openCurrent.push(cur);
    }
  }

  // Count open SCA items per depIdentityKey for conservative 1:1 scope-change matching.
  const openDepCounts = new Map<string, number>();
  const openRenameCounts = new Map<string, number>();
  const currentPathRuleSet = new Set<string>();
  for (const f of current.findings) {
    currentPathRuleSet.add(JSON.stringify([f.root, f.path, f.check, f.rule]));
  }
  for (const f of openCurrent) {
    if (f.check === 'vulnerability' && f.package_name) {
      const k = depIdentityKey(f);
      openDepCounts.set(k, (openDepCounts.get(k) ?? 0) + 1);
    }
    const rk = renameCandidateKey(f);
    openRenameCounts.set(rk, (openRenameCounts.get(rk) ?? 0) + 1);
  }

  const usedPrior = new Set<string>();

  for (const cur of openCurrent) {
    const sk = scopeKey(cur);
    const matches = (priorByScope.get(sk) ?? []).filter((p) => !usedPrior.has(p.finding.fingerprint));
    const curCount = currentScopeCounts.get(sk) ?? 0;
    const prevTotal = priorScopeCounts.get(sk) ?? 0;

    // 1. Ambiguous repeated blocks in the same file/root — never reuse a decision.
    if (matches.length > 0 && (curCount > 1 || prevTotal > 1)) {
      ambiguous.push({
        kind: 'ambiguous',
        current: cur,
        priorScanId,
        changedFields: [],
        reasons: ['Identical repeated blocks in this file — ambiguous match; prior decision not reused.'],
      });
      continue;
    }

    // 2. Unique 1:1 same-root/path/rule/producer match.
    if (matches.length === 1 && curCount === 1 && prevTotal === 1) {
      const { finding: prev, decision: pd } = matches[0];
      const { changedFields, reasons } = diffRecordedFields(prev, cur);
      usedPrior.add(prev.fingerprint);

      if (changedFields.length > 0) {
        reopened.push({
          kind: 'reopened',
          current: cur,
          prior: prev,
          priorScanId,
          priorDecision: pd,
          changedFields,
          reasons,
        });
      } else if (currentImported) {
        if (hasSufficientImportProvenance(cur, prev)) {
          proposals.push({
            kind: 'reimport_proposal',
            current: cur,
            prior: prev,
            priorScanId,
            priorDecision: pd,
            changedFields: [],
            reasons: [
              `Imported report lacks stable occurrence keys. Root, path, location (${formatSpan(cur)}), rule, and producer match report ${priorScanId}.`,
            ],
            proposalDecision: toProposalDecision(pd),
          });
        } else {
          unmatchedImports.push({
            kind: 'unmatched_import',
            current: cur,
            prior: prev,
            priorScanId,
            priorDecision: pd,
            changedFields: [],
            reasons: ['Imported report lacks sufficient location or producer provenance — requires fresh review.'],
          });
        }
      } else if (isFormattingOnlyCandidate(prev, cur)) {
        uncertainCarryovers.push({
          kind: 'uncertain_carryover',
          carryoverKind: 'formatting_edit',
          current: cur,
          prior: prev,
          priorScanId,
          priorDecision: pd,
          changedFields: ['reported_span'],
          reasons: [
            `Possible formatting-only edit at ${formatSpan(cur)} — same location, rule, and evidence, but recorded span digest changed. Confirm carryover or leave open if meaning changed.`,
          ],
          proposalDecision: toProposalDecision(pd),
        });
      } else {
        const meaningChanged = cur.description !== prev.description
          || (cur.mitigation_reason ?? '') !== (prev.mitigation_reason ?? '');
        reopened.push({
          kind: 'reopened',
          current: cur,
          prior: prev,
          priorScanId,
          priorDecision: pd,
          changedFields: ['reported_span'],
          reasons: [
            meaningChanged
              ? `Surrounding context affecting interpretation changed (${formatSpan(prev)} → ${formatSpan(cur)}) — left open for fresh review.`
              : `Reported span changed (${formatSpan(prev)} → ${formatSpan(cur)}) — source span or context changed since prior review.`,
          ],
        });
      }
      continue;
    }

    // 2b. Conservative file rename / move candidate (local reports only, same root, old path vanished).
    if (!currentImported && matches.length === 0) {
      const rk = renameCandidateKey(cur);
      const vanishedPrior = reviewedPrior.filter(
        (p) => !usedPrior.has(p.finding.fingerprint)
          && renameCandidateKey(p.finding) === rk
          && p.finding.path !== cur.path
          && !currentPathRuleSet.has(JSON.stringify([p.finding.root, p.finding.path, p.finding.check, p.finding.rule])),
      );
      if (vanishedPrior.length > 0) {
        const curRenameCount = openRenameCounts.get(rk) ?? 0;
        if (vanishedPrior.length === 1 && curRenameCount === 1) {
          const { finding: prev, decision: pd } = vanishedPrior[0];
          usedPrior.add(prev.fingerprint);
          uncertainCarryovers.push({
            kind: 'uncertain_carryover',
            carryoverKind: 'file_rename',
            current: cur,
            prior: prev,
            priorScanId,
            priorDecision: pd,
            changedFields: [],
            reasons: [
              `Possible file rename (${prev.path} → ${cur.path}) in ${repoDisplayName(cur.root)} with matching rule and evidence. Confirm to preserve the prior reason and owner, or leave open.`,
            ],
            proposalDecision: toProposalDecision(pd),
          });
        } else {
          ambiguous.push({
            kind: 'ambiguous',
            current: cur,
            priorScanId,
            changedFields: [],
            reasons: [
              `Multiple candidate files match this move in ${repoDisplayName(cur.root)} — ambiguous identity; prior decision not reused.`,
            ],
          });
        }
        continue;
      }
    }

    // 3. Unique SCA dependency scope change (manifest path or root changed).
    if (cur.check === 'vulnerability' && cur.package_name && (openDepCounts.get(depIdentityKey(cur)) ?? 0) === 1) {
      const depMatches = reviewedPrior.filter(
        (p) => !usedPrior.has(p.finding.fingerprint)
          && depIdentityKey(p.finding) === depIdentityKey(cur)
          && (p.finding.root !== cur.root || p.finding.path !== cur.path),
      );
      if (depMatches.length === 1) {
        const { finding: prev, decision: pd } = depMatches[0];
        const { changedFields, reasons } = diffRecordedFields(prev, cur);
        usedPrior.add(prev.fingerprint);
        reopened.push({
          kind: 'reopened',
          current: cur,
          prior: prev,
          priorScanId,
          priorDecision: pd,
          changedFields: ['dependency_scope', ...changedFields],
          reasons: [
            `Dependency scope changed (${repoDisplayName(prev.root)}/${prev.path} → ${repoDisplayName(cur.root)}/${cur.path})`,
            ...reasons,
          ],
        });
        continue;
      }
    }

    // 4. Imported report without a same-root match — explain why fresh review is required.
    if (currentImported) {
      const otherRoot = reviewedPrior.find(
        (p) => p.finding.path === cur.path && p.finding.rule === cur.rule && p.finding.root !== cur.root,
      );
      if (otherRoot) {
        unmatchedImports.push({
          kind: 'unmatched_import',
          current: cur,
          prior: otherRoot.finding,
          priorScanId,
          priorDecision: otherRoot.decision,
          changedFields: [],
          reasons: [
            `Different repository root (${repoDisplayName(cur.root)} vs ${repoDisplayName(otherRoot.finding.root)}) — identical file names in two roots never share a suppression.`,
          ],
        });
      } else {
        unmatchedImports.push({
          kind: 'unmatched_import',
          current: cur,
          priorScanId,
          changedFields: [],
          reasons: ['No trustworthy occurrence match in the selected prior report — requires fresh review and is never hidden automatically.'],
        });
      }
    }
  }

  return { priorScanId, currentImported, carried, reviewed, reopened, ambiguous, uncertainCarryovers, proposals, unmatchedImports };
}
