// Unified Pass 5 Security Report Quality API (OT-18.04 .. OT-18.25).

export * from './reportQualityTypes.ts';
export * from './reportQualityWaivers.ts';
export * from './reportQualityDependencies.ts';
export * from './reportQualityProvenance.ts';
export * from './reportQualityGovernance.ts';
export * from './reportQualityStore.ts';

import type { ReportScanInput } from './reportQualityTypes.ts';
import {
  deriveOrphanedSuppressionsForScan,
  deriveSeverityDivergencesForScan,
  detectMultiVersionWaivers,
  planExpiryNotifications,
  type ConfiguredSuppression,
  type ExpiryNotification,
  type MultiVersionWaiverMatch,
  type OrphanedSuppression,
  type SeverityDivergenceExplanation,
  type SourceSeverityAssessment,
  type WaiverDescriptor,
} from './reportQualityWaivers.ts';
import {
  deriveWorkspacesFromScan,
  groupCompatibleUpgradeSets,
  inferParentChainsFromScan,
  mapPackagesToWorkspaces,
  separateDirectAndTransitive,
  traceInheritedLicenseDecisions,
  type CompatibleUpgradeSet,
  type DirectPackagesInput,
  type DirectVsTransitiveBreakdown,
  type InheritedLicenseDecision,
  type PackageLicenseDecision,
  type WorkspaceDefinition,
  type WorkspacePackageOwnership,
} from './reportQualityDependencies.ts';
import {
  assessReachabilityCertainty,
  assessUncommittedReport,
  deriveLifecyclesFromScan,
  deriveManifestHealthFromScan,
  exposeIncompleteManifests,
  extractDatabaseSnapshots,
  routeUnresolvedOwnership,
  trackResolutionTimelines,
  type DatabaseSnapshotSummary,
  type FindingLifecycleInput,
  type ManifestHealthInput,
  type OwnershipRoutingResult,
  type OwnershipRule,
  type PartialInventoryReport,
  type ReachabilityAssessment,
  type ResolutionTimelineSummary,
  type UncommittedReportAssessment,
} from './reportQualityProvenance.ts';
import {
  attachInternalRemediationGuidance,
  identifyCiReviewExceptionImpact,
  previewSanitizedExport,
  recordReviewerConfidence,
  relocateEvidenceLinks,
  type AttachedGuidanceMatch,
  type CiReviewExceptionImpact,
  type CiReviewPolicy,
  type ConfidenceAssessment,
  type ConfidenceInput,
  type InternalRemediationGuidance,
  type RelocatedEvidenceLink,
  type RepoMoveMapping,
  type SanitizedExportPreview,
  type SavedReviewCounts,
} from './reportQualityGovernance.ts';

export interface ReportQualitySnapshotOptions {
  nowIso?: string;
  fallbackMaintainer?: string;
  waivers?: readonly WaiverDescriptor[];
  configuredSuppressions?: readonly ConfiguredSuppression[];
  activePackages?: ReadonlySet<string>;
  ownerByFingerprint?: ReadonlyMap<string, string>;
  ownershipRules?: readonly OwnershipRule[];
  directPackages?: DirectPackagesInput;
  workspaces?: readonly WorkspaceDefinition[];
  licenseDecisions?: readonly PackageLicenseDecision[];
  parentChains?: ReadonlyMap<string, readonly string[]>;
  manifests?: readonly ManifestHealthInput[];
  lifecycles?: readonly FindingLifecycleInput[];
  slaSecs?: number;
  secondaryAssessments?: ReadonlyMap<string, SourceSeverityAssessment>;
  primaryAssessments?: ReadonlyMap<string, SourceSeverityAssessment>;
  repoMoves?: readonly RepoMoveMapping[];
  ciPolicy?: CiReviewPolicy;
  previousReviewCounts?: Pick<SavedReviewCounts, 'open'> | null;
  daemonReviewCounts?: SavedReviewCounts | null;
  confidenceInputs?: readonly ConfidenceInput[];
  guidanceLibrary?: readonly InternalRemediationGuidance[];
}

export interface ReportQualitySnapshot {
  severityDivergences: SeverityDivergenceExplanation[];
  uncommitted: UncommittedReportAssessment;
  dbSnapshots: DatabaseSnapshotSummary;
  reachability: ReachabilityAssessment[];
  multiVersionWaivers: MultiVersionWaiverMatch[];
  expiringExceptions: ExpiryNotification[];
  orphanedSuppressions: OrphanedSuppression[];
  responsibilities: DirectVsTransitiveBreakdown;
  workspaces: WorkspaceDefinition[];
  workspaceOwnership: WorkspacePackageOwnership[];
  upgradeSets: CompatibleUpgradeSet[];
  inheritedLicenses: InheritedLicenseDecision[];
  manifestInventory: PartialInventoryReport;
  ownershipRouting: OwnershipRoutingResult[];
  resolutionTimelines: ResolutionTimelineSummary;
  sanitizedPreview: SanitizedExportPreview;
  relocatedLinks: RelocatedEvidenceLink[];
  ciExceptionImpact: CiReviewExceptionImpact;
  confidenceRecords: ConfidenceAssessment[];
  attachedGuidance: AttachedGuidanceMatch[];
}

export function buildReportQualitySnapshot(
  scan: ReportScanInput,
  nowIsoOrOptions: string | ReportQualitySnapshotOptions = new Date().toISOString(),
  fallbackMaintainerArg = 'repository-maintainer',
): ReportQualitySnapshot {
  const opts: ReportQualitySnapshotOptions =
    typeof nowIsoOrOptions === 'string'
      ? { nowIso: nowIsoOrOptions, fallbackMaintainer: fallbackMaintainerArg }
      : nowIsoOrOptions;

  const nowIso = opts.nowIso ?? new Date().toISOString();
  const fallbackMaintainer = opts.fallbackMaintainer ?? fallbackMaintainerArg;

  const ownershipRouting = routeUnresolvedOwnership(
    scan,
    opts.ownershipRules ?? [],
    fallbackMaintainer,
  );
  // Feed resolved active owners into expiry notifications while allowing
  // waiver author precedence when no active rule matched (OT-18.06, OT-18.17).
  const resolvedOwners = new Map<string, string>();
  for (const routed of ownershipRouting) {
    if (!routed.routed_to_maintainer) {
      resolvedOwners.set(routed.trace.finding_fingerprint, routed.assigned_owner);
    }
  }
  if (opts.ownerByFingerprint) {
    for (const [fp, owner] of opts.ownerByFingerprint) {
      resolvedOwners.set(fp, owner);
    }
  }

  const directPackages: DirectPackagesInput = opts.directPackages ?? new Set<string>();
  const workspaces = deriveWorkspacesFromScan(scan, opts.workspaces, opts.ownershipRules);
  const parentChains = inferParentChainsFromScan(scan, opts.parentChains);
  const manifests = deriveManifestHealthFromScan(scan, opts.manifests);
  const lifecycles = deriveLifecyclesFromScan(scan, opts.lifecycles ?? []);

  return {
    severityDivergences: deriveSeverityDivergencesForScan(
      scan,
      opts.secondaryAssessments ?? new Map(),
      opts.primaryAssessments ?? new Map(),
    ),
    uncommitted: assessUncommittedReport(scan),
    dbSnapshots: extractDatabaseSnapshots(scan, 72),
    reachability: assessReachabilityCertainty(scan),
    multiVersionWaivers: detectMultiVersionWaivers(scan, opts.waivers ?? []),
    expiringExceptions: planExpiryNotifications(
      scan,
      nowIso,
      14,
      resolvedOwners,
      fallbackMaintainer,
    ),
    orphanedSuppressions: deriveOrphanedSuppressionsForScan(
      scan,
      opts.configuredSuppressions,
      opts.activePackages,
    ),
    responsibilities: separateDirectAndTransitive(scan, directPackages),
    workspaces,
    workspaceOwnership: mapPackagesToWorkspaces(scan, workspaces),
    upgradeSets: groupCompatibleUpgradeSets(scan),
    inheritedLicenses: traceInheritedLicenseDecisions(
      scan,
      opts.licenseDecisions ?? [],
      parentChains,
    ),
    manifestInventory: exposeIncompleteManifests(scan, manifests),
    ownershipRouting,
    resolutionTimelines: trackResolutionTimelines(
      scan,
      lifecycles,
      nowIso,
      opts.slaSecs ?? 7 * 86_400,
    ),
    sanitizedPreview: previewSanitizedExport(scan),
    relocatedLinks: relocateEvidenceLinks(scan, opts.repoMoves ?? []),
    ciExceptionImpact: identifyCiReviewExceptionImpact(
      scan,
      opts.ciPolicy ?? { max_open: 0 },
      opts.previousReviewCounts ?? null,
      opts.daemonReviewCounts ?? null,
    ),
    confidenceRecords: recordReviewerConfidence(scan, opts.confidenceInputs ?? []),
    attachedGuidance: attachInternalRemediationGuidance(scan, opts.guidanceLibrary ?? []),
  };
}
