// Pass 5 Security Report Quality — Incomplete manifests, DB snapshot dates,
// reachability certainty, maintainer fallback routing, confirmed-to-verified
// resolution time tracking, and uncommitted-changes highlighting
// (OT-18.14 .. OT-18.19).

import {
  detectDuplicateLinks,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

// ---------------------------------------------------------------------------
// OT-18.14: Expose incomplete manifests behind a partial inventory
// ---------------------------------------------------------------------------

export interface ManifestHealthInput {
  workspace: string;
  manifest_path: string;
  lockfile_path?: string | null;
  lockfile_present: boolean;
  parsed_ok: boolean;
  unpinned_specs?: string[];
  parse_error?: string | null;
}

export type ManifestIssueKind =
  | 'missing_lockfile'
  | 'parse_failure'
  | 'unpinned_dependency_range'
  | 'skipped_or_failed_scanner'
  | 'truncated_scan';

export interface IncompleteManifestIssue {
  workspace: string;
  manifest_path: string;
  kind: ManifestIssueKind;
  detail: string;
}

export interface PartialInventoryReport {
  report_id: string;
  complete: boolean;
  total_manifests: number;
  complete_manifests: number;
  coverage_percent: number;
  incomplete_workspaces: string[];
  issues: IncompleteManifestIssue[];
  affected_traces: ReportTraceRef[];
}

/**
 * Return manifest health entries for the report (OT-18.14):
 * 1. Explicit caller-supplied `explicitManifests`
 * 2. Recorded `scan.scan.manifest_health` captured at scan time (includes
 *    manifests with missing lockfiles even when no finding references them)
 * 3. Finding-derived fallback only for legacy reports with no recorded health.
 */
export function deriveManifestHealthFromScan(
  scan: ReportScanInput,
  explicitManifests?: readonly ManifestHealthInput[],
): ManifestHealthInput[] {
  if (explicitManifests && explicitManifests.length > 0) {
    return [...explicitManifests];
  }
  if (scan.scan.manifest_health && scan.scan.manifest_health.length > 0) {
    return [...scan.scan.manifest_health];
  }
  const LOCKFILE_RE =
    /(?:package-lock\.json|npm-shrinkwrap\.json|pnpm-lock\.yaml|yarn\.lock|cargo\.lock|go\.sum|poetry\.lock|uv\.lock)$/i;
  const MANIFEST_TO_LOCK: Record<string, string> = {
    'package.json': 'package-lock.json',
    'cargo.toml': 'Cargo.lock',
    'go.mod': 'go.sum',
    'pyproject.toml': 'poetry.lock',
  };

  const lockfileDirs = new Set<string>();
  const manifestByDir = new Map<string, { manifestPath: string; lockPath: string | null }>();

  for (const finding of scan.findings) {
    const clean = finding.path.replace(/^\.\//, '');
    const slash = clean.lastIndexOf('/');
    const dir = slash >= 0 ? clean.slice(0, slash) : '';
    const base = (slash >= 0 ? clean.slice(slash + 1) : clean).toLowerCase();
    if (LOCKFILE_RE.test(base)) {
      lockfileDirs.add(dir);
      const manifestName = base.endsWith('cargo.lock')
        ? 'Cargo.toml'
        : base === 'go.sum'
          ? 'go.mod'
          : base.includes('poetry') || base.includes('uv')
            ? 'pyproject.toml'
            : 'package.json';
      if (!manifestByDir.has(dir)) {
        manifestByDir.set(dir, {
          manifestPath: dir ? `${dir}/${manifestName}` : manifestName,
          lockPath: clean,
        });
      }
    } else if (base in MANIFEST_TO_LOCK) {
      const expected = dir ? `${dir}/${MANIFEST_TO_LOCK[base]}` : MANIFEST_TO_LOCK[base];
      manifestByDir.set(dir, {
        manifestPath: clean,
        lockPath: expected,
      });
    }
  }

  return [...manifestByDir.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([dir, info]) => {
      const hasLock = lockfileDirs.has(dir);
      const parts = dir.split('/').filter(Boolean);
      const workspace = parts.length > 0 ? `ws-${parts[parts.length - 1]}` : 'root';
      return {
        workspace,
        manifest_path: info.manifestPath,
        lockfile_path: info.lockPath,
        lockfile_present: hasLock,
        parsed_ok: true,
      };
    });
}

export function exposeIncompleteManifests(
  scan: ReportScanInput,
  manifests: readonly ManifestHealthInput[],
): PartialInventoryReport {
  const dupLinks = detectDuplicateLinks(scan);
  const issues: IncompleteManifestIssue[] = [];
  const incompleteWorkspaces = new Set<string>();
  let completeManifests = 0;

  for (const m of manifests) {
    let ok = true;
    if (!m.lockfile_present) {
      ok = false;
      incompleteWorkspaces.add(m.workspace);
      issues.push({
        workspace: m.workspace,
        manifest_path: m.manifest_path,
        kind: 'missing_lockfile',
        detail: `Manifest “${m.manifest_path}” has no lockfile (${m.lockfile_path ?? 'expected lockfile'}); transitive inventory is partial.`,
      });
    }
    if (!m.parsed_ok) {
      ok = false;
      incompleteWorkspaces.add(m.workspace);
      issues.push({
        workspace: m.workspace,
        manifest_path: m.manifest_path,
        kind: 'parse_failure',
        detail: m.parse_error ?? `Couldn’t parse “${m.manifest_path}”.`,
      });
    }
    if (m.unpinned_specs && m.unpinned_specs.length > 0) {
      ok = false;
      incompleteWorkspaces.add(m.workspace);
      issues.push({
        workspace: m.workspace,
        manifest_path: m.manifest_path,
        kind: 'unpinned_dependency_range',
        detail: `Unpinned dependency ranges in “${m.manifest_path}”: ${m.unpinned_specs.join(', ')}`,
      });
    }
    if (ok) completeManifests += 1;
  }

  for (const skipped of scan.scan.skipped ?? []) {
    issues.push({
      workspace: 'scan',
      manifest_path: skipped.engine,
      kind: 'skipped_or_failed_scanner',
      detail: `Engine “${skipped.engine}” didn’t complete: ${skipped.reason}`,
    });
  }

  if (scan.truncated || scan.scan.truncated) {
    issues.push({
      workspace: 'scan',
      manifest_path: scan.scan.id,
      kind: 'truncated_scan',
      detail: 'Report findings were truncated; inventory is partial.',
    });
  }

  const totalManifests = manifests.length;
  const coveragePercent =
    totalManifests === 0
      ? issues.length === 0
        ? 100
        : 0
      : Math.min(100, Math.floor((completeManifests * 100) / totalManifests));

  return {
    report_id: scan.scan.id,
    complete: issues.length === 0,
    total_manifests: totalManifests,
    complete_manifests: completeManifests,
    coverage_percent: coveragePercent,
    incomplete_workspaces: [...incompleteWorkspaces].sort(),
    issues,
    affected_traces: scan.findings.map((f) => traceRefForFinding(scan, f, dupLinks)),
  };
}

// ---------------------------------------------------------------------------
// OT-18.15: Display the database snapshot date used by a saved report
// ---------------------------------------------------------------------------

export interface EngineDatabaseSnapshot {
  engine: string;
  engine_version: string;
  /** Engine installation/update timestamp, kept separate from advisory DB snapshots. */
  engine_updated_at: string | null;
  /** Advisory database snapshot timestamp (strictly from `provenance.db_updated_at`). */
  db_snapshot_date: string | null;
  db_digest: string | null;
  rule_pack_revision: string | null;
  age_hours_at_report: number | null;
  stale: boolean;
  traces: ReportTraceRef[];
}

export interface DatabaseSnapshotSummary {
  report_id: string;
  report_created_at: string;
  engines: EngineDatabaseSnapshot[];
  any_snapshot_recorded: boolean;
  any_stale: boolean;
}

export function extractDatabaseSnapshots(
  scan: ReportScanInput,
  staleAfterHours = 72,
): DatabaseSnapshotSummary {
  const dupLinks = detectDuplicateLinks(scan);
  const reportMs = Date.parse(scan.scan.created_at);
  const engines: EngineDatabaseSnapshot[] = [];
  let anySnapshotRecorded = false;
  let anyStale = false;

  for (const run of scan.scan.engines) {
    const engineUpdatedAt = run.version.updated_at?.trim() || null;
    // Strictly use recorded advisory database snapshot metadata — NEVER fall
    // back to engine installation/update time (OT-18.15).
    const dbDate = run.provenance?.db_updated_at?.trim() || null;
    const dbDigest = run.provenance?.db_digest ?? null;
    const rulePack = run.provenance?.rule_pack_revision ?? null;

    if (dbDate) anySnapshotRecorded = true;
    const snapMs = dbDate ? Date.parse(dbDate) : NaN;
    const ageHours =
      Number.isFinite(reportMs) && Number.isFinite(snapMs)
        ? Math.max(0, Math.floor((reportMs - snapMs) / 3_600_000))
        : null;
    const stale = ageHours !== null && ageHours > Math.max(1, staleAfterHours);
    if (stale) anyStale = true;

    const traces = scan.findings
      .filter((f) => f.engine.toLowerCase() === run.name.toLowerCase())
      .map((f) => traceRefForFinding(scan, f, dupLinks));

    engines.push({
      engine: run.name,
      engine_version: run.version.version,
      engine_updated_at: engineUpdatedAt,
      db_snapshot_date: dbDate,
      db_digest: dbDigest,
      rule_pack_revision: rulePack,
      age_hours_at_report: ageHours,
      stale,
      traces,
    });
  }

  return {
    report_id: scan.scan.id,
    report_created_at: scan.scan.created_at,
    engines,
    any_snapshot_recorded: anySnapshotRecorded,
    any_stale: anyStale,
  };
}

// ---------------------------------------------------------------------------
// OT-18.16: Distinguish unavailable reachability data from confirmed lack of use
// ---------------------------------------------------------------------------

export type ReachabilityCertainty =
  | 'confirmed_reachable'
  | 'confirmed_not_used'
  | 'flow_reported_unverified'
  | 'reachability_unavailable';

export interface ReachabilityAssessment {
  trace: ReportTraceRef;
  certainty: ReachabilityCertainty;
  confirmed_unused: boolean;
  analyzer_available: boolean;
  explanation: string;
}

function normRootStr(raw: string): string {
  return raw.trim().replace(/\\/g, '/').replace(/\/+$/, '');
}

function textMentionsRoot(reasonLower: string, normRoot: string): boolean {
  if (!normRoot) return false;
  const rootLower = normRoot.toLowerCase();
  if (reasonLower.includes(rootLower)) return true;
  const base = rootLower.split('/').pop() ?? '';
  if (base.length < 2) return false;
  let idx = reasonLower.indexOf(base);
  while (idx >= 0) {
    const before = idx === 0 ? '' : reasonLower[idx - 1];
    const after = idx + base.length >= reasonLower.length ? '' : reasonLower[idx + base.length];
    const beforeOk = !before || !/[a-z0-9_-]/.test(before);
    const afterOk = !after || !/[a-z0-9_-]/.test(after);
    if (beforeOk && afterOk) return true;
    idx = reasonLower.indexOf(base, idx + 1);
  }
  return false;
}

function skippedNoteAffectsFindingReachability(
  finding: { engine: string; check: string; root: string; path: string; rule: string },
  note: { engine: string; reason: string; failed?: boolean },
  scannedRoots: readonly string[],
): boolean {
  const noteEng = note.engine.trim().toLowerCase();
  const findEng = finding.engine.trim().toLowerCase();
  const pathLower = finding.path.toLowerCase();
  const isGoFinding =
    pathLower.endsWith('go.mod') ||
    pathLower.endsWith('go.sum') ||
    pathLower.endsWith('.go') ||
    finding.rule.toUpperCase().startsWith('GO-');
  const reasonLower = note.reason.toLowerCase();

  const analyzerMatches =
    noteEng === findEng ||
    (noteEng === 'govulncheck' && isGoFinding) ||
    (noteEng === 'otto-reachability' && finding.check === 'vulnerability') ||
    (finding.check === 'vulnerability' &&
      noteEng === 'osv-scanner' &&
      (findEng === 'osv-scanner' ||
        reasonLower.includes('reachability') ||
        reasonLower.includes('call-graph')));
  if (!analyzerMatches) return false;

  // Scope incomplete evidence to the affected root so a failure in root B does
  // not mark root A's confirmed no_call_found as unavailable (OT-18.16).
  const findRoot = normRootStr(finding.root);
  if (findRoot && textMentionsRoot(reasonLower, findRoot)) return true;
  const mentionsOtherRoot = scannedRoots.some((r) => {
    const nr = normRootStr(r);
    return nr.length > 0 && nr !== findRoot && textMentionsRoot(reasonLower, nr);
  });
  if (mentionsOtherRoot) return false;
  return true;
}

export interface FindingReachabilityCertainty {
  certainty: ReachabilityCertainty;
  confirmed_unused: boolean;
  analyzer_available: boolean;
  explanation: string;
}

/**
 * Single canonical reachability certainty decision shared across finding
 * details (`Reachability.svelte`), report summary (`ReportQualityModal.svelte`),
 * and Rust `assess_reachability_certainty` (OT-18.16).
 */
export function assessFindingReachabilityCertainty(
  finding: {
    engine: string;
    check: string;
    root: string;
    path: string;
    rule: string;
    reachability?: { state: string } | null;
  },
  skipped: readonly { engine: string; reason: string; failed?: boolean }[] = [],
  scannedRoots: readonly string[] = [],
): FindingReachabilityCertainty {
  const state = finding.reachability?.state ?? null;

  if (state === 'called') {
    return {
      certainty: 'confirmed_reachable',
      confirmed_unused: false,
      analyzer_available: true,
      explanation: 'Call-graph analysis confirmed a reachable path to the affected symbol.',
    };
  }
  if (state === 'no_call_found') {
    const analyzerSkipped = skipped.some((note) =>
      skippedNoteAffectsFindingReachability(finding, note, scannedRoots),
    );
    if (analyzerSkipped) {
      return {
        certainty: 'reachability_unavailable',
        confirmed_unused: false,
        analyzer_available: false,
        explanation:
          'Reachability analyzer didn’t complete for this root; absence of calls isn’t confirmed.',
      };
    }
    return {
      certainty: 'confirmed_not_used',
      confirmed_unused: true,
      analyzer_available: true,
      explanation: 'Symbol-level call-graph analysis ran and found no call in this build.',
    };
  }
  if (state === 'flow_reported') {
    return {
      certainty: 'flow_reported_unverified',
      confirmed_unused: false,
      analyzer_available: true,
      explanation: 'Static analyzer reported a candidate flow; runtime reachability is unverified.',
    };
  }

  return {
    certainty: 'reachability_unavailable',
    confirmed_unused: false,
    analyzer_available: false,
    explanation:
      finding.check === 'vulnerability'
        ? 'Reachability data is unavailable (dependency-only match); don’t treat as confirmed unused.'
        : 'No call-graph reachability analysis was performed for this finding; treat usage as unknown.',
  };
}

export function assessReachabilityCertainty(scan: ReportScanInput): ReachabilityAssessment[] {
  const dupLinks = detectDuplicateLinks(scan);
  const skipped = scan.scan.skipped ?? [];
  const scannedRoots = scan.scan.scanned_roots ?? [];

  return scan.findings.map((finding) => {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const verdict = assessFindingReachabilityCertainty(finding, skipped, scannedRoots);
    return {
      trace,
      ...verdict,
    };
  });
}

// ---------------------------------------------------------------------------
// OT-18.17: Route unresolved ownership to the repository maintainer
// ---------------------------------------------------------------------------

export interface OwnershipRule {
  path_prefix: string;
  owner: string;
  active: boolean;
}

export interface OwnershipRoutingResult {
  trace: ReportTraceRef;
  assigned_owner: string;
  routed_to_maintainer: boolean;
  routing_reason: string;
  matched_rule: string | null;
}

export function routeUnresolvedOwnership(
  scan: ReportScanInput,
  rules: readonly OwnershipRule[],
  repositoryMaintainer: string,
): OwnershipRoutingResult[] {
  const dupLinks = detectDuplicateLinks(scan);

  return scan.findings.map((finding) => {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const normPath = finding.path.replace(/^\.\//, '');
    let best: { rule: OwnershipRule; len: number } | null = null;
    for (const rule of rules) {
      const prefix = rule.path_prefix.trim().replace(/^\.\//, '').replace(/\/+$/, '');
      const matched = prefix === '' || normPath === prefix || normPath.startsWith(`${prefix}/`);
      if (matched && (!best || prefix.length > best.len)) {
        best = { rule, len: prefix.length };
      }
    }

    if (best && best.rule.active && best.rule.owner.trim().length > 0) {
      return {
        trace,
        assigned_owner: best.rule.owner,
        routed_to_maintainer: false,
        routing_reason: `Matched active ownership rule “${best.rule.path_prefix}”`,
        matched_rule: best.rule.path_prefix,
      };
    }

    if (best) {
      return {
        trace,
        assigned_owner: repositoryMaintainer,
        routed_to_maintainer: true,
        routing_reason: `Matched owner “${best.rule.owner}” for “${best.rule.path_prefix}” is inactive; routed to repository maintainer “${repositoryMaintainer}”.`,
        matched_rule: best.rule.path_prefix,
      };
    }

    return {
      trace,
      assigned_owner: repositoryMaintainer,
      routed_to_maintainer: true,
      routing_reason: `No ownership rule matched “${finding.path}”; routed to repository maintainer “${repositoryMaintainer}”.`,
      matched_rule: null,
    };
  });
}

// ---------------------------------------------------------------------------
// OT-18.18: Track time from confirmed issue to verified resolution
// ---------------------------------------------------------------------------

export interface FindingLifecycleInput {
  finding_fingerprint: string;
  first_detected_at: string;
  confirmed_at?: string | null;
  verified_resolved_at?: string | null;
  resolution_verified: boolean;
}

export interface ResolutionTimelineEntry {
  trace: ReportTraceRef;
  confirmed_at: string | null;
  verified_resolved_at: string | null;
  resolution_verified: boolean;
  time_to_confirm_secs: number | null;
  confirmed_to_verified_secs: number | null;
  elapsed_open_since_confirmed_secs: number | null;
  within_sla: boolean | null;
}

export interface ResolutionTimelineSummary {
  report_id: string;
  verified_resolved_count: number;
  open_confirmed_count: number;
  unverified_closure_count: number;
  median_confirmed_to_verified_secs: number | null;
  entries: ResolutionTimelineEntry[];
}

export function trackResolutionTimelines(
  scan: ReportScanInput,
  lifecycles: readonly FindingLifecycleInput[],
  nowIso: string,
  slaSecs: number,
): ResolutionTimelineSummary {
  const dupLinks = detectDuplicateLinks(scan);
  const nowMs = Date.parse(nowIso);
  const byFp = new Map<string, FindingLifecycleInput>();
  for (const lc of lifecycles) byFp.set(lc.finding_fingerprint, lc);

  const entries: ResolutionTimelineEntry[] = [];
  const verifiedDurations: number[] = [];
  let openConfirmedCount = 0;
  let unverifiedClosureCount = 0;

  for (const finding of scan.findings) {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const lc = byFp.get(finding.fingerprint) ?? (trace.duplicate_of ? byFp.get(trace.duplicate_of) : undefined);
    if (!lc) continue;

    const detectedMs = Date.parse(lc.first_detected_at);
    const confirmedMs = lc.confirmed_at ? Date.parse(lc.confirmed_at) : NaN;
    const resolvedMs = lc.verified_resolved_at ? Date.parse(lc.verified_resolved_at) : NaN;

    const timeToConfirm =
      Number.isFinite(detectedMs) && Number.isFinite(confirmedMs) && confirmedMs >= detectedMs
        ? Math.floor((confirmedMs - detectedMs) / 1000)
        : null;

    let effectiveVerified = lc.resolution_verified;
    let confirmedToVerified: number | null = null;
    let elapsedOpen: number | null = null;
    let withinSla: boolean | null = null;

    if (lc.resolution_verified) {
      if (Number.isFinite(confirmedMs) && Number.isFinite(resolvedMs)) {
        if (resolvedMs >= confirmedMs) {
          confirmedToVerified = Math.floor((resolvedMs - confirmedMs) / 1000);
          withinSla = confirmedToVerified <= slaSecs;
          if (trace.disposition !== 'duplicate') verifiedDurations.push(confirmedToVerified);
        } else {
          // Reject reversed timestamp ordering instead of clamping to 0s (OT-18.18).
          effectiveVerified = false;
          unverifiedClosureCount += 1;
        }
      }
    } else {
      if (Number.isFinite(resolvedMs)) unverifiedClosureCount += 1;
      if (Number.isFinite(confirmedMs) && Number.isFinite(nowMs) && nowMs >= confirmedMs) {
        elapsedOpen = Math.floor((nowMs - confirmedMs) / 1000);
        withinSla = elapsedOpen <= slaSecs;
        if (trace.disposition !== 'duplicate') openConfirmedCount += 1;
      }
    }

    entries.push({
      trace,
      confirmed_at: lc.confirmed_at ?? null,
      verified_resolved_at: effectiveVerified ? (lc.verified_resolved_at ?? null) : null,
      resolution_verified: effectiveVerified,
      time_to_confirm_secs: timeToConfirm,
      confirmed_to_verified_secs: confirmedToVerified,
      elapsed_open_since_confirmed_secs: elapsedOpen,
      within_sla: withinSla,
    });
  }

  verifiedDurations.sort((a, b) => a - b);
  const median =
    verifiedDurations.length > 0 ? verifiedDurations[Math.floor(verifiedDurations.length / 2)] : null;

  return {
    report_id: scan.scan.id,
    verified_resolved_count: verifiedDurations.length,
    open_confirmed_count: openConfirmedCount,
    unverified_closure_count: unverifiedClosureCount,
    median_confirmed_to_verified_secs: median,
    entries,
  };
}

/**
 * Derive lifecycle inputs from recorded confirmation/resolution annotations and
 * persisted lifecycle events when explicit lifecycles are not supplied (OT-18.18).
 */
export function deriveLifecyclesFromScan(
  scan: ReportScanInput,
  persistedEvents: readonly FindingLifecycleInput[] = [],
): FindingLifecycleInput[] {
  const byFp = new Map<string, FindingLifecycleInput>(
    persistedEvents.map((e) => [e.finding_fingerprint, e]),
  );
  const dupLinks = detectDuplicateLinks(scan);
  const detectedAt = scan.scan.created_at;

  for (const finding of scan.findings) {
    if (byFp.has(finding.fingerprint)) continue;
    const trace = traceRefForFinding(scan, finding, dupLinks);
    if (trace.disposition === 'duplicate') continue;
    const outcome = scan.annotations.outcomes?.[finding.fingerprint];
    if (trace.disposition === 'resolved') {
      byFp.set(finding.fingerprint, {
        finding_fingerprint: finding.fingerprint,
        first_detected_at: detectedAt,
        confirmed_at: detectedAt,
        verified_resolved_at: scan.scan.finished_at ?? detectedAt,
        resolution_verified: false, // Unverified until a verified clean rescan/event records verification.
      });
    } else if (outcome === 'confirmed' || trace.disposition === 'in_progress') {
      byFp.set(finding.fingerprint, {
        finding_fingerprint: finding.fingerprint,
        first_detected_at: detectedAt,
        confirmed_at: detectedAt,
        verified_resolved_at: null,
        resolution_verified: false,
      });
    }
  }
  return [...byFp.values()];
}

// ---------------------------------------------------------------------------
// OT-18.19: Highlight reports created against uncommitted changes
// ---------------------------------------------------------------------------

export interface UncommittedReportAssessment {
  report_id: string;
  working_tree_status: 'clean' | 'dirty' | 'unavailable';
  has_vcs_provenance: boolean;
  has_uncommitted_changes: boolean;
  eligible_for_clean_release_proof: boolean;
  dirty_branches: string[];
  dirty_revisions: string[];
  banner_title: string;
  banner_detail: string;
  traces: ReportTraceRef[];
}

export function assessUncommittedReport(scan: ReportScanInput): UncommittedReportAssessment {
  const dupLinks = detectDuplicateLinks(scan);
  const vcsList = scan.scan.vcs_provenance ?? [];
  const dirtyBranches: string[] = [];
  const dirtyRevisions: string[] = [];

  for (const vcs of vcsList) {
    const isDirty = vcs.dirty_status === 'dirty' || vcs.dirty === true;
    if (isDirty) {
      if (vcs.branch) dirtyBranches.push(vcs.branch);
      if (vcs.revision_id) dirtyRevisions.push(vcs.revision_id);
    }
  }

  const hasDirty = vcsList.some((v) => v.dirty_status === 'dirty' || v.dirty === true);
  const scannedRootsCount = scan.scan.scanned_roots?.length ?? 0;
  const missingRootProvenance = scannedRootsCount > 0 && vcsList.length < scannedRootsCount;
  const hasUnavailable =
    vcsList.length === 0 ||
    missingRootProvenance ||
    vcsList.some((v) => v.dirty_status === 'unavailable');
  const working_tree_status: 'clean' | 'dirty' | 'unavailable' = hasDirty
    ? 'dirty'
    : hasUnavailable
      ? 'unavailable'
      : 'clean';
  const eligible = working_tree_status === 'clean';
  const banner_title = hasDirty
    ? 'Report created against uncommitted changes'
    : hasUnavailable
      ? 'Git working-tree cleanliness unavailable'
      : 'Clean committed revision';
  const banner_detail = hasDirty
    ? `Scanned repository had a dirty working tree (${dirtyBranches.length > 0 ? dirtyBranches.join(', ') : 'working tree modified'}). Findings may not match any committed revision and can’t certify a clean release.`
    : hasUnavailable
      ? 'Git working-tree status was unavailable or unrecorded for one or more roots; clean-commit release proof can’t be certified.'
      : 'All scanned repositories were clean at the recorded Git revision.';

  return {
    report_id: scan.scan.id,
    working_tree_status,
    has_vcs_provenance: vcsList.length > 0,
    has_uncommitted_changes: hasDirty,
    eligible_for_clean_release_proof: eligible,
    dirty_branches: dirtyBranches,
    dirty_revisions: dirtyRevisions,
    banner_title,
    banner_detail,
    traces: scan.findings.map((f) => traceRefForFinding(scan, f, dupLinks)),
  };
}
