// Pass 5 PR File Grouping & Generated-File Pairing (pure TypeScript).
// Covers:
//   - OT-14.12: Let reviewers group files by subsystem instead of path
//   - OT-14.13: Identify generated files and their source inputs together
import type { FileDiff } from '../../lib/api/types';
import { lsGet, lsSet } from '../../lib/storage.ts';
import { matchOwnershipPattern, parseCodeowners } from './prReviewerCoverage.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

// ── OT-14.12: Group files by subsystem instead of path ──────────────────────

export const PR_FILES_GROUP_MODE_KEY = 'otto_pr_files_group_mode_v1';

export type FileGroupMode = 'path' | 'subsystem';

export interface SubsystemRule {
  name: string;
  patterns: readonly string[];
  description?: string;
}

export interface SubsystemGroup {
  id: string;
  name: string;
  source: 'codeowners' | 'workspace' | 'layer' | 'custom';
  files: FileDiff[];
  totalAdded: number;
  totalDeleted: number;
  viewedCount: number;
  commentCount: number;
}

export interface SubsystemGroupingResult {
  revisionPin: RevisionPin;
  groups: SubsystemGroup[];
  totalFiles: number;
}

export function loadFileGroupMode(): FileGroupMode {
  return lsGet(PR_FILES_GROUP_MODE_KEY) === 'subsystem' ? 'subsystem' : 'path';
}

export function saveFileGroupMode(mode: FileGroupMode): void {
  lsSet(PR_FILES_GROUP_MODE_KEY, mode);
}

export function slugSubsystemId(name: string): string {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'other';
}

function inferWorkspaceSubsystem(path: string): { name: string; source: 'workspace' | 'layer' } {
  const norm = path.replace(/^\/+/, '');
  const crateMatch = /^crates\/([^/]+)\//.exec(norm);
  if (crateMatch) return { name: `Crate: ${crateMatch[1]}`, source: 'workspace' };

  const uiModMatch = /^ui\/src\/modules\/([^/]+)\//.exec(norm);
  if (uiModMatch) return { name: `UI: ${uiModMatch[1]}`, source: 'workspace' };

  if (norm.startsWith('ui/src/lib/')) return { name: 'UI: Shared Lib', source: 'workspace' };
  if (norm.startsWith('ui/src/shell/')) return { name: 'UI: Shell', source: 'workspace' };
  if (/^(?:ui\/(?:unit|e2e)\/|tests?\/|__tests__\/)/.test(norm) || /\.(?:test|spec)\.[^/]+$/.test(norm)) {
    return { name: 'Tests', source: 'layer' };
  }
  if (/^(?:docs\/|README|CHANGELOG|.*\.md$)/i.test(norm)) {
    return { name: 'Documentation', source: 'layer' };
  }
  if (/^(?:\.github\/|scripts\/|ci\/|Dockerfile|docker-compose|Makefile|Cargo\.toml|Cargo\.lock|package\.json|package-lock\.json)/i.test(norm)) {
    return { name: 'Build & CI', source: 'layer' };
  }
  if (/(?:migrations?\/|\.sql$)/i.test(norm)) {
    return { name: 'Database & Migrations', source: 'layer' };
  }
  const pkgMatch = /^(?:packages|apps|services|libs|modules)\/([^/]+)\//.exec(norm);
  if (pkgMatch) return { name: `Package: ${pkgMatch[1]}`, source: 'workspace' };

  const topDir = norm.includes('/') ? norm.split('/')[0] : 'Root';
  return { name: topDir === 'Root' ? 'Repository Root' : `Area: ${topDir}`, source: 'layer' };
}

function matchCodeownersSection(
  path: string,
  codeownersText: string | null | undefined,
): string | null {
  if (!codeownersText || !codeownersText.trim()) return null;
  // Track [Section] headers alongside pattern rules (GitLab/GitHub CODEOWNERS sections).
  const lines = codeownersText.split(/\r?\n/);
  let currentSection: string | null = null;
  let matchedSection: string | null = null;
  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const secMatch = /^\^?\[([^\]]+)\](?:\[\d+\])?/.exec(trimmed);
    if (secMatch) {
      currentSection = secMatch[1].trim();
      continue;
    }
    const parsed = parseCodeowners(trimmed);
    const rule = parsed[0];
    if (!rule) continue;
    if (matchOwnershipPattern(rule.pattern, path)) {
      if (currentSection) matchedSection = currentSection;
      else if (rule.owners.length > 0) matchedSection = `Owned: ${rule.owners[0]}`;
      else matchedSection = null;
    }
  }
  return matchedSection;
}

/**
 * Group PR files by logical subsystem (custom rules → CODEOWNERS section/owner
 * → workspace crate/module → architectural layer), preserving full path and
 * revision pin.
 */
export function groupFilesBySubsystem(
  files: readonly FileDiff[],
  opts?: {
    headSha?: string | null;
    codeownersText?: string | null;
    customRules?: readonly SubsystemRule[];
    viewed?: ReadonlySet<string>;
    commentCounts?: ReadonlyMap<string, number>;
  },
): SubsystemGroupingResult {
  const byKey = new Map<string, SubsystemGroup>();
  const viewed = opts?.viewed ?? new Set<string>();
  const commentCounts = opts?.commentCounts ?? new Map<string, number>();

  for (const file of files) {
    let name: string | null = null;
    let source: SubsystemGroup['source'] = 'layer';

    if (opts?.customRules?.length) {
      for (const rule of opts.customRules) {
        if (rule.patterns.some((pat) => matchOwnershipPattern(pat, file.path))) {
          name = rule.name;
          source = 'custom';
          break;
        }
      }
    }

    if (!name) {
      const co = matchCodeownersSection(file.path, opts?.codeownersText);
      if (co) {
        name = co;
        source = 'codeowners';
      }
    }

    if (!name) {
      const inferred = inferWorkspaceSubsystem(file.path);
      name = inferred.name;
      source = inferred.source;
    }

    const id = slugSubsystemId(name);
    let group = byKey.get(id);
    if (!group) {
      group = {
        id,
        name,
        source,
        files: [],
        totalAdded: 0,
        totalDeleted: 0,
        viewedCount: 0,
        commentCount: 0,
      };
      byKey.set(id, group);
    }
    group.files.push(file);
    group.totalAdded += file.added ?? 0;
    group.totalDeleted += file.deleted ?? 0;
    if (viewed.has(file.path)) group.viewedCount += 1;
    group.commentCount += commentCounts.get(file.path) ?? 0;
  }

  const groups = [...byKey.values()].sort(
    (a, b) => b.files.length - a.files.length || a.name.localeCompare(b.name),
  );

  return {
    revisionPin: createRevisionPin(opts?.headSha),
    groups,
    totalFiles: files.length,
  };
}

/** Verify revision before applying a bulk subsystem action (e.g. Mark subsystem viewed). */
export function verifySubsystemActionRevision(
  grouping: SubsystemGroupingResult,
  liveHeadSha: string | null | undefined,
  actionName = 'subsystem action',
): RevisionGuardVerdict {
  return evaluateRevisionPin(grouping.revisionPin, liveHeadSha, undefined, actionName);
}

// ── OT-14.13: Identify generated files and their source inputs together ─────

export interface GeneratedSourcePair {
  generatedPath: string;
  sourcePaths: string[];
  matchedSourcesInPr: string[];
  generatorKind: string;
  status: 'paired' | 'orphan_generated_edit' | 'unmapped_generated';
  detail: string;
}

export interface StaleGeneratedWarning {
  sourcePath: string;
  expectedGeneratedPath: string;
  generatorKind: string;
  detail: string;
}

export interface GeneratedFilesReport {
  revisionPin: RevisionPin;
  pairs: GeneratedSourcePair[];
  staleSourceWarnings: StaleGeneratedWarning[];
  generatedPathSet: ReadonlySet<string>;
}

interface GeneratorRule {
  kind: string;
  testGenerated: (path: string) => boolean;
  inferSources: (generatedPath: string, allPaths: ReadonlySet<string>) => string[];
}

function dirOf(path: string): string {
  const i = path.lastIndexOf('/');
  return i === -1 ? '' : path.slice(0, i + 1);
}

const GENERATOR_RULES: readonly GeneratorRule[] = [
  {
    kind: 'Protobuf',
    testGenerated: (p) => /\.pb\.go$|\.pb\.ts$|_pb2\.py$|\.pb\.rs$/i.test(p),
    inferSources: (p) => [
      p.replace(/(?:\.pb\.go|\.pb\.ts|_pb2\.py|\.pb\.rs)$/i, '.proto'),
    ],
  },
  {
    kind: 'npm lockfile',
    testGenerated: (p) => /(?:^|\/)(?:package-lock\.json|yarn\.lock|pnpm-lock\.yaml)$/i.test(p),
    inferSources: (p) => [`${dirOf(p)}package.json`],
  },
  {
    kind: 'Cargo lockfile',
    testGenerated: (p) => /(?:^|\/)Cargo\.lock$/i.test(p),
    inferSources: (p, all) => {
      const sameDir = `${dirOf(p)}Cargo.toml`;
      const crateTomls = [...all].filter((x) => /(?:^|\/)Cargo\.toml$/i.test(x));
      return crateTomls.length > 0 ? crateTomls : [sameDir];
    },
  },
  {
    kind: 'OpenAPI / Schema codegen',
    testGenerated: (p) => /(?:\.gen\.|\.generated\.)[^/]+$/i.test(p),
    inferSources: (p, all) => {
      const stem = p.replace(/(?:\.gen\.|\.generated\.)[^/]+$/i, '');
      const candidates = [
        `${stem}.yaml`,
        `${stem}.yml`,
        `${stem}.json`,
        `${stem}.graphql`,
        `${stem}.gql`,
        `${stem}.schema.json`,
      ];
      const existing = candidates.filter((c) => all.has(c));
      if (existing.length > 0) return existing;
      const dir = dirOf(p);
      const nearby = [...all].filter(
        (x) => x.startsWith(dir) && /\.(?:yaml|yml|graphql|gql|openapi\.json)$/i.test(x),
      );
      return nearby.length > 0 ? nearby : [candidates[0]];
    },
  },
  {
    kind: 'Test snapshot',
    testGenerated: (p) => /\.snap$/i.test(p),
    inferSources: (p) => [p.replace(/__snapshots__\//, '').replace(/\.snap$/i, '')],
  },
  {
    kind: 'Minified bundle',
    testGenerated: (p) => /\.min\.(?:js|css)$/i.test(p),
    inferSources: (p) => [p.replace(/\.min\.(js|css)$/i, '.$1')],
  },
];

const HEADER_GEN_FROM_RE = /(?:@generated|Code generated by|DO NOT EDIT)[^\n]*?(?:from|source:)\s+([^\s,;]+)/i;
const HEADER_GEN_MARKER_RE = /@generated\b|DO NOT EDIT|Code generated by|AUTO-GENERATED/i;

/**
 * Identify generated files in a PR and pair them with their source input(s),
 * flagging both orphaned generated edits (generated changed without source) and
 * possibly stale generated outputs (source changed without paired output).
 */
export function identifyGeneratedAndSourcePairs(
  files: readonly Pick<FileDiff, 'path'>[],
  opts?: {
    headSha?: string | null;
    /** Optional file header snippets (`path -> first lines`) for `@generated from <src>` detection. */
    fileHeaders?: Readonly<Record<string, string>>;
    /** Known repo-level `source -> generated` pairs for staleness detection. */
    knownPairs?: readonly { source: string; generated: string; kind?: string }[];
  },
): GeneratedFilesReport {
  const pin = createRevisionPin(opts?.headSha);
  const pathSet = new Set(files.map((f) => f.path));
  const pairs: GeneratedSourcePair[] = [];
  const generatedSet = new Set<string>();

  for (const f of files) {
    const header = opts?.fileHeaders?.[f.path] ?? '';
    const headerFrom = HEADER_GEN_FROM_RE.exec(header)?.[1] ?? null;
    const headerMarked = HEADER_GEN_MARKER_RE.test(header);

    const explicitKnown = (opts?.knownPairs ?? []).filter((kp) => kp.generated === f.path);
    const rule = GENERATOR_RULES.find((r) => r.testGenerated(f.path));

    if (!rule && !headerMarked && explicitKnown.length === 0) continue;

    generatedSet.add(f.path);
    const inferredSources = new Set<string>();
    if (headerFrom) inferredSources.add(headerFrom);
    for (const kp of explicitKnown) inferredSources.add(kp.source);
    if (rule) {
      for (const s of rule.inferSources(f.path, pathSet)) inferredSources.add(s);
    }

    const sourcePaths = [...inferredSources];
    const matchedSourcesInPr = sourcePaths.filter((s) => pathSet.has(s));
    const kind = explicitKnown[0]?.kind ?? rule?.kind ?? 'Generated file';

    let status: GeneratedSourcePair['status'];
    let detail: string;
    if (matchedSourcesInPr.length > 0) {
      status = 'paired';
      detail = `${kind} updated alongside ${matchedSourcesInPr.join(', ')}.`;
    } else if (sourcePaths.length > 0) {
      status = 'orphan_generated_edit';
      detail = `${kind} changed without its source input (${sourcePaths.join(', ')}) in this PR — verify it wasn’t hand-edited.`;
    } else {
      status = 'unmapped_generated';
      detail = `${kind} detected via header marker; no source input path was declared.`;
    }

    pairs.push({
      generatedPath: f.path,
      sourcePaths,
      matchedSourcesInPr,
      generatorKind: kind,
      status,
      detail,
    });
  }

  const staleSourceWarnings: StaleGeneratedWarning[] = [];
  for (const kp of opts?.knownPairs ?? []) {
    if (pathSet.has(kp.source) && !pathSet.has(kp.generated)) {
      staleSourceWarnings.push({
        sourcePath: kp.source,
        expectedGeneratedPath: kp.generated,
        generatorKind: kp.kind ?? 'Generated artifact',
        detail: `${kp.source} changed without updating ${kp.generated}.`,
      });
    }
  }

  return {
    revisionPin: pin,
    pairs,
    staleSourceWarnings,
    generatedPathSet: generatedSet,
  };
}
