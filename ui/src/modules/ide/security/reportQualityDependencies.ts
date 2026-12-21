// Pass 5 Security Report Quality — Dependency maintenance, workspace ownership,
// constraint previews, compatible upgrade sets, downstream test scope &
// inherited license decisions (OT-18.08 .. OT-18.13).

import {
  classifySemverRisk,
  compareSemver,
  detectDuplicateLinks,
  isClosedDisposition,
  parseSemverTriple,
  traceRefForFinding,
  type ReportFindingInput,
  type ReportScanInput,
  type ReportTraceRef,
  type SemverRisk,
} from './reportQualityTypes.ts';
import {
  inferDependencyChainFromFinding as inferChainFromFinding,
  matchFindingWorkspace as matchWorkspace,
  normalizePathPrefix as normPrefix,
  stripPackageVersion as stripVersion,
  type WorkspaceDefinition,
} from './reportQualityDepImpact.ts';

export {
  estimateDownstreamTestScope,
  inferParentChainsFromScan,
  traceInheritedLicenseDecisions,
  type DownstreamTestScope,
  type InheritedLicenseDecision,
  type PackageLicenseDecision,
  type TestBlastRadius,
  type WorkspaceDefinition,
} from './reportQualityDepImpact.ts';

// ---------------------------------------------------------------------------
// OT-18.08: Separate direct maintenance responsibilities from transitive ones
// ---------------------------------------------------------------------------

export type DependencyResponsibility = 'direct' | 'transitive' | 'unknown';

export interface ResponsibilityEntry {
  trace: ReportTraceRef;
  responsibility: DependencyResponsibility;
  direct_parent: string | null;
  dependency_chain: string[];
  maintenance_action: string;
}

export interface DirectVsTransitiveBreakdown {
  direct: ResponsibilityEntry[];
  transitive: ResponsibilityEntry[];
  unknown: ResponsibilityEntry[];
}

/**
 * Infer direct dependency declarations from a saved report's lockfile chains
 * (chain length 2 = root -> direct package) and enriched SCA fix text when an
 * explicit manifest direct-package set is not separately provided (OT-18.08).
 */
export function inferDirectPackagesFromScan(
  scan: ReportScanInput,
  explicitDirect?: ReadonlySet<string>,
): Set<string> {
  const direct = new Set<string>(explicitDirect ?? []);
  if (explicitDirect && explicitDirect.size > 0) return direct;

  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    if (!pkg) continue;
    const chain = inferChainFromFinding(finding);
    if (chain.length === 2) {
      direct.add(pkg);
    } else if (chain.length > 2) {
      const parent = stripVersion(chain[1]);
      if (parent) direct.add(parent);
    }
    const fix = (finding.fix ?? '').toLowerCase();
    if (fix.startsWith('upgrade direct dependency ') || fix.startsWith('direct dependency:')) {
      direct.add(pkg);
    }
  }
  return direct;
}

export type DirectPackagesInput =
  | ReadonlySet<string>
  | ReadonlyMap<string, ReadonlySet<string>>;

function resolveScopedDirectSet(
  finding: ReportFindingInput,
  directPackages: DirectPackagesInput,
): { scoped: boolean; set: ReadonlySet<string> } {
  if (directPackages instanceof Set) {
    return { scoped: false, set: directPackages };
  }
  const map = directPackages as ReadonlyMap<string, ReadonlySet<string>>;
  const normPath = normPrefix(finding.path);
  let best: { set: ReadonlySet<string>; len: number } | null = null;
  for (const [prefixRaw, set] of map.entries()) {
    const prefix = normPrefix(prefixRaw);
    const matched = prefix === '' || normPath === prefix || normPath.startsWith(`${prefix}/`);
    if (matched && (!best || prefix.length > best.len)) {
      best = { set, len: prefix.length };
    }
  }
  return best ? { scoped: true, set: best.set } : { scoped: true, set: new Set() };
}

/**
 * Separate direct dependency maintenance responsibilities from transitive ones
 * using per-copy and per-workspace evidence (OT-18.08).
 *
 * A copy's own explicit dependency chain ALWAYS takes precedence over any
 * cross-workspace set: if package P is direct in workspace A but transitive
 * through Q in workspace B, B remains transitive via Q. Copies without chain
 * evidence or a recorded manifest direct set stay in `unknown`.
 */
export function separateDirectAndTransitive(
  scan: ReportScanInput,
  directPackages: DirectPackagesInput,
): DirectVsTransitiveBreakdown {
  const dupLinks = detectDuplicateLinks(scan);
  const out: DirectVsTransitiveBreakdown = { direct: [], transitive: [], unknown: [] };

  const findingByFp = new Map<string, ReportFindingInput>();
  for (const f of scan.findings) findingByFp.set(f.fingerprint, f);

  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    if (!pkg) continue;
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const chain = inferChainFromFinding(finding);
    const fixLower = (finding.fix ?? '').toLowerCase();
    const explicitDirectFix =
      fixLower.startsWith('upgrade direct dependency ') || fixLower.startsWith('direct dependency:');

    // 1. Per-copy explicit transitive chain (len > 2) ALWAYS wins so a
    //    transitive copy never loses its parent to another workspace's direct copy.
    if (chain.length > 2) {
      const parent = stripVersion(chain[1]);
      out.transitive.push({
        trace,
        responsibility: 'transitive',
        direct_parent: parent,
        dependency_chain: chain,
        maintenance_action: `Transitive via direct parent “${parent}”: upgrade “${parent}” or apply a scoped lockfile override for ${pkg}.`,
      });
      continue;
    }

    // 2. Per-copy explicit direct chain (len === 2) or explicit direct fix text.
    if (chain.length === 2 || explicitDirectFix) {
      out.direct.push({
        trace,
        responsibility: 'direct',
        direct_parent: null,
        dependency_chain: chain,
        maintenance_action: finding.fixed_version
          ? `Upgrade direct dependency ${pkg} to ${finding.fixed_version} in workspace manifest.`
          : `Review direct dependency ${pkg} in workspace manifest.`,
      });
      continue;
    }

    // 3. Same-lockfile duplicate fallback: ONLY inherit from the canonical
    //    finding when both live in the exact same (root, path) lockfile.
    const canonical = trace.duplicate_of ? findingByFp.get(trace.duplicate_of) : undefined;
    if (
      canonical &&
      canonical.root === finding.root &&
      canonical.path === finding.path
    ) {
      const canonChain = inferChainFromFinding(canonical);
      if (canonChain.length > 2) {
        const parent = stripVersion(canonChain[1]);
        out.transitive.push({
          trace,
          responsibility: 'transitive',
          direct_parent: parent,
          dependency_chain: canonChain,
          maintenance_action: `Transitive via direct parent “${parent}”: upgrade “${parent}” or apply a scoped lockfile override for ${pkg}.`,
        });
        continue;
      }
      if (canonChain.length === 2) {
        out.direct.push({
          trace,
          responsibility: 'direct',
          direct_parent: null,
          dependency_chain: canonChain,
          maintenance_action: finding.fixed_version
            ? `Upgrade direct dependency ${pkg} to ${finding.fixed_version} in workspace manifest.`
            : `Review direct dependency ${pkg} in workspace manifest.`,
        });
        continue;
      }
    }

    // 4. Caller-supplied direct package inventory (per-workspace map or explicit set).
    const { set: directSet } = resolveScopedDirectSet(finding, directPackages);
    const directLower = new Set([...directSet].map((p) => p.toLowerCase()));
    if (directLower.has(pkg.toLowerCase())) {
      out.direct.push({
        trace,
        responsibility: 'direct',
        direct_parent: null,
        dependency_chain: chain,
        maintenance_action: finding.fixed_version
          ? `Upgrade direct dependency ${pkg} to ${finding.fixed_version} in workspace manifest.`
          : `Review direct dependency ${pkg} in workspace manifest.`,
      });
    } else if (directLower.size > 0) {
      out.transitive.push({
        trace,
        responsibility: 'transitive',
        direct_parent: null,
        dependency_chain: chain,
        maintenance_action: `“${pkg}” is not declared as a direct dependency; inspect lockfile parents or apply a transitive override.`,
      });
    } else {
      // 5. Unknown relationship stays unclassified rather than guessed.
      out.unknown.push({
        trace,
        responsibility: 'unknown',
        direct_parent: null,
        dependency_chain: chain,
        maintenance_action: `Lockfile parent chain unavailable for “${pkg}”; inspect manifest before updating.`,
      });
    }
  }

  return out;
}

// ---------------------------------------------------------------------------
// OT-18.09: Map each affected package to its owning workspace
// ---------------------------------------------------------------------------

export interface WorkspacePackageOwnership {
  workspace_id: string;
  workspace_name: string;
  workspace_path: string;
  owner_team: string;
  affected_packages: string[];
  traces: ReportTraceRef[];
}

export interface WorkspaceOwnershipRuleInput {
  path_prefix: string;
  owner: string;
  active: boolean;
}

function resolveTeamFromRules(
  pathPrefix: string,
  ownershipRules?: readonly WorkspaceOwnershipRuleInput[],
): string | null {
  if (!ownershipRules || ownershipRules.length === 0) return null;
  const target = normPrefix(pathPrefix);
  let best: { owner: string; len: number } | null = null;
  for (const rule of ownershipRules) {
    if (!rule.active || !rule.owner.trim()) continue;
    const prefix = normPrefix(rule.path_prefix);
    const matched = prefix === '' || target === prefix || target.startsWith(`${prefix}/`);
    if (matched && (!best || prefix.length >= best.len)) {
      best = { owner: rule.owner.trim(), len: prefix.length };
    }
  }
  return best?.owner ?? null;
}

/**
 * Bind the report to real workspace definitions and configured ownership rules
 * (OT-18.09, OT-18.10, OT-18.12):
 * 1. Explicit caller-supplied `explicitWorkspaces`
 * 2. Recorded `scan.scan.workspaces` from the saved report
 * 3. Path-derived fallback ONLY when no workspace definitions were recorded:
 *    - Resolves `owner_team` from active `ownershipRules`, or `'unknown'` when
 *      no team is recorded (NEVER fabricates `${name}-team`).
 *    - Leaves `build_targets: []` and `test_command: null` instead of
 *      synthesizing fake targets or commands.
 */
export function deriveWorkspacesFromScan(
  scan: ReportScanInput,
  explicitWorkspaces?: readonly WorkspaceDefinition[],
  ownershipRules?: readonly WorkspaceOwnershipRuleInput[],
): WorkspaceDefinition[] {
  const source =
    explicitWorkspaces && explicitWorkspaces.length > 0
      ? explicitWorkspaces
      : scan.scan.workspaces && scan.scan.workspaces.length > 0
        ? scan.scan.workspaces
        : null;

  if (source) {
    return source.map((ws) => {
      const recordedTeam = ws.owner_team?.trim() ?? '';
      const isUnknownTeam =
        !recordedTeam ||
        recordedTeam.toLowerCase() === 'unknown' ||
        recordedTeam.toLowerCase() === 'unassigned';
      const ruleTeam = resolveTeamFromRules(ws.path_prefix, ownershipRules);
      return {
        ...ws,
        owner_team: isUnknownTeam ? (ruleTeam ?? 'unknown') : recordedTeam,
      };
    });
  }

  const byPrefix = new Map<string, { name: string; deps: Set<string> }>();
  for (const finding of scan.findings) {
    const clean = normPrefix(finding.path);
    const parts = clean.split('/');
    let prefix = '';
    let name = 'root';
    if (
      parts.length >= 2 &&
      ['packages', 'apps', 'services', 'crates', 'libs', 'modules'].includes(parts[0].toLowerCase())
    ) {
      prefix = `${parts[0]}/${parts[1]}`;
      name = parts[1];
    } else if (parts.length >= 2) {
      prefix = parts[0];
      name = parts[0];
    }
    const existing = byPrefix.get(prefix) ?? { name, deps: new Set<string>() };
    if (finding.package_name) existing.deps.add(finding.package_name);
    byPrefix.set(prefix, existing);
  }
  return [...byPrefix.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([prefix, info]) => ({
      workspace_id: prefix ? `ws-${info.name}` : 'root',
      name: info.name,
      path_prefix: prefix,
      owner_team: resolveTeamFromRules(prefix, ownershipRules) ?? 'unknown',
      build_targets: [],
      test_command: null,
      dependencies: [...info.deps].sort(),
    }));
}

export function mapPackagesToWorkspaces(
  scan: ReportScanInput,
  workspaces: readonly WorkspaceDefinition[],
): WorkspacePackageOwnership[] {
  const dupLinks = detectDuplicateLinks(scan);
  const grouped = new Map<
    string,
    {
      workspace_name: string;
      workspace_path: string;
      owner_team: string;
      packages: Set<string>;
      traces: ReportTraceRef[];
    }
  >();

  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    if (!pkg) continue;
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const ws = matchWorkspace(finding, workspaces);
    const id = ws?.workspace_id ?? 'root';
    let entry = grouped.get(id);
    if (!entry) {
      entry = {
        workspace_name: ws?.name ?? 'Root workspace',
        workspace_path: ws?.path_prefix ?? finding.root,
        owner_team: ws?.owner_team?.trim() || 'unknown',
        packages: new Set(),
        traces: [],
      };
      grouped.set(id, entry);
    }
    entry.packages.add(pkg);
    entry.traces.push(trace);
  }

  return [...grouped.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([workspace_id, e]) => ({
      workspace_id,
      workspace_name: e.workspace_name,
      workspace_path: e.workspace_path,
      owner_team: e.owner_team,
      affected_packages: [...e.packages].sort(),
      traces: e.traces,
    }));
}

// ---------------------------------------------------------------------------
// OT-18.10: Preview affected builds before changing a shared version constraint
// ---------------------------------------------------------------------------

export interface ConstraintChangePreview {
  package_name: string;
  current_constraint: string;
  proposed_constraint: string;
  semver_risk: SemverRisk;
  affected_workspaces: string[];
  affected_build_targets: string[];
  impacted_traces: ReportTraceRef[];
  summary: string;
}

export function previewSharedConstraintChange(
  scan: ReportScanInput,
  workspaces: readonly WorkspaceDefinition[],
  packageName: string,
  currentConstraint: string,
  proposedConstraint: string,
): ConstraintChangePreview {
  const dupLinks = detectDuplicateLinks(scan);
  const pkgLower = packageName.toLowerCase();
  const affectedWs = new Set<string>();
  const queue: string[] = [];

  // Seed traversal with BOTH direct declarations AND workspaces matched by
  // transitive findings BEFORE propagating inter-workspace dependencies so an
  // A -> B chain is never omitted when A only has a finding match (OT-18.10).
  for (const ws of workspaces) {
    if ((ws.dependencies ?? []).some((d) => d.toLowerCase() === pkgLower)) {
      if (!affectedWs.has(ws.workspace_id)) {
        affectedWs.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
    }
  }

  const impacted_traces: ReportTraceRef[] = [];
  for (const finding of scan.findings) {
    if (finding.package_name?.toLowerCase() === pkgLower) {
      const ws = matchWorkspace(finding, workspaces);
      if (ws && !affectedWs.has(ws.workspace_id)) {
        affectedWs.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
      impacted_traces.push(traceRefForFinding(scan, finding, dupLinks));
    }
  }

  while (queue.length > 0) {
    const cur = queue.shift()!;
    const curName = workspaces.find((w) => w.workspace_id === cur)?.name ?? cur;
    for (const ws of workspaces) {
      if (affectedWs.has(ws.workspace_id)) continue;
      const dep = (ws.dependencies ?? []).some(
        (d) => d.toLowerCase() === cur.toLowerCase() || d.toLowerCase() === curName.toLowerCase(),
      );
      if (dep) {
        affectedWs.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
    }
  }

  const buildTargets = new Set<string>();
  for (const ws of workspaces) {
    if (affectedWs.has(ws.workspace_id)) {
      for (const target of ws.build_targets ?? []) buildTargets.add(target);
    }
  }

  const semver_risk = classifySemverRisk(currentConstraint, proposedConstraint);
  const wsList = [...affectedWs].sort();
  const buildList = [...buildTargets].sort();

  return {
    package_name: packageName,
    current_constraint: currentConstraint,
    proposed_constraint: proposedConstraint,
    semver_risk,
    affected_workspaces: wsList,
    affected_build_targets: buildList,
    impacted_traces,
    summary: `Changing ${packageName} (${currentConstraint} → ${proposedConstraint}, ${semver_risk}) impacts ${wsList.length} workspaces, ${buildList.length} build targets, and ${impacted_traces.length} report items.`,
  };
}

// ---------------------------------------------------------------------------
// OT-18.11: Group remediation suggestions by compatible upgrade sets
// ---------------------------------------------------------------------------

export interface CompatibleUpgradeSet {
  set_id: string;
  package_name: string;
  target_major: number | null;
  recommended_version: string;
  semver_risk: SemverRisk;
  actionable_traces: ReportTraceRef[];
  duplicate_traces: ReportTraceRef[];
  resolved_traces: ReportTraceRef[];
  summary: string;
}

function semverRiskRank(risk: SemverRisk): number {
  switch (risk) {
    case 'major_breaking':
      return 3;
    case 'minor':
      return 2;
    case 'patch':
      return 1;
    default:
      return 0;
  }
}

export function groupCompatibleUpgradeSets(scan: ReportScanInput): CompatibleUpgradeSet[] {
  const dupLinks = detectDuplicateLinks(scan);
  const groups = new Map<
    string,
    {
      package_name: string;
      target_major: number | null;
      maxSemver: [number, number, number] | null;
      recommended_version: string;
      installedVersions: Set<string>;
      actionable: ReportTraceRef[];
      duplicates: ReportTraceRef[];
      resolved: ReportTraceRef[];
    }
  >();

  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    const fixed = finding.fixed_version?.trim();
    if (!pkg || !fixed) continue;
    const parsed = parseSemverTriple(fixed);
    const major = parsed ? parsed[0] : null;
    const key = `${pkg.toLowerCase()}\0${major ?? 'unversioned'}`;
    let acc = groups.get(key);
    if (!acc) {
      acc = {
        package_name: pkg,
        target_major: major,
        maxSemver: parsed,
        recommended_version: fixed,
        installedVersions: new Set<string>(),
        actionable: [],
        duplicates: [],
        resolved: [],
      };
      groups.set(key, acc);
    }
    if (parsed && acc.maxSemver && compareSemver(parsed, acc.maxSemver) > 0) {
      acc.maxSemver = parsed;
      acc.recommended_version = fixed;
    }
    const inst = finding.installed_version?.trim();
    if (inst) acc.installedVersions.add(inst);

    const trace = traceRefForFinding(scan, finding, dupLinks);
    if (trace.disposition === 'duplicate') acc.duplicates.push(trace);
    else if (isClosedDisposition(trace.disposition)) acc.resolved.push(trace);
    else acc.actionable.push(trace);
  }

  return [...groups.values()]
    .sort((a, b) => a.package_name.localeCompare(b.package_name) || (a.target_major ?? -1) - (b.target_major ?? -1))
    .map((acc) => {
      // Compute worst-case semver risk across EVERY affected copy so the
      // verdict is strictly order-independent (OT-18.11).
      let semver_risk: SemverRisk = 'unknown';
      for (const inst of acc.installedVersions) {
        const risk = classifySemverRisk(inst, acc.recommended_version);
        if (semverRiskRank(risk) > semverRiskRank(semver_risk)) {
          semver_risk = risk;
        }
      }
      const byFp = (a: ReportTraceRef, b: ReportTraceRef) =>
        a.finding_fingerprint.localeCompare(b.finding_fingerprint);
      acc.actionable.sort(byFp);
      acc.duplicates.sort(byFp);
      acc.resolved.sort(byFp);

      const majorTag = acc.target_major !== null ? `v${acc.target_major}` : 'unversioned';
      return {
        set_id: `upgrade:${acc.package_name.toLowerCase()}:${majorTag}`,
        package_name: acc.package_name,
        target_major: acc.target_major,
        recommended_version: acc.recommended_version,
        semver_risk,
        actionable_traces: acc.actionable,
        duplicate_traces: acc.duplicates,
        resolved_traces: acc.resolved,
        summary: `Upgrade ${acc.package_name} to ${acc.recommended_version} (${semver_risk}): ${acc.actionable.length} open, ${acc.duplicates.length} duplicate, ${acc.resolved.length} resolved.`,
      };
    });
}
