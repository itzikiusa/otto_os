// Project SDK provenance (OT-16.05), toolchain constraint comparison (OT-16.06),
// and wrong-project-root analysis detection (OT-16.07).
// Pure TypeScript (no Svelte runes) so both IDE modals/status strip and `node --test` share it.

import { safeJsonParseObject } from '../../../lib/safeJson.ts';

// ── OT-16.05: Show why a project selected a particular SDK ──────────────────

export type SdkProvenanceSourceKind =
  | 'explicit_override'
  | 'version_file'
  | 'project_manifest'
  | 'workspace_env'
  | 'system_path';

export interface SdkCandidateInput {
  language: string;
  sdkName: string;
  version: string;
  executablePath: string;
  sourceKind: SdkProvenanceSourceKind;
  sourceFile?: string | null;
  sourceLine?: number | null;
  sourceSnippet?: string | null;
  available: boolean;
  /** True when this candidate is the currently active/resolved SDK executable on the target (OT-16.05). */
  isActive?: boolean;
  unavailableReason?: string | null;
}

export interface SdkEvaluatedCandidate extends SdkCandidateInput {
  rank: number;
  selected: boolean;
  decisionReason: string;
}

export interface SdkSelectionExplanation {
  language: string;
  projectRoot: string;
  selected: SdkEvaluatedCandidate | null;
  candidates: SdkEvaluatedCandidate[];
  summary: string;
  warning: string | null;
}

export interface SdkOverridePreview {
  language: string;
  projectRoot: string;
  previousSdk: SdkEvaluatedCandidate | null;
  nextSdk: SdkEvaluatedCandidate;
  configTargetPath: string;
  willAffectOpenUnsavedFiles: false;
  preservedDirtyFiles: string[];
  /** Confirming applies only the SDK selection config; cancelling mutates nothing. */
  applied: boolean;
}

const SOURCE_PRIORITY: Record<SdkProvenanceSourceKind, number> = {
  explicit_override: 1,
  version_file: 2,
  project_manifest: 3,
  workspace_env: 4,
  system_path: 5,
};

const SOURCE_LABELS: Record<SdkProvenanceSourceKind, string> = {
  explicit_override: 'Project SDK override',
  version_file: 'Version file',
  project_manifest: 'Project manifest',
  workspace_env: 'Workspace environment',
  system_path: 'System PATH fallback',
};

function normalizePath(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

/**
 * Resolve and explain why a project selected a specific SDK by ordering every
 * discovered candidate by precedence (`explicit_override` > `version_file` >
 * `project_manifest` > `workspace_env` > `system_path`).
 */
export function explainProjectSdkSelection(
  language: string,
  projectRoot: string,
  candidates: readonly SdkCandidateInput[],
): SdkSelectionExplanation {
  const normRoot = normalizePath(projectRoot);
  const hasActiveCandidate = candidates.some(
    (c) => c.language.toLowerCase() === language.toLowerCase() && c.available && c.isActive,
  );
  const sorted = [...candidates]
    .filter((c) => c.language.toLowerCase() === language.toLowerCase())
    .sort((a, b) => {
      // When an active executable is explicitly known among installed fallbacks, prefer it
      // over inactive installed alternatives of workspace/system precedence (OT-16.05).
      const aInstalled = a.sourceKind === 'workspace_env' || a.sourceKind === 'system_path';
      const bInstalled = b.sourceKind === 'workspace_env' || b.sourceKind === 'system_path';
      if (hasActiveCandidate && aInstalled && bInstalled && Boolean(a.isActive) !== Boolean(b.isActive)) {
        return a.isActive ? -1 : 1;
      }
      const pDiff = SOURCE_PRIORITY[a.sourceKind] - SOURCE_PRIORITY[b.sourceKind];
      if (pDiff !== 0) return pDiff;
      if (Boolean(a.isActive) !== Boolean(b.isActive)) return a.isActive ? -1 : 1;
      return a.sdkName.localeCompare(b.sdkName) || a.version.localeCompare(b.version);
    });

  let winnerIdx = -1;
  for (let i = 0; i < sorted.length; i++) {
    if (sorted[i].available) {
      winnerIdx = i;
      break;
    }
  }

  const evaluated: SdkEvaluatedCandidate[] = sorted.map((c, idx) => {
    const rank = idx + 1;
    const loc = c.sourceFile
      ? `${c.sourceFile}${c.sourceLine ? `:${c.sourceLine}` : ''}`
      : SOURCE_LABELS[c.sourceKind];
    if (idx === winnerIdx) {
      return {
        ...c,
        rank,
        selected: true,
        decisionReason: `Selected via ${SOURCE_LABELS[c.sourceKind]} (${loc}) — highest-precedence available SDK.`,
      };
    }
    if (!c.available) {
      return {
        ...c,
        rank,
        selected: false,
        decisionReason: c.unavailableReason?.trim()
          ? `Skipped (${SOURCE_LABELS[c.sourceKind]} at ${loc}): ${c.unavailableReason}`
          : `Skipped (${SOURCE_LABELS[c.sourceKind]} at ${loc}): SDK binary not installed or unreachable.`,
      };
    }
    const winner = winnerIdx >= 0 ? sorted[winnerIdx] : null;
    const winnerLabel = winner ? SOURCE_LABELS[winner.sourceKind] : 'higher-precedence source';
    return {
      ...c,
      rank,
      selected: false,
      decisionReason: `Overridden by ${winnerLabel} (${winner?.sdkName ?? ''} ${winner?.version ?? ''}).`.trim(),
    };
  });

  const selected = winnerIdx >= 0 ? evaluated[winnerIdx] : null;
  const skippedHigher = winnerIdx > 0 ? evaluated.slice(0, winnerIdx).filter((c) => !c.available) : [];

  let warning: string | null = null;
  if (!selected) {
    warning = `No installed ${language} SDK matched any configured source for ${normRoot}.`;
  } else if (skippedHigher.length > 0) {
    const top = skippedHigher[0];
    warning = `Preferred ${SOURCE_LABELS[top.sourceKind]} (${top.sdkName} ${top.version}) is unavailable; fell back to ${selected.sdkName} ${selected.version}.`;
  }

  const summary = selected
    ? `${selected.sdkName} ${selected.version} selected from ${SOURCE_LABELS[selected.sourceKind]}${selected.sourceFile ? ` (${selected.sourceFile}${selected.sourceLine ? `:${selected.sourceLine}` : ''})` : ''}.`
    : `No ${language} SDK selected.`;

  return {
    language,
    projectRoot: normRoot,
    selected,
    candidates: evaluated,
    summary,
    warning,
  };
}

/**
 * Preview switching the project SDK override while proving that unsaved open
 * editor buffers are untouched and cancelling leaves every file unchanged.
 */
export function previewSdkOverride(
  explanation: SdkSelectionExplanation,
  nextCandidateExecutable: string,
  dirtyOpenPaths: readonly string[],
): SdkOverridePreview | null {
  const nextSdk = explanation.candidates.find(
    (c) => c.executablePath === nextCandidateExecutable && c.available,
  );
  if (!nextSdk) return null;
  return {
    language: explanation.language,
    projectRoot: explanation.projectRoot,
    previousSdk: explanation.selected,
    nextSdk,
    configTargetPath: `${explanation.projectRoot}/.otto/sdk-override.json`,
    willAffectOpenUnsavedFiles: false,
    preservedDirtyFiles: [...dirtyOpenPaths],
    applied: false,
  };
}

// ── OT-16.06: Compare project toolchain constraints with installed versions ──

export interface ParsedSemver {
  major: number;
  minor: number;
  patch: number;
  prerelease: string | null;
  raw: string;
}

export type ToolchainConstraintStatus = 'satisfied' | 'drift_minor' | 'mismatch' | 'missing';

export interface ProjectToolchainConstraint {
  tool: string;
  constraint: string;
  sourceFile: string;
  sourceLine?: number | null;
}

export interface InstalledToolchainVersion {
  tool: string;
  version: string;
  executablePath: string;
  isActive?: boolean;
}

export interface ToolchainComparisonItem {
  tool: string;
  constraint: string;
  sourceFile: string;
  sourceLine: number | null;
  installedVersion: string | null;
  installedPath: string | null;
  otherInstalledVersions: string[];
  status: ToolchainConstraintStatus;
  explanation: string;
  recommendedAction: string | null;
}

export interface ToolchainComparisonReport {
  projectRoot: string;
  items: ToolchainComparisonItem[];
  satisfiedCount: number;
  driftCount: number;
  mismatchCount: number;
  missingCount: number;
  hasBlockingMismatch: boolean;
}

export function parseSemver(raw: string): ParsedSemver | null {
  const cleaned = raw.trim().replace(/^v/i, '');
  const m = /^(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:-([0-9A-Za-z.-]+))?/.exec(cleaned);
  if (!m) return null;
  return {
    major: Number(m[1]),
    minor: m[2] !== undefined ? Number(m[2]) : 0,
    patch: m[3] !== undefined ? Number(m[3]) : 0,
    prerelease: m[4] ?? null,
    raw: cleaned,
  };
}

export function compareSemver(a: ParsedSemver, b: ParsedSemver): number {
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;
  if (a.prerelease === b.prerelease) return 0;
  if (a.prerelease === null) return 1;
  if (b.prerelease === null) return -1;
  return a.prerelease.localeCompare(b.prerelease);
}

function matchSingleComparator(ver: ParsedSemver, token: string): boolean {
  const t = token.trim();
  if (!t || t === '*') return true;
  if (t.startsWith('>=')) {
    const req = parseSemver(t.slice(2));
    return req ? compareSemver(ver, req) >= 0 : false;
  }
  if (t.startsWith('<=')) {
    const req = parseSemver(t.slice(2));
    return req ? compareSemver(ver, req) <= 0 : false;
  }
  if (t.startsWith('>')) {
    const req = parseSemver(t.slice(1));
    return req ? compareSemver(ver, req) > 0 : false;
  }
  if (t.startsWith('<')) {
    const req = parseSemver(t.slice(1));
    return req ? compareSemver(ver, req) < 0 : false;
  }
  if (t.startsWith('^')) {
    const req = parseSemver(t.slice(1));
    if (!req) return false;
    if (compareSemver(ver, req) < 0) return false;
    if (req.major > 0) return ver.major === req.major;
    if (req.minor > 0) return ver.major === 0 && ver.minor === req.minor;
    return ver.major === 0 && ver.minor === 0 && ver.patch === req.patch;
  }
  if (t.startsWith('~')) {
    const req = parseSemver(t.slice(1));
    if (!req) return false;
    return compareSemver(ver, req) >= 0 && ver.major === req.major && ver.minor === req.minor;
  }
  const exactRaw = t.startsWith('=') ? t.slice(1).trim() : t;
  const parts = exactRaw.replace(/^v/i, '').split('.');
  const req = parseSemver(exactRaw);
  if (!req) return false;
  if (parts.length === 1) return ver.major === req.major;
  if (parts.length === 2) return ver.major === req.major && ver.minor === req.minor;
  return compareSemver(ver, req) === 0;
}

/** Check whether `installedVersion` satisfies a semver constraint (comma or space-separated AND clauses, `||` OR branches). */
export function satisfiesConstraint(installedVersion: string, constraint: string): boolean {
  const ver = parseSemver(installedVersion);
  if (!ver) return false;
  const orBranches = constraint.split('||').map((s) => s.trim()).filter(Boolean);
  if (orBranches.length === 0) return true;
  return orBranches.some((branch) => {
    const clauses = branch
      .replace(/,/g, ' ')
      .replace(/([<>^~=]+)\s+/g, '$1')
      .split(/\s+/)
      .filter(Boolean);
    return clauses.every((c) => matchSingleComparator(ver, c));
  });
}

/** Extract toolchain constraints directly from manifest text (`go.mod`, `Cargo.toml`, `package.json`, `pyproject.toml`, `rust-toolchain.toml`, `.nvmrc`). */
export function extractConstraintsFromManifest(
  sourceFile: string,
  content: string,
): ProjectToolchainConstraint[] {
  const base = sourceFile.split('/').pop()?.toLowerCase() ?? '';
  const out: ProjectToolchainConstraint[] = [];
  const lines = content.split(/\r?\n/);

  if (base === 'go.mod') {
    for (let i = 0; i < lines.length; i++) {
      const m = /^\s*go\s+(\d+\.\d+(?:\.\d+)?)\b/.exec(lines[i]);
      if (m) {
        out.push({ tool: 'go', constraint: `>=${m[1]}`, sourceFile, sourceLine: i + 1 });
        break;
      }
    }
  } else if (base === 'cargo.toml') {
    for (let i = 0; i < lines.length; i++) {
      const m = /^\s*rust-version\s*=\s*"([^"]+)"/.exec(lines[i]);
      if (m) {
        out.push({ tool: 'rust', constraint: `>=${m[1]}`, sourceFile, sourceLine: i + 1 });
        break;
      }
    }
  } else if (base === 'rust-toolchain.toml') {
    for (let i = 0; i < lines.length; i++) {
      const m = /^\s*channel\s*=\s*"([^"]+)"/.exec(lines[i]);
      if (m && /^\d/.test(m[1])) {
        out.push({ tool: 'rust', constraint: `=${m[1]}`, sourceFile, sourceLine: i + 1 });
        break;
      }
    }
  } else if (base === 'package.json') {
    const parsed = safeJsonParseObject<{ engines?: Record<string, unknown> } | null>(content, null);
    const engines = parsed?.engines;
    if (engines && typeof engines === 'object') {
      for (const [k, v] of Object.entries(engines)) {
        if (typeof v === 'string' && v.trim()) {
          const lineIdx = lines.findIndex((l) => l.includes(`"${k}"`));
          out.push({
            tool: k.toLowerCase(),
            constraint: v.trim(),
            sourceFile,
            sourceLine: lineIdx >= 0 ? lineIdx + 1 : null,
          });
        }
      }
    }
  } else if (base === 'pyproject.toml') {
    for (let i = 0; i < lines.length; i++) {
      const m = /^\s*requires-python\s*=\s*["']([^"']+)["']/.exec(lines[i]);
      if (m) {
        out.push({ tool: 'python', constraint: m[1].trim(), sourceFile, sourceLine: i + 1 });
        break;
      }
    }
  } else if (base === '.nvmrc' || base === '.node-version') {
    const first = lines.find((l) => l.trim() && !l.trim().startsWith('#'));
    if (first) {
      out.push({ tool: 'node', constraint: first.trim(), sourceFile, sourceLine: 1 });
    }
  }
  return out;
}

/**
 * Compare project toolchain constraints against installed toolchain versions,
 * distinguishing exact satisfaction, minor drift (satisfied by newer minor/major),
 * hard mismatch, and missing toolchains.
 */
export function compareToolchainConstraints(
  projectRoot: string,
  constraints: readonly ProjectToolchainConstraint[],
  installed: readonly InstalledToolchainVersion[],
): ToolchainComparisonReport {
  const byTool = new Map<string, InstalledToolchainVersion[]>();
  for (const inst of installed) {
    const key = inst.tool.toLowerCase();
    const list = byTool.get(key) ?? [];
    list.push(inst);
    byTool.set(key, list);
  }

  const items: ToolchainComparisonItem[] = constraints.map((c) => {
    const key = c.tool.toLowerCase();
    const versions = byTool.get(key) ?? [];
    const active = versions.find((v) => v.isActive) ?? versions[0] ?? null;
    const others = versions.filter((v) => v !== active).map((v) => v.version);

    if (!active) {
      return {
        tool: c.tool,
        constraint: c.constraint,
        sourceFile: c.sourceFile,
        sourceLine: c.sourceLine ?? null,
        installedVersion: null,
        installedPath: null,
        otherInstalledVersions: [],
        status: 'missing',
        explanation: `${c.tool} ${c.constraint} required by ${c.sourceFile}, but no installed version was found.`,
        recommendedAction: `Install ${c.tool} matching ${c.constraint}`,
      };
    }

    const activeOk = satisfiesConstraint(active.version, c.constraint);
    if (activeOk) {
      const reqVer = parseSemver(c.constraint.replace(/^[<>^~=]+/, '').split(/\s+/)[0] ?? '');
      const actVer = parseSemver(active.version);
      const majorDrift = reqVer && actVer && actVer.major > reqVer.major;
      if (majorDrift) {
        return {
          tool: c.tool,
          constraint: c.constraint,
          sourceFile: c.sourceFile,
          sourceLine: c.sourceLine ?? null,
          installedVersion: active.version,
          installedPath: active.executablePath,
          otherInstalledVersions: others,
          status: 'drift_minor',
          explanation: `Installed ${c.tool} ${active.version} satisfies ${c.constraint}, but is a newer major version than baseline ${reqVer.raw}.`,
          recommendedAction: `Review ${c.tool} ${active.version} compatibility or pin in ${c.sourceFile}`,
        };
      }
      return {
        tool: c.tool,
        constraint: c.constraint,
        sourceFile: c.sourceFile,
        sourceLine: c.sourceLine ?? null,
        installedVersion: active.version,
        installedPath: active.executablePath,
        otherInstalledVersions: others,
        status: 'satisfied',
        explanation: `Installed ${c.tool} ${active.version} satisfies ${c.constraint} (${c.sourceFile}).`,
        recommendedAction: null,
      };
    }

    const matchingAlternate = versions.find((v) => satisfiesConstraint(v.version, c.constraint));
    return {
      tool: c.tool,
      constraint: c.constraint,
      sourceFile: c.sourceFile,
      sourceLine: c.sourceLine ?? null,
      installedVersion: active.version,
      installedPath: active.executablePath,
      otherInstalledVersions: others,
      status: 'mismatch',
      explanation: `Active ${c.tool} ${active.version} does not satisfy ${c.constraint} (${c.sourceFile}).${matchingAlternate ? ` Installed ${matchingAlternate.version} matches.` : ''}`,
      recommendedAction: matchingAlternate
        ? `Switch project ${c.tool} SDK to installed ${matchingAlternate.version}`
        : `Install ${c.tool} matching ${c.constraint}`,
    };
  });

  let satisfiedCount = 0;
  let driftCount = 0;
  let mismatchCount = 0;
  let missingCount = 0;
  for (const it of items) {
    if (it.status === 'satisfied') satisfiedCount++;
    else if (it.status === 'drift_minor') driftCount++;
    else if (it.status === 'mismatch') mismatchCount++;
    else missingCount++;
  }

  return {
    projectRoot: normalizePath(projectRoot),
    items,
    satisfiedCount,
    driftCount,
    mismatchCount,
    missingCount,
    hasBlockingMismatch: mismatchCount > 0 || missingCount > 0,
  };
}

// ── OT-16.07: Flag files being analyzed under the wrong project root ────────

export type ProjectRootMismatchKind =
  | 'ok'
  | 'aligned'
  | 'nested_subproject'
  | 'outside_workspace'
  | 'sibling_project'
  | 'umbrella_root';

export interface ProjectRootManifestHit {
  dir: string;
  manifestName: string;
}

export interface WrongProjectRootDiagnosis {
  filePath: string;
  language: string;
  activeLspRoot: string;
  expectedProjectRoot: string;
  expectedManifest: string | null;
  mismatchKind: ProjectRootMismatchKind;
  isMismatched: boolean;
  reason: string;
  impact: string;
  suggestedAction: string | null;
}

export interface ProjectRootRebindPlan {
  filePath: string;
  language: string;
  fromRoot: string;
  toRoot: string;
  manifest: string | null;
  preservedDirtyFiles: string[];
  willModifyFiles: false;
  cancelled: boolean;
}

const LANG_MANIFESTS: Record<string, readonly string[]> = {
  rust: ['Cargo.toml'],
  go: ['go.mod', 'go.work'],
  typescript: ['tsconfig.json', 'package.json'],
  javascript: ['jsconfig.json', 'package.json'],
  python: ['pyproject.toml', 'setup.py', 'requirements.txt'],
  java: ['pom.xml', 'build.gradle', 'build.gradle.kts'],
  kotlin: ['build.gradle.kts', 'build.gradle', 'pom.xml'],
  zig: ['build.zig', 'build.zig.zon'],
};

function isInsideDir(path: string, dir: string): boolean {
  const p = normalizePath(path);
  const d = normalizePath(dir);
  return p === d || p.startsWith(d === '/' ? '/' : `${d}/`);
}

function parentDir(path: string): string | null {
  const norm = normalizePath(path);
  const idx = norm.lastIndexOf('/');
  if (idx <= 0) return idx === 0 && norm.length > 1 ? '/' : null;
  return norm.slice(0, idx);
}

/**
 * Determine whether `filePath` is being analyzed under the wrong LSP root by
 * walking up from `filePath` across known project manifests.
 */
export function detectWrongProjectRoot(
  filePath: string,
  language: string,
  activeLspRoot: string,
  existingManifestPaths: readonly string[],
): WrongProjectRootDiagnosis {
  const normFile = normalizePath(filePath);
  const normActive = normalizePath(activeLspRoot);
  const langKey = language.toLowerCase();
  const manifests = LANG_MANIFESTS[langKey] ?? ['package.json', 'Cargo.toml', 'go.mod', 'pyproject.toml'];
  const manifestSet = new Set(existingManifestPaths.map(normalizePath));

  let nearest: ProjectRootManifestHit | null = null;
  let cursor = parentDir(normFile);
  while (cursor) {
    for (const m of manifests) {
      const candidate = cursor === '/' ? `/${m}` : `${cursor}/${m}`;
      if (manifestSet.has(candidate)) {
        nearest = { dir: cursor, manifestName: m };
        break;
      }
    }
    if (nearest) break;
    const next = parentDir(cursor);
    if (!next || next === cursor) break;
    cursor = next;
  }

  const expectedRoot = nearest ? nearest.dir : normActive;
  const fileUnderActive = isInsideDir(normFile, normActive);

  if (!fileUnderActive) {
    const isSibling = nearest !== null && parentDir(nearest.dir) === parentDir(normActive);
    const kind: ProjectRootMismatchKind = isSibling ? 'sibling_project' : 'outside_workspace';
    return {
      filePath: normFile,
      language,
      activeLspRoot: normActive,
      expectedProjectRoot: expectedRoot,
      expectedManifest: nearest?.manifestName ?? null,
      mismatchKind: kind,
      isMismatched: true,
      reason: `${normFile} lies outside active LSP root ${normActive}${nearest ? ` (belongs to ${nearest.dir} via ${nearest.manifestName})` : ''}.`,
      impact: 'Cross-file symbols, imports, and compiler flags may be missing or inaccurate.',
      suggestedAction: `Rebind ${language} language server root to ${expectedRoot}`,
    };
  }

  if (nearest && nearest.dir !== normActive && isInsideDir(nearest.dir, normActive)) {
    const activeHasOwnManifest = manifests.some((m) =>
      manifestSet.has(normActive === '/' ? `/${m}` : `${normActive}/${m}`),
    );
    const kind: ProjectRootMismatchKind = activeHasOwnManifest ? 'nested_subproject' : 'umbrella_root';
    return {
      filePath: normFile,
      language,
      activeLspRoot: normActive,
      expectedProjectRoot: nearest.dir,
      expectedManifest: nearest.manifestName,
      mismatchKind: kind,
      isMismatched: true,
      reason:
        kind === 'umbrella_root'
          ? `LSP is rooted at umbrella folder ${normActive} instead of ${nearest.dir} (${nearest.manifestName}).`
          : `File belongs to nested subproject ${nearest.dir} (${nearest.manifestName}), but LSP is analyzing under parent root ${normActive}.`,
      impact: 'Subproject dependencies, tsconfig/crate features, and diagnostics may resolve against the wrong root.',
      suggestedAction: `Switch ${language} analysis root to ${nearest.dir}`,
    };
  }

  return {
    filePath: normFile,
    language,
    activeLspRoot: normActive,
    expectedProjectRoot: expectedRoot,
    expectedManifest: nearest?.manifestName ?? null,
    mismatchKind: 'ok',
    isMismatched: false,
    reason: `Analyzed under matching root ${normActive}${nearest ? ` (${nearest.manifestName})` : ''}.`,
    impact: 'None',
    suggestedAction: null,
  };
}

/** Build a non-destructive LSP root rebind preview that never modifies open files. */
export function planRootRebind(
  diagnosis: WrongProjectRootDiagnosis,
  dirtyOpenPaths: readonly string[],
): ProjectRootRebindPlan | null {
  if (!diagnosis.isMismatched) return null;
  return {
    filePath: diagnosis.filePath,
    language: diagnosis.language,
    fromRoot: diagnosis.activeLspRoot,
    toRoot: diagnosis.expectedProjectRoot,
    manifest: diagnosis.expectedManifest,
    preservedDirtyFiles: [...dirtyOpenPaths],
    willModifyFiles: false,
    cancelled: false,
  };
}
