// Pass 5 Security Report Quality — Downstream test scope estimation &
// inherited license decisions (OT-18.12, OT-18.13), plus shared workspace
// matching and dependency-chain helpers used by `reportQualityDependencies.ts`.

import {
  classifySemverRisk,
  detectDuplicateLinks,
  traceRefForFinding,
  type ReportFindingInput,
  type ReportScanInput,
  type ReportTraceRef,
  type SemverRisk,
} from './reportQualityTypes.ts';

export interface WorkspaceDefinition {
  workspace_id: string;
  name: string;
  path_prefix: string;
  owner_team: string;
  build_targets?: string[];
  test_command?: string | null;
  dependencies?: string[];
}

export function stripPackageVersion(sym: string): string {
  const base = (sym.split(' (via ')[0] ?? sym).trim();
  if (base.startsWith('@')) {
    const at = base.indexOf('@', 1);
    return at > 0 ? base.slice(0, at) : base;
  }
  const at = base.indexOf('@');
  return at > 0 ? base.slice(0, at) : base;
}

export function inferDependencyChainFromFinding(finding: ReportFindingInput): string[] {
  return (finding.reachability?.steps ?? [])
    .map((s) => s.symbol?.trim() ?? '')
    .filter((s) => s.length > 0);
}

export function normalizePathPrefix(raw: string): string {
  return raw.trim().replace(/^\.\//, '').replace(/\/+$/, '');
}

export function matchFindingWorkspace(
  finding: ReportFindingInput,
  workspaces: readonly WorkspaceDefinition[],
): WorkspaceDefinition | null {
  const path = normalizePathPrefix(finding.path);
  let best: { ws: WorkspaceDefinition; len: number } | null = null;
  for (const ws of workspaces) {
    const prefix = normalizePathPrefix(ws.path_prefix);
    const matched = prefix === '' || path === prefix || path.startsWith(`${prefix}/`);
    if (matched && (!best || prefix.length > best.len)) {
      best = { ws, len: prefix.length };
    }
  }
  return best?.ws ?? null;
}

// ---------------------------------------------------------------------------
// OT-18.12: Estimate downstream test scope for a proposed dependency update
// ---------------------------------------------------------------------------

export type TestBlastRadius = 'narrow' | 'moderate' | 'broad';

export interface DownstreamTestScope {
  package_name: string;
  from_version: string;
  to_version: string;
  semver_risk: SemverRisk;
  blast_radius: TestBlastRadius;
  directly_affected_workspaces: string[];
  transitively_affected_workspaces: string[];
  recommended_test_commands: string[];
  traces: ReportTraceRef[];
}

export function estimateDownstreamTestScope(
  scan: ReportScanInput,
  workspaces: readonly WorkspaceDefinition[],
  packageName: string,
  fromVersion: string,
  toVersion: string,
): DownstreamTestScope {
  const dupLinks = detectDuplicateLinks(scan);
  const pkgLower = packageName.toLowerCase();
  const direct = new Set<string>();
  const transitive = new Set<string>();
  const queue: string[] = [];

  for (const ws of workspaces) {
    if ((ws.dependencies ?? []).some((d) => d.toLowerCase() === pkgLower)) {
      if (!direct.has(ws.workspace_id)) {
        direct.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
    }
  }
  for (const finding of scan.findings) {
    if (finding.package_name?.toLowerCase() === pkgLower) {
      const ws = matchFindingWorkspace(finding, workspaces);
      if (ws && !direct.has(ws.workspace_id)) {
        direct.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
    }
  }

  while (queue.length > 0) {
    const cur = queue.shift()!;
    const curName = workspaces.find((w) => w.workspace_id === cur)?.name ?? cur;
    for (const ws of workspaces) {
      if (direct.has(ws.workspace_id) || transitive.has(ws.workspace_id)) continue;
      const dep = (ws.dependencies ?? []).some(
        (d) => d.toLowerCase() === cur.toLowerCase() || d.toLowerCase() === curName.toLowerCase(),
      );
      if (dep) {
        transitive.add(ws.workspace_id);
        queue.push(ws.workspace_id);
      }
    }
  }

  const commands: string[] = [];
  const seenCmds = new Set<string>();
  for (const ws of workspaces) {
    if ((direct.has(ws.workspace_id) || transitive.has(ws.workspace_id)) && ws.test_command) {
      if (!seenCmds.has(ws.test_command)) {
        seenCmds.add(ws.test_command);
        commands.push(ws.test_command);
      }
    }
  }

  const semver_risk = classifySemverRisk(fromVersion, toVersion);
  const totalAffected = direct.size + transitive.size;
  const blast_radius: TestBlastRadius =
    semver_risk === 'major_breaking' || totalAffected >= 4
      ? 'broad'
      : totalAffected >= 2 || semver_risk === 'minor'
        ? 'moderate'
        : 'narrow';

  const traces = scan.findings
    .filter((f) => f.package_name?.toLowerCase() === pkgLower)
    .map((f) => traceRefForFinding(scan, f, dupLinks));

  return {
    package_name: packageName,
    from_version: fromVersion,
    to_version: toVersion,
    semver_risk,
    blast_radius,
    directly_affected_workspaces: [...direct].sort(),
    transitively_affected_workspaces: [...transitive].sort(),
    recommended_test_commands: commands,
    traces,
  };
}

// ---------------------------------------------------------------------------
// OT-18.13: Show license decisions inherited from parent packages
// ---------------------------------------------------------------------------

export interface PackageLicenseDecision {
  package_name: string;
  spdx_id: string;
  decision: string;
  decided_by: string;
  rationale: string;
}

export interface InheritedLicenseDecision {
  trace: ReportTraceRef;
  package_name: string;
  effective_decision: string;
  spdx_id: string;
  inherited_from: string;
  inheritance_chain: string[];
  locally_overridden: boolean;
  decided_by: string;
  rationale: string;
}

/**
 * Infer parent chains scoped to each occurrence's fingerprint and `(root, path, package)`
 * so sibling copies under different parents or in different workspaces NEVER
 * overwrite each other's dependency chains (OT-18.13).
 */
export function inferParentChainsFromScan(
  scan: ReportScanInput,
  explicitChains?: ReadonlyMap<string, readonly string[]>,
): Map<string, readonly string[]> {
  const chains = new Map<string, readonly string[]>(explicitChains ?? []);
  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    if (!pkg) continue;
    const inferred = inferDependencyChainFromFinding(finding).map(stripPackageVersion).filter(Boolean);
    if (inferred.length < 2) continue;
    if (!chains.has(finding.fingerprint)) {
      chains.set(finding.fingerprint, inferred);
    }
    const scopedKey = `${finding.root}\0${finding.path}\0${pkg.toLowerCase()}`;
    if (!chains.has(scopedKey)) {
      chains.set(scopedKey, inferred);
    }
  }
  return chains;
}

export function traceInheritedLicenseDecisions(
  scan: ReportScanInput,
  decisions: readonly PackageLicenseDecision[],
  parentChains: ReadonlyMap<string, readonly string[]>,
): InheritedLicenseDecision[] {
  const dupLinks = detectDuplicateLinks(scan);
  const decisionMap = new Map<string, PackageLicenseDecision>();
  for (const d of decisions) decisionMap.set(d.package_name.toLowerCase(), d);
  const findingByFp = new Map<string, ReportFindingInput>();
  for (const f of scan.findings) findingByFp.set(f.fingerprint, f);
  const out: InheritedLicenseDecision[] = [];

  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    if (!pkg) continue;
    const pkgLower = pkg.toLowerCase();
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const ownChain = inferDependencyChainFromFinding(finding).map(stripPackageVersion).filter(Boolean);
    const scopedKey = `${finding.root}\0${finding.path}\0${pkgLower}`;
    const pathKey = `${finding.path}\0${pkgLower}`;

    let resolvedChain: readonly string[];
    if (ownChain.length >= 2) {
      // 1. Always prefer this occurrence's own dependency chain (OT-18.13).
      resolvedChain = ownChain;
    } else if (parentChains.has(finding.fingerprint)) {
      resolvedChain = parentChains.get(finding.fingerprint)!;
    } else if (parentChains.has(scopedKey)) {
      resolvedChain = parentChains.get(scopedKey)!;
    } else if (parentChains.has(pathKey)) {
      resolvedChain = parentChains.get(pathKey)!;
    } else {
      // 2. Duplicate fallback strictly within the same (root, path) lockfile.
      const canon = trace.duplicate_of ? findingByFp.get(trace.duplicate_of) : undefined;
      const canonChain =
        canon && canon.root === finding.root && canon.path === finding.path
          ? inferDependencyChainFromFinding(canon).map(stripPackageVersion).filter(Boolean)
          : [];
      if (canonChain.length >= 2) {
        resolvedChain = canonChain;
      } else {
        // 3. Explicit caller-supplied package-level chain only when the finding
        //    itself has no chain and no scoped match exists.
        resolvedChain = parentChains.get(pkgLower) ?? parentChains.get(pkg) ?? ownChain;
      }
    }
    const chain = [...resolvedChain];

    const local = decisionMap.get(pkgLower);
    let parentHit: { name: string; dec: PackageLicenseDecision } | null = null;
    for (let i = chain.length - 1; i >= 0; i--) {
      const node = chain[i];
      if (node.toLowerCase() === pkgLower) continue;
      const dec = decisionMap.get(node.toLowerCase());
      if (dec) {
        parentHit = { name: node, dec };
        break;
      }
    }

    if (!parentHit) continue;
    const chosen = local ?? parentHit.dec;
    out.push({
      trace,
      package_name: pkg,
      effective_decision: chosen.decision,
      spdx_id: chosen.spdx_id,
      inherited_from: parentHit.name,
      inheritance_chain: chain,
      locally_overridden: Boolean(local),
      decided_by: chosen.decided_by,
      rationale: chosen.rationale,
    });
  }

  return out;
}
