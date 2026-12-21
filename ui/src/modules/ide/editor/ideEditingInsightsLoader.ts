// Pure live-data bridges for `IdeEditingInsightsModal.svelte` (OT-16.05, 16.06,
// 16.07, 16.08, 16.14, 16.16). Kept free of Svelte runes so both the modal and
// `node --test` unit tests execute the exact same production pipeline.

import {
  explainProjectSdkSelection,
  extractConstraintsFromManifest,
  compareToolchainConstraints,
  detectWrongProjectRoot,
  planRootRebind,
  previewSdkOverride,
  type InstalledToolchainVersion,
  type ProjectRootRebindPlan,
  type ProjectToolchainConstraint,
  type SdkCandidateInput,
  type SdkOverridePreview,
  type SdkSelectionExplanation,
  type ToolchainComparisonReport,
  type WrongProjectRootDiagnosis,
} from '../shell/ideSdkToolchain.ts';
import {
  explainGeneratedDiagnostics,
  type ExplainedDiagnostic,
} from './ideDiagnosticsAndNav.ts';
import {
  compareLineEndingsSeparately,
  inspectFormatterScopeConflicts,
  type FormatterConflictReport,
  type FormatterScopeLayer,
  type SeparatedContentAndEolComparison,
} from './ideFormattingAndText.ts';
import type {
  IdeDiagnostic,
  IdeOpenTab,
  IdeProjectEnvironment,
  IdeToolchainEcosystem,
} from '../store/ideTypes.ts';

function serializeTabDiskContentPure(
  tab: { eol?: IdeOpenTab['eol']; diskEols?: string[]; savedContent?: string },
  editorLfContent: string,
): string {
  const lf = editorLfContent.replace(/\r\n?/g, '\n');
  const def = tab.eol === '\r\n' ? '\r\n' : '\n';
  const eols = tab.diskEols;
  const oldLines = eols && typeof tab.savedContent === 'string' ? tab.savedContent.split('\n') : null;
  if (!eols || !oldLines || oldLines.length !== eols.length) return def === '\r\n' ? lf.replace(/\n/g, '\r\n') : lf;
  const newLines = lf.split('\n');
  let p = 0;
  while (p < oldLines.length && p < newLines.length && oldLines[p] === newLines[p]) p++;
  let so = oldLines.length;
  let sn = newLines.length;
  while (so > p && sn > p && oldLines[so - 1] === newLines[sn - 1]) { so--; sn--; }
  const sameSizeBlock = sn - p === so - p;
  let out = '';
  for (let i = 0; i < newLines.length; i++) {
    out += newLines[i];
    if (i === newLines.length - 1) break;
    const oldIdx = i < p ? i : i >= sn ? i - sn + so : sameSizeBlock ? i : -1;
    out += (oldIdx >= 0 ? eols[oldIdx] : '') || def;
  }
  return out;
}

export { previewSdkOverride, planRootRebind };

const MANIFEST_FILES = [
  'go.mod',
  'package.json',
  'Cargo.toml',
  'rust-toolchain.toml',
  'pyproject.toml',
  '.nvmrc',
  '.node-version',
] as const;

const ROOT_DISCOVERY_MANIFESTS = [
  'tsconfig.json',
  'go.mod',
  'package.json',
  'Cargo.toml',
  'pyproject.toml',
] as const;

export function normalizeSdkLanguage(lang?: string | null): string {
  const l = (lang ?? '').toLowerCase();
  if (l === 'ts' || l === 'tsx' || l === 'typescript' || l === 'js' || l === 'jsx' || l === 'javascript') return 'node';
  if (l === 'rs' || l === 'rust') return 'rust';
  if (l === 'py' || l === 'python') return 'python';
  if (l === 'golang' || l === 'go') return 'go';
  return l || 'node';
}

/** Build real SDK selection provenance candidates from project manifests, env overrides, and discovered toolchains (OT-16.05). */
export function buildProjectSdkExplanation(opts: {
  language: string;
  projectRoot: string;
  toolchains: readonly IdeToolchainEcosystem[];
  projectEnv?: IdeProjectEnvironment | null;
  manifestTexts?: ReadonlyMap<string, string>;
}): SdkSelectionExplanation {
  const sdkLang = normalizeSdkLanguage(opts.language);
  const candidates: SdkCandidateInput[] = [];
  const normRoot = opts.projectRoot.replace(/\\/g, '/').replace(/\/+$/, '') || '/';

  const eco = opts.toolchains.find((e) => normalizeSdkLanguage(e.ecosystem) === sdkLang);
  const installedSdks = (eco?.installed ?? []).filter((s) => !s.broken);
  const activeSdk = installedSdks.find((s) => s.active) ?? null;
  const installedByVer = new Map<string, (typeof installedSdks)[number]>();
  for (const sdk of installedSdks) {
    if (sdk.version) installedByVer.set(sdk.version.replace(/^v/i, ''), sdk);
  }

  // 1. Explicit project env override (`go_root`, `node_home`, `rust_toolchain`, `python_interpreter`, `java_home`, `env_vars`).
  const envOverridePath =
    sdkLang === 'go'
      ? opts.projectEnv?.go_root
      : sdkLang === 'node'
        ? opts.projectEnv?.node_home
        : sdkLang === 'rust'
          ? opts.projectEnv?.rust_toolchain
          : sdkLang === 'python'
            ? opts.projectEnv?.python_interpreter
            : sdkLang === 'java'
              ? opts.projectEnv?.java_home
              : null;
  const envVarOverride = opts.projectEnv?.env_vars?.find(
    (v) => v.key === `OTTO_${sdkLang.toUpperCase()}_VERSION` || v.key === `${sdkLang.toUpperCase()}_VERSION`,
  )?.value;
  let hasActiveExplicitOverride = false;
  if (envOverridePath || envVarOverride) {
    const raw = (envVarOverride ?? envOverridePath ?? '').trim();
    const cleaned = raw.replace(/^v/i, '');
    const hit =
      installedByVer.get(cleaned) ??
      installedSdks.find((s) => s.path === envOverridePath || (s.version && cleaned && s.version.includes(cleaned)));
    if (hit) hasActiveExplicitOverride = true;
    candidates.push({
      language: sdkLang,
      sdkName: eco?.display_name ?? sdkLang,
      version: hit?.version?.replace(/^v/i, '') ?? cleaned,
      executablePath: hit?.path ?? envOverridePath ?? `${sdkLang}@${cleaned}`,
      sourceKind: 'explicit_override',
      sourceFile: `${normRoot}/.otto/env`,
      available: Boolean(hit),
      isActive: Boolean(hit),
      unavailableReason: hit ? null : `${sdkLang} override '${raw}' is not installed on this target`,
    });
  }

  // 2. Version files & manifests (`.nvmrc`, `.node-version`, `rust-toolchain.toml`, `go.mod`, `package.json`, `pyproject.toml`).
  // Respect `sdk.active` (OT-16.05): when an installed SDK is explicitly active and does NOT
  // match the manifest version, distinguish a compatible inactive installed alternative from
  // the actually active resolved executable.
  const versionMatchesPrefix = (installedVer: string | undefined | null, wanted: string): boolean => {
    if (!installedVer || !wanted) return false;
    const norm = installedVer.replace(/^v/i, '');
    return norm === wanted || norm.startsWith(`${wanted}.`);
  };
  if (opts.manifestTexts) {
    for (const [filePath, text] of opts.manifestTexts.entries()) {
      const base = filePath.split('/').pop()?.toLowerCase() ?? '';
      const constraints = extractConstraintsFromManifest(filePath, text);
      for (const c of constraints) {
        if (normalizeSdkLanguage(c.tool) !== sdkLang) continue;
        const rawVer = c.constraint.replace(/^[<>^~=]+/, '').split(/\s+/)[0] ?? c.constraint;
        const cleaned = rawVer.replace(/^v/i, '');
        const activeMatchesManifest = Boolean(activeSdk && versionMatchesPrefix(activeSdk.version, cleaned));
        const compatibleAlt =
          installedByVer.get(cleaned) ??
          installedSdks.find((s) => versionMatchesPrefix(s.version, cleaned)) ??
          null;
        const isVersionFile = base === '.nvmrc' || base === '.node-version' || base === 'rust-toolchain.toml';

        if (activeSdk && !hasActiveExplicitOverride) {
          if (activeMatchesManifest) {
            const activeVer = (activeSdk.version ?? cleaned).replace(/^v/i, '');
            candidates.push({
              language: sdkLang,
              sdkName: eco?.display_name ?? sdkLang,
              version: activeVer,
              executablePath: activeSdk.path,
              sourceKind: isVersionFile ? 'version_file' : 'project_manifest',
              sourceFile: filePath,
              sourceLine: c.sourceLine ?? null,
              available: true,
              isActive: true,
            });
          } else {
            const activeVer = (activeSdk.version ?? 'system').replace(/^v/i, '');
            const altVer = compatibleAlt?.version?.replace(/^v/i, '') ?? cleaned;
            candidates.push({
              language: sdkLang,
              sdkName: eco?.display_name ?? sdkLang,
              version: altVer,
              executablePath: compatibleAlt?.path ?? `${sdkLang}@${cleaned}`,
              sourceKind: isVersionFile ? 'version_file' : 'project_manifest',
              sourceFile: filePath,
              sourceLine: c.sourceLine ?? null,
              available: false,
              isActive: false,
              unavailableReason: compatibleAlt
                ? `${sdkLang} ${altVer} (${compatibleAlt.path}) is installed as a compatible alternative for ${base}, but ${sdkLang} ${activeVer} (${activeSdk.path}) is currently active`
                : `${sdkLang} ${cleaned} requested by ${base} is not installed (active: ${sdkLang} ${activeVer})`,
            });
          }
        } else {
          const hit = compatibleAlt;
          candidates.push({
            language: sdkLang,
            sdkName: eco?.display_name ?? sdkLang,
            version: hit?.version?.replace(/^v/i, '') ?? cleaned,
            executablePath: hit?.path ?? `${sdkLang}@${cleaned}`,
            sourceKind: isVersionFile ? 'version_file' : 'project_manifest',
            sourceFile: filePath,
            sourceLine: c.sourceLine ?? null,
            available: Boolean(hit),
            isActive: Boolean(hit?.active),
            unavailableReason: hit ? null : `${sdkLang} ${cleaned} requested by ${base} is not installed`,
          });
        }
      }
    }
  }

  // 3. Installed toolchains from managed store or system PATH.
  for (const sdk of installedSdks) {
    const ver = (sdk.version ?? 'system').replace(/^v/i, '');
    const execPath = sdk.path;
    if (candidates.some((c) => c.available && c.executablePath === execPath && c.version === ver)) continue;
    candidates.push({
      language: sdkLang,
      sdkName: sdk.label || eco?.display_name || sdkLang,
      version: ver,
      executablePath: execPath,
      sourceKind: sdk.source === 'otto' || sdk.source === 'local' ? 'workspace_env' : 'system_path',
      sourceFile: sdk.path,
      available: true,
      isActive: Boolean(sdk.active),
    });
  }

  return explainProjectSdkSelection(sdkLang, normRoot, candidates);
}

/** Compare all extracted manifest constraints against the target's installed SDK inventory (OT-16.06). */
export function buildProjectToolchainComparison(opts: {
  projectRoot: string;
  toolchains: readonly IdeToolchainEcosystem[];
  manifestTexts: ReadonlyMap<string, string>;
  activeVersionsByTool?: ReadonlyMap<string, string>;
}): ToolchainComparisonReport {
  const constraints: ProjectToolchainConstraint[] = [];
  for (const [filePath, text] of opts.manifestTexts.entries()) {
    constraints.push(...extractConstraintsFromManifest(filePath, text));
  }

  const installed: InstalledToolchainVersion[] = [];
  for (const eco of opts.toolchains) {
    const tool = normalizeSdkLanguage(eco.ecosystem);
    const activeVer = opts.activeVersionsByTool?.get(tool);
    for (const sdk of eco.installed) {
      if (sdk.broken || !sdk.version) continue;
      const cleaned = sdk.version.replace(/^v/i, '');
      installed.push({
        tool,
        version: cleaned,
        executablePath: sdk.path,
        isActive: activeVer ? cleaned === activeVer.replace(/^v/i, '') : Boolean(sdk.active),
      });
    }
  }
  return compareToolchainConstraints(opts.projectRoot, constraints, installed);
}

/** Load project manifests from open tabs first, then via `readFile` for missing root & nested ancestor manifests. */
export async function collectProjectManifests(opts: {
  projectRoot: string;
  openTabs: readonly Pick<IdeOpenTab, 'path' | 'content'>[];
  readFile: (path: string) => Promise<string | null>;
  activeFilePath?: string | null;
}): Promise<Map<string, string>> {
  const normRoot = opts.projectRoot.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  const out = new Map<string, string>();
  const openByPath = new Map<string, string>();
  for (const t of opts.openTabs) {
    openByPath.set(t.path.replace(/\\/g, '/'), t.content);
  }
  const candidatePaths = new Set<string>();
  for (const name of MANIFEST_FILES) {
    candidatePaths.add(normRoot === '/' ? `/${name}` : `${normRoot}/${name}`);
  }
  const activeNorm = opts.activeFilePath?.replace(/\\/g, '/').replace(/\/+$/, '') ?? '';
  if (activeNorm && activeNorm.startsWith(`${normRoot}/`)) {
    let dir = activeNorm.slice(0, activeNorm.lastIndexOf('/'));
    let depth = 0;
    while (dir.length > normRoot.length && depth < 8) {
      for (const name of ROOT_DISCOVERY_MANIFESTS) {
        candidatePaths.add(`${dir}/${name}`);
      }
      const slash = dir.lastIndexOf('/');
      if (slash <= 0) break;
      dir = dir.slice(0, slash);
      depth++;
    }
  }
  await Promise.all(
    [...candidatePaths].map(async (full) => {
      if (openByPath.has(full)) {
        out.set(full, openByPath.get(full)!);
        return;
      }
      const text = await opts.readFile(full).catch(() => null);
      if (typeof text === 'string' && text.length > 0) {
        out.set(full, text);
      }
    }),
  );
  return out;
}

/** Compare the active file against its bound LSP root using both daemon inspection and manifest walk (OT-16.07). */
export function buildProjectRootDiagnosis(opts: {
  filePath: string;
  language: string;
  activeLspRoot: string;
  knownManifestPaths: readonly string[];
  daemonReport?: {
    file_path: string;
    active_lsp_root: string;
    expected_project_root: string;
    mismatch_kind: string;
    is_mismatched: boolean;
    reason: string;
  } | null;
}): WrongProjectRootDiagnosis {
  // Trust the daemon's live LSP pool report for BOTH aligned (`is_mismatched: false`) and
  // mismatched states so a correctly bound nested package never regresses to a false
  // client-side mismatch against the umbrella workspace root (OT-16.07).
  if (opts.daemonReport) {
    if (!opts.daemonReport.is_mismatched) {
      return {
        filePath: opts.daemonReport.file_path,
        language: opts.language,
        activeLspRoot: opts.daemonReport.active_lsp_root,
        expectedProjectRoot: opts.daemonReport.expected_project_root,
        expectedManifest: null,
        mismatchKind: 'aligned',
        isMismatched: false,
        reason: opts.daemonReport.reason || 'File is analyzed under its matching project root.',
        impact: 'None — analysis root matches the nearest project manifest.',
        suggestedAction: null,
      };
    }
    const kind =
      opts.daemonReport.mismatch_kind === 'nested_subproject' ||
      opts.daemonReport.mismatch_kind === 'outside_workspace' ||
      opts.daemonReport.mismatch_kind === 'sibling_project'
        ? opts.daemonReport.mismatch_kind
        : 'nested_subproject';
    return {
      filePath: opts.daemonReport.file_path,
      language: opts.language,
      activeLspRoot: opts.daemonReport.active_lsp_root,
      expectedProjectRoot: opts.daemonReport.expected_project_root,
      expectedManifest: null,
      mismatchKind: kind,
      isMismatched: true,
      reason: opts.daemonReport.reason,
      impact: 'Subproject dependencies, compiler flags, and diagnostics may resolve against the wrong root.',
      suggestedAction: `Switch ${opts.language} analysis root to ${opts.daemonReport.expected_project_root}`,
    };
  }
  return detectWrongProjectRoot(
    opts.filePath,
    opts.language,
    opts.activeLspRoot,
    opts.knownManifestPaths,
  );
}

/** Select visible diagnostics for the insights modal with filter & expansion so generated
 *  or inherited diagnostics past index 8 are always reachable (OT-16.08). */
export function selectVisibleDiagnostics(
  items: readonly ExplainedDiagnostic[],
  opts: { filter: 'all' | 'generated'; expanded: boolean; collapsedLimit?: number },
): {
  visible: ExplainedDiagnostic[];
  totalMatching: number;
  hiddenCount: number;
  hiddenGeneratedCount: number;
} {
  const limit = Math.max(1, opts.collapsedLimit ?? 8);
  const matching =
    opts.filter === 'generated'
      ? items.filter((d) => d.generatedOrigin.isGenerated)
      : [...items];
  const visible = opts.expanded ? matching : matching.slice(0, limit);
  const hidden = opts.expanded ? [] : matching.slice(limit);
  return {
    visible,
    totalMatching: matching.length,
    hiddenCount: hidden.length,
    hiddenGeneratedCount: hidden.filter((d) => d.generatedOrigin.isGenerated).length,
  };
}

/** Carry `relatedPaths` through from `ide.problems` into `explainGeneratedDiagnostics` (OT-16.08). */
export function explainIdeProblems(
  problems: readonly IdeDiagnostic[],
  activeTab: Pick<IdeOpenTab, 'path' | 'content'> | null,
): { items: ExplainedDiagnostic[]; generatedCount: number; inheritedCount: number } {
  const raw = problems.map((p, idx) => ({
    id: `prob_${idx}`,
    filePath: p.path,
    line: p.line,
    column: p.col ?? p.column,
    severity:
      p.severity === 'error' || p.severity === 'warning' || p.severity === 'info' || p.severity === 'hint'
        ? p.severity
        : ('info' as const),
    message: p.message,
    source: p.source,
    code: p.code,
    relatedPaths: p.relatedPaths ?? p.related_paths ?? [],
    fileHeaderText: p.path === activeTab?.path ? activeTab.content.slice(0, 1200) : null,
  }));
  return explainGeneratedDiagnostics(raw);
}

export interface DaemonFormatterLayer {
  scope: string;
  source_label: string;
  settings: Record<string, string>;
}

/** Convert daemon `.editorconfig` / `.prettierrc*` / `biome.json` / `rustfmt.toml` layers + IDE prefs into a unified conflict report (OT-16.14). */
export function buildFormatterScopeConflictReport(opts: {
  filePath: string;
  language: string;
  tabSize: number;
  eol: '\r\n' | '\n';
  daemonLayers?: readonly DaemonFormatterLayer[] | null;
}): FormatterConflictReport {
  const layers: FormatterScopeLayer[] = [];

  for (const dl of opts.daemonLayers ?? []) {
    const scope =
      dl.scope === 'editorconfig'
        ? 'editorconfig'
        : dl.scope === 'prettier' || dl.scope === 'project_formatter'
          ? 'project_formatter_config'
          : dl.scope === 'user_ide'
            ? 'user_ide_settings'
            : 'project_formatter_config';
    const settings: FormatterScopeLayer['settings'] = {};
    if (dl.settings.indent_style) {
      settings.indentStyle = dl.settings.indent_style.startsWith('tab') ? 'tabs' : 'spaces';
    }
    if (dl.settings.indent_size && Number.isFinite(Number(dl.settings.indent_size))) {
      settings.indentSize = Number(dl.settings.indent_size);
    }
    if (dl.settings.end_of_line === 'lf' || dl.settings.end_of_line === 'crlf' || dl.settings.end_of_line === 'cr') {
      settings.endOfLine = dl.settings.end_of_line;
    }
    if (dl.settings.max_line_length && Number.isFinite(Number(dl.settings.max_line_length))) {
      settings.lineWidth = Number(dl.settings.max_line_length);
    }
    if (dl.settings.insert_final_newline) {
      settings.insertFinalNewline = dl.settings.insert_final_newline === 'true';
    }
    if (dl.settings.trim_trailing_whitespace) {
      settings.trimTrailingWhitespace = dl.settings.trim_trailing_whitespace === 'true';
    }
    if (Object.keys(settings).length > 0) {
      layers.push({
        scope,
        sourceLabel: dl.source_label,
        sourcePath: dl.source_label.startsWith('.') || dl.source_label.includes('.') ? dl.source_label : null,
        settings,
      });
    }
  }

  // Ensure user IDE preferences layer is present if daemon didn't emit it (e.g., SSH or offline).
  if (!layers.some((l) => l.scope === 'user_ide_settings')) {
    layers.push({
      scope: 'user_ide_settings',
      sourceLabel: 'IDE Editor Preferences',
      sourcePath: null,
      settings: {
        indentStyle: opts.language === 'go' ? 'tabs' : 'spaces',
        indentSize: opts.tabSize,
        endOfLine: opts.eol === '\r\n' ? 'crlf' : 'lf',
      },
    });
  }

  layers.push({
    scope: 'language_default',
    sourceLabel: `${opts.language || 'Text'} defaults`,
    sourcePath: null,
    settings: {
      indentStyle: opts.language === 'go' ? 'tabs' : 'spaces',
      indentSize: opts.language === 'python' || opts.language === 'rust' ? 4 : 2,
      endOfLine: 'lf',
    },
  });

  return inspectFormatterScopeConflicts(opts.filePath, layers);
}

/**
 * Compare the original on-disk serialized text (preserving `savedEol` / `savedDiskEols`)
 * against the pending serialized write (`eol` / `diskEols`) so LF→CRLF changes in the
 * status strip surface accurately alongside normalized content diffs (OT-16.16).
 */
export function buildTabEolComparison(
  tab: Pick<IdeOpenTab, 'content' | 'savedContent' | 'eol' | 'savedEol' | 'diskEols' | 'savedDiskEols'>,
): SeparatedContentAndEolComparison {
  const originalSerialized = serializeTabDiskContentPure(
    {
      eol: tab.savedEol ?? tab.eol ?? '\n',
      diskEols: tab.savedDiskEols,
      savedContent: tab.savedContent ?? '',
    },
    tab.savedContent ?? '',
  );
  const pendingSerialized = serializeTabDiskContentPure(
    {
      eol: tab.eol ?? '\n',
      diskEols: tab.diskEols,
      savedContent: tab.savedContent ?? '',
    },
    tab.content ?? '',
  );
  return compareLineEndingsSeparately(originalSerialized, pendingSerialized);
}

export type {
  ProjectRootRebindPlan,
  SdkOverridePreview,
  SdkSelectionExplanation,
  ToolchainComparisonReport,
  WrongProjectRootDiagnosis,
};
