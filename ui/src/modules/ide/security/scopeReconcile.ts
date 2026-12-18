/** Base folder display name for a path without trailing slashes. */
function baseName(rootPath: string): string {
  const clean = rootPath.trim().replace(/\/+$/, '');
  if (!clean) return 'Project';
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

/** Canonicalize a repository root path for identity comparison without inventing symlinks. */
export function canonicalRoot(rootPath: string): string {
  const trimmed = rootPath.trim();
  if (!trimmed) return '';
  if (trimmed === '/') return '/';
  return trimmed.replace(/\/+$/, '');
}

/** Deduplicate repository roots by canonical path while preserving first-seen order. */
export function uniqueCanonicalRoots(roots: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of roots) {
    const key = canonicalRoot(raw);
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(key);
  }
  return out;
}

/**
 * Produce human-readable labels for a set of repository roots.
 * Unique basenames keep their simple display name (e.g. `alpha-service`),
 * while duplicate basenames (e.g. `/work/payments/api` and `/work/billing/api`)
 * expand parent segments until every canonical root is distinct (`payments/api`, `billing/api`).
 */
export function disambiguateRepoNames(roots: readonly string[]): Map<string, string> {
  const unique = uniqueCanonicalRoots(roots);
  const labels = new Map<string, string>();
  const byBase = new Map<string, string[]>();

  for (const root of unique) {
    const base = baseName(root);
    const list = byBase.get(base) ?? [];
    list.push(root);
    byBase.set(base, list);
  }

  for (const [base, group] of byBase) {
    if (group.length === 1) {
      labels.set(group[0], base);
      continue;
    }
    const split = group.map((root) => root.split('/').filter(Boolean));
    let maxDepth = 0;
    for (let i = 0; i < split.length; i++) {
      if (split[i].length > maxDepth) maxDepth = split[i].length;
    }
    let depth = 2;
    while (depth <= maxDepth) {
      const candidates = split.map((parts) => parts.slice(-depth).join('/'));
      if (new Set(candidates).size === group.length) {
        for (let i = 0; i < group.length; i += 1) labels.set(group[i], candidates[i]);
        break;
      }
      depth += 1;
    }
    for (let i = 0; i < group.length; i += 1) {
      if (!labels.has(group[i])) labels.set(group[i], group[i]);
    }
  }
  return labels;
}

export interface ProjectScopePreview {
  allRoots: string[];
  activeRoots: string[];
  excludedRoots: string[];
  selectedRoots: string[];
  labels: Map<string, string>;
  duplicateDisplayNames: string[];
  canRun: boolean;
  scopeKind: 'all_eligible' | 'single' | 'subset' | 'empty';
}

/**
 * Reconcile a single project's scope selection against configured roots and exclusions (SEC2).
 * Empty selection produces `canRun: false` so nothing starts; each canonical root appears once.
 */
export function previewProjectScope(
  projectRoots: readonly string[],
  excludedRoots: readonly string[],
  selectedScanRoots: readonly string[] | null,
): ProjectScopePreview {
  const allRoots = uniqueCanonicalRoots(projectRoots);
  const excludedSet = new Set(uniqueCanonicalRoots(excludedRoots));
  const activeRoots = allRoots.filter((r) => !excludedSet.has(r));
  const excluded = allRoots.filter((r) => excludedSet.has(r));
  const labels = disambiguateRepoNames(allRoots);

  const baseCounts = new Map<string, number>();
  for (const root of allRoots) {
    const base = baseName(root);
    baseCounts.set(base, (baseCounts.get(base) ?? 0) + 1);
  }
  const duplicateDisplayNames = [...baseCounts.entries()]
    .filter(([, count]) => count > 1)
    .map(([name]) => name)
    .sort();

  const allSet = new Set(allRoots);
  const selectedRoots = selectedScanRoots === null
    ? activeRoots
    : uniqueCanonicalRoots(selectedScanRoots).filter((r) => allSet.has(r));

  const scopeKind = selectedRoots.length === 0
    ? 'empty'
    : selectedScanRoots === null
      ? 'all_eligible'
      : selectedRoots.length === 1
        ? 'single'
        : 'subset';

  return {
    allRoots,
    activeRoots,
    excludedRoots: excluded,
    selectedRoots,
    labels,
    duplicateDisplayNames,
    canRun: selectedRoots.length > 0,
    scopeKind,
  };
}

export type ChildReportStatus = 'completed' | 'partial' | 'failed' | 'canceled' | 'missing';

export interface SavedProjectChild {
  projectId: string;
  projectName: string;
  views: string[];
  roots: string[];
  excludedRoots?: string[];
  scanId: string | null;
  status: ChildReportStatus;
  openCount: number;
  error?: string | null;
}

export interface WorkspaceRollup {
  /** Distinct permitted projects counted once even when referenced by multiple views. */
  projects: Array<{
    projectId: string;
    projectName: string;
    views: string[];
    canonicalRoots: string[];
    excludedRoots: string[];
    scanId: string | null;
    status: ChildReportStatus;
    openCount: number;
    error: string | null;
  }>;
  /** Canonical roots shared across more than one project. */
  sharedRoots: string[];
  totalProjects: number;
  completed: number;
  partial: number;
  failed: number;
  canceled: number;
  missing: number;
  totalOpen: number;
  /** Only failed or canceled children are eligible for targeted retry. */
  retryTargetProjectIds: string[];
  overallStatus: 'complete' | 'partial' | 'failed' | 'canceled' | 'empty';
}

/**
 * Pure saved-report rollup across permitted projects in a workspace (SEC3).
 * Operates strictly on supplied saved per-project records without starting any scan.
 * A project appearing in two views is deduplicated and counted once; retry targets only failed children.
 */
export function reconcileWorkspaceRollup(children: readonly SavedProjectChild[]): WorkspaceRollup {
  const byProject = new Map<string, WorkspaceRollup['projects'][number]>();

  for (const child of children) {
    const roots = uniqueCanonicalRoots(child.roots);
    const excluded = uniqueCanonicalRoots(child.excludedRoots ?? []);
    const existing = byProject.get(child.projectId);
    if (existing) {
      const mergedViews = [...new Set([...existing.views, ...child.views])].sort();
      const mergedRoots = uniqueCanonicalRoots([...existing.canonicalRoots, ...roots]);
      const mergedExcluded = uniqueCanonicalRoots([...existing.excludedRoots, ...excluded]);
      existing.views = mergedViews;
      existing.canonicalRoots = mergedRoots;
      existing.excludedRoots = mergedExcluded;
      continue;
    }
    byProject.set(child.projectId, {
      projectId: child.projectId,
      projectName: child.projectName,
      views: [...new Set(child.views)].sort(),
      canonicalRoots: roots,
      excludedRoots: excluded,
      scanId: child.scanId,
      status: child.status,
      openCount: Math.max(0, child.openCount),
      error: child.error ?? null,
    });
  }

  const projects = [...byProject.values()];
  const rootUse = new Map<string, number>();
  let completed = 0;
  let partial = 0;
  let failed = 0;
  let canceled = 0;
  let missing = 0;
  let totalOpen = 0;
  const retryTargetProjectIds: string[] = [];

  for (const proj of projects) {
    for (const r of proj.canonicalRoots) {
      rootUse.set(r, (rootUse.get(r) ?? 0) + 1);
    }
    totalOpen += proj.openCount;
    if (proj.status === 'completed') completed += 1;
    else if (proj.status === 'partial') partial += 1;
    else if (proj.status === 'failed') {
      failed += 1;
      retryTargetProjectIds.push(proj.projectId);
    } else if (proj.status === 'canceled') {
      canceled += 1;
      retryTargetProjectIds.push(proj.projectId);
    } else {
      missing += 1;
    }
  }

  const sharedRoots = [...rootUse.entries()]
    .filter(([, count]) => count > 1)
    .map(([root]) => root)
    .sort();

  const overallStatus = projects.length === 0
    ? 'empty'
    : failed === projects.length
      ? 'failed'
      : canceled === projects.length
        ? 'canceled'
        : completed === projects.length
          ? 'complete'
          : 'partial';

  return {
    projects,
    sharedRoots,
    totalProjects: projects.length,
    completed,
    partial,
    failed,
    canceled,
    missing,
    totalOpen,
    retryTargetProjectIds,
    overallStatus,
  };
}
