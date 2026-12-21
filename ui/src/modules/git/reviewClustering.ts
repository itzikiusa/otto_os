// Multi-lens duplicate clustering, first-finder attribution, summarizer
// omission recovery, and human report splitting (OT-15.05, OT-15.06,
// OT-15.21, OT-15.22).

import {
  normalizeFindingPath,
  normalizeTriggerText,
  stableDigestHex,
  type AnchoredFindingRecord,
  type DiffSide,
  type FindingDecision,
} from './reviewFindingsModel.ts';

export interface FindingCluster {
  cluster_id: string;
  path: string;
  trigger_condition: string;
  normalized_trigger: string;
  /** Reviewer who first identified this shared issue (OT-15.06). */
  first_identified_by: string;
  first_identified_lens: string;
  first_identified_at: string;
  /** Other reviewers who corroborated the same triggering condition. */
  corroborated_by: string[];
  lenses: string[];
  /** Individual members retaining their revision, side, and decision. */
  members: AnchoredFindingRecord[];
}

export interface OmissionRecoveryResult {
  raw_count: number;
  summarized_count: number;
  recovered: AnchoredFindingRecord[];
  complete_findings: AnchoredFindingRecord[];
}

export interface SplitReportResult {
  original_cluster_id: string;
  split_by: string;
  split_at: string;
  split_findings: AnchoredFindingRecord[];
}

/** Claim identity key preserving revision and diff side so opposite sides of
 *  the same changed line never collide. */
export function claimIdentityKey(f: AnchoredFindingRecord): string {
  const claimId = f.source_claim_id?.trim();
  if (claimId) {
    return `claim:${claimId}|${f.revision.trim()}|${f.side}`;
  }
  const normPath = normalizeFindingPath(f.path);
  const normTrigger = normalizeTriggerText(f.trigger_condition || f.title || f.body);
  return stableDigestHex(`anchored:v1|${normPath}|${f.line}|${f.side}|${f.revision.trim()}|${normTrigger}`);
}

/**
 * Cluster duplicate reports by triggering condition across lenses (OT-15.05)
 * and attribute which reviewer first identified each shared issue (OT-15.06).
 * Every member keeps its exact `revision`, `side`, and `decision`.
 */
export function clusterDuplicateReports(
  findings: readonly AnchoredFindingRecord[],
): FindingCluster[] {
  const grouped = new Map<string, { path: string; normTrigger: string; members: AnchoredFindingRecord[] }>();

  for (const f of findings) {
    const path = normalizeFindingPath(f.path);
    const normTrigger = normalizeTriggerText(f.trigger_condition || f.title || f.body);
    const key = `${path}\u0000${normTrigger}`;
    let entry = grouped.get(key);
    if (!entry) {
      entry = { path, normTrigger, members: [] };
      grouped.set(key, entry);
    }
    entry.members.push({ ...f });
  }

  const keys = [...grouped.keys()].sort();
  const clusters: FindingCluster[] = [];

  for (const key of keys) {
    const entry = grouped.get(key)!;
    const members = entry.members.sort((a, b) => {
      // OT-15.06: Prefer actual ingestion timestamp or canonical ingestion
      // sequence (`report_order`) BEFORE promotion timestamp (`created_at`) or
      // arbitrary list order.
      const bothHaveIngestionTime =
        Boolean(a.reported_at_is_ingestion) && Boolean(b.reported_at_is_ingestion);
      if (bothHaveIngestionTime) {
        const tCmp = a.reported_at.localeCompare(b.reported_at);
        if (tCmp !== 0) return tCmp;
      }
      const bothHaveCanonicalSeq = Boolean(a.has_report_seq) && Boolean(b.has_report_seq);
      if (bothHaveCanonicalSeq) {
        const seqCmp = (a.report_seq ?? 0) - (b.report_seq ?? 0);
        if (seqCmp !== 0) return seqCmp;
      }
      const tCmp = a.reported_at.localeCompare(b.reported_at);
      if (tCmp !== 0) return tCmp;
      const seqCmp = (a.report_seq ?? 0) - (b.report_seq ?? 0);
      if (seqCmp !== 0) return seqCmp;
      const revCmp = a.reviewer.localeCompare(b.reviewer);
      if (revCmp !== 0) return revCmp;
      return a.id.localeCompare(b.id);
    });

    const first = members[0];
    const lenses = [...new Set(members.map((m) => m.lens))].sort();
    const corroboratedBy = [
      ...new Set(members.map((m) => m.reviewer).filter((r) => r !== first.reviewer)),
    ].sort();

    clusters.push({
      cluster_id: `clu-${stableDigestHex(`cluster:v1|${entry.path}|${entry.normTrigger}`).slice(0, 12)}`,
      path: entry.path,
      trigger_condition: first.trigger_condition || first.title,
      normalized_trigger: entry.normTrigger,
      first_identified_by: first.reviewer,
      first_identified_lens: first.lens,
      first_identified_at: first.reported_at,
      corroborated_by: corroboratedBy,
      lenses,
      members,
    });
  }

  return clusters;
}

/**
 * Recover individual findings omitted by a summarizer (OT-15.21).
 * Side- and revision-aware: if the summarizer keeps one side of a changed line
 * and drops the opposite side, the dropped finding is recovered with its exact
 * `revision`, `side`, and `decision`.
 */
export function recoverOmittedFindings(
  rawFindings: readonly AnchoredFindingRecord[],
  summarizedFindings: readonly AnchoredFindingRecord[],
): OmissionRecoveryResult {
  const coveredKeys = new Set<string>();
  const coveredClaimSide = new Set<string>();

  for (const s of summarizedFindings) {
    coveredKeys.add(claimIdentityKey(s));
    const cid = s.source_claim_id?.trim();
    if (cid) coveredClaimSide.add(`${cid}|${s.side}`);
  }

  const recovered: AnchoredFindingRecord[] = [];
  const seenRecovered = new Set<string>();

  for (const raw of rawFindings) {
    const key = claimIdentityKey(raw);
    const cid = raw.source_claim_id?.trim();
    const matchedClaim = cid ? coveredClaimSide.has(`${cid}|${raw.side}`) : false;
    if (!coveredKeys.has(key) && !matchedClaim && !seenRecovered.has(key)) {
      seenRecovered.add(key);
      recovered.push({
        ...raw,
        recovery_reason: `summarizer_omitted (recovered from ${raw.reviewer} / ${raw.lens})`,
      });
    }
  }

  return {
    raw_count: rawFindings.length,
    summarized_count: summarizedFindings.length,
    recovered,
    complete_findings: [...summarizedFindings.map((s) => ({ ...s })), ...recovered],
  };
}

/**
 * Split a grouped/clustered report into separate standalone findings so a
 * human can apply independent decisions to each member (OT-15.22).
 */
export function splitGroupedReport(
  cluster: FindingCluster,
  decisionsById: Readonly<Record<string, FindingDecision>>,
  splitBy: string,
  splitAt: string,
): SplitReportResult {
  const splitFindings: AnchoredFindingRecord[] = cluster.members.map((member) => ({
    ...member,
    decision: decisionsById[member.id] ?? member.decision,
    split_from_group_id: cluster.cluster_id,
  }));

  return {
    original_cluster_id: cluster.cluster_id,
    split_by: splitBy.trim() || 'maintainer',
    split_at: splitAt,
    split_findings: splitFindings,
  };
}

/** Check whether a cluster contains findings on both sides of a changed line. */
export function clusterSpansOppositeSides(cluster: FindingCluster): boolean {
  const sides = new Set<DiffSide>(cluster.members.map((m) => m.side));
  return sides.has('old') && sides.has('new');
}
