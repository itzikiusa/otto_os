// Per-repository Go build tags (`//go:build` / `// +build`) and per-repository
// `Run All Tests` / `Run All Tests with Coverage` / `Debug All Tests` helpers.
// Strictly scopes test execution and Go build tags to a single repository root
// (never lumping unrelated repos in a multi-repo umbrella project).

import {
  extractGoBuildTagsFromSource,
  resolveEffectiveRepoGoBuildTags,
  sanitizeGoBuildTags,
} from '../../../lib/goBuildTags.ts';
import type {
  IdeFsEntry,
  IdeProjectEnvironment,
  IdeProjectRoot,
  IdeRunConfig,
} from './ideTypes.ts';

function cleanPath(p: string): string {
  const norm = p.replace(/\\/g, '/').replace(/\/+$/, '');
  return norm || '/';
}

function repoBaseName(repoPath: string): string {
  const clean = cleanPath(repoPath);
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) || clean : clean;
}

export function normalizeGoBuildTags(
  raw: string | readonly string[] | null | undefined,
): string[] {
  return sanitizeGoBuildTags(typeof raw === 'string' ? [raw] : raw);
}

export function resolveRepoRootForPath(
  primaryRoot: string,
  projectRoots: readonly Pick<IdeProjectRoot, 'path' | 'name'>[],
  candidatePath?: string | null,
): { path: string; name: string } {
  const normPrimary = cleanPath(primaryRoot);
  const fallbackName =
    projectRoots.find((r) => cleanPath(r.path) === normPrimary)?.name ??
    repoBaseName(normPrimary);
  if (!candidatePath) return { path: normPrimary, name: fallbackName };

  const normCandidate = cleanPath(candidatePath);
  let bestPath = '';
  let bestName = '';
  for (let i = 0; i < projectRoots.length; i++) {
    const rp = cleanPath(projectRoots[i].path);
    if (
      (normCandidate === rp || normCandidate.startsWith(`${rp}/`)) &&
      rp.length > bestPath.length
    ) {
      bestPath = rp;
      bestName = projectRoots[i].name || repoBaseName(rp);
    }
  }
  if (bestPath) return { path: bestPath, name: bestName };
  if (normCandidate === normPrimary || normCandidate.startsWith(`${normPrimary}/`)) {
    return { path: normPrimary, name: fallbackName };
  }
  return { path: normPrimary, name: fallbackName };
}

// Only the editor needs this synchronous lookup. Importing it in the root
// store would load the tag parser and test planner on every IDE route.
export function getRepoGoBuildTags(
  host: {
    target: { root: string };
    projectRoots: readonly Pick<IdeProjectRoot, 'path' | 'name'>[];
    projectEnv: IdeProjectEnvironment | null;
    activePath: string | null;
  },
  pathOrRoot?: string | null,
): string[] {
  const repo = resolveRepoRootForPath(host.target.root, host.projectRoots, pathOrRoot ?? host.activePath);
  return resolveRepoGoBuildTags(host.projectEnv, host.target.root, repo.path);
}

export function resolveRepoGoBuildTags(
  env: IdeProjectEnvironment | null | undefined,
  primaryRoot: string,
  repoRoot: string,
  sourceContent?: string | null,
): string[] {
  const configured = resolveEffectiveRepoGoBuildTags(
    repoRoot,
    primaryRoot,
    env?.go_build_tags ?? [],
    env?.module_go_build_tags,
  );
  if (!sourceContent) return configured;
  return sanitizeGoBuildTags([...configured, ...extractGoBuildTagsFromSource(sourceContent)]);
}

export function mergeGoBuildTagsIntoFlags(
  existingFlags: readonly string[] | undefined,
  tags: readonly string[],
): string[] {
  const base = [...(existingFlags ?? [])];
  const normTags = normalizeGoBuildTags(tags);
  if (normTags.length === 0) return base;

  const collected: string[] = [];
  const stripped: string[] = [];
  for (let i = 0; i < base.length; i++) {
    const f = base[i];
    if (f.startsWith('-tags=') || f.startsWith('--tags=')) {
      collected.push(f.slice(f.indexOf('=') + 1));
    } else if ((f === '-tags' || f === '--tags') && i + 1 < base.length) {
      collected.push(base[i + 1]);
      i += 1;
    } else {
      stripped.push(f);
    }
  }
  const merged = normalizeGoBuildTags([...collected, ...normTags]);
  if (merged.length === 0) return stripped;
  return [...stripped, `-tags=${merged.join(',')}`];
}

export type RepoTestExecutionMode = 'run' | 'coverage' | 'debug';

export type RepoTestExecutionPlan =
  | {
      kind: 'run';
      repoRoot: string;
      repoName: string;
      adhoc: Partial<IdeRunConfig> & { name: string; runner: string };
    }
  | {
      kind: 'debug';
      repoRoot: string;
      repoName: string;
      language: string;
      launch: {
        program: string;
        args: string[];
        build_flags: string[];
        cwd: string;
        is_test?: boolean;
      };
    };

type RepoTestEcosystem = 'go' | 'rust' | 'zig' | 'cpp_cmake' | 'cpp_meson' | 'dotnet' | 'maven' | 'gradle' | 'vitest' | 'npm' | 'pytest';

export function detectRepoTestEcosystem(opts: {
  repoRoot: string;
  runConfigs: readonly IdeRunConfig[];
  detectedConfigs: readonly IdeRunConfig[];
  dirEntries: readonly Pick<IdeFsEntry, 'name' | 'path'>[];
  openTabs: readonly { path: string; language?: string }[];
}): RepoTestEcosystem {
  const normRepo = cleanPath(opts.repoRoot);
  const entryNames = new Set(opts.dirEntries.map((e) => e.name.toLowerCase()));
  if (entryNames.has('go.mod') || entryNames.has('go.work')) return 'go';
  if (entryNames.has('cargo.toml')) return 'rust';
  if (entryNames.has('build.zig') || entryNames.has('build.zig.zon')) return 'zig';
  if (entryNames.has('cmakelists.txt')) return 'cpp_cmake';
  if (entryNames.has('meson.build')) return 'cpp_meson';
  if (entryNames.has('global.json') || [...entryNames].some((n) => /\.(?:sln|slnx|csproj|fsproj)$/.test(n))) return 'dotnet';
  if (entryNames.has('pom.xml')) return 'maven';
  if (entryNames.has('build.gradle') || entryNames.has('build.gradle.kts')) return 'gradle';
  if (
    entryNames.has('vitest.config.ts') ||
    entryNames.has('vitest.config.js') ||
    entryNames.has('vitest.config.mts')
  ) {
    return 'vitest';
  }
  if (entryNames.has('package.json')) return 'npm';
  if (
    entryNames.has('pyproject.toml') ||
    entryNames.has('pytest.ini') ||
    entryNames.has('requirements.txt')
  ) {
    return 'pytest';
  }

  const scopedConfigs = [...opts.runConfigs, ...opts.detectedConfigs].filter((c) => {
    const cwd = c.cwd ? cleanPath(c.cwd) : '';
    const tp = c.target_path ? cleanPath(c.target_path) : '';
    return (
      cwd === normRepo ||
      cwd.startsWith(`${normRepo}/`) ||
      tp === normRepo ||
      tp.startsWith(`${normRepo}/`)
    );
  });
  for (let i = 0; i < scopedConfigs.length; i++) {
    const r = scopedConfigs[i].runner;
    if (r.startsWith('go_')) return 'go';
    if (r.startsWith('cargo_')) return 'rust';
    if (r.startsWith('zig_')) return 'zig';
    if (r === 'cmake' || r === 'ctest' || r === 'cpp_run' || r === 'unreal') return 'cpp_cmake';
    if (r === 'meson') return 'cpp_meson';
    if (r.startsWith('dotnet_')) return 'dotnet';
    if (r === 'maven' || r === 'java_junit') return 'maven';
    if (r === 'gradle') return 'gradle';
    if (r === 'vitest') return 'vitest';
    if (r === 'npm' || r === 'node') return 'npm';
    if (r === 'pytest' || r === 'python') return 'pytest';
  }

  for (let i = 0; i < opts.openTabs.length; i++) {
    const t = opts.openTabs[i];
    const tp = cleanPath(t.path);
    if (tp !== normRepo && !tp.startsWith(`${normRepo}/`)) continue;
    const lang = (t.language ?? '').toLowerCase();
    if (lang === 'go' || tp.endsWith('.go')) return 'go';
    if (lang === 'rust' || tp.endsWith('.rs')) return 'rust';
    if (lang === 'zig' || tp.endsWith('.zig')) return 'zig';
    if (lang === 'cpp' || lang === 'c' || /\.(?:cpp|cc|cxx|hpp|h|c)$/.test(tp)) return 'cpp_cmake';
    if (lang === 'csharp' || lang === 'fsharp' || tp.endsWith('.cs') || tp.endsWith('.fs')) return 'dotnet';
    if (lang === 'java' || tp.endsWith('.java')) return 'maven';
    if (lang === 'python' || tp.endsWith('.py')) return 'pytest';
    if (
      lang === 'typescript' ||
      lang === 'javascript' ||
      /\.(?:ts|tsx|js|jsx|svelte)$/.test(tp)
    ) {
      return 'vitest';
    }
  }
  return 'go';
}

export function resolveRepoTestPlan(opts: {
  repoRoot: string;
  repoName?: string;
  mode: RepoTestExecutionMode;
  runConfigs: readonly IdeRunConfig[];
  detectedConfigs: readonly IdeRunConfig[];
  dirEntries: readonly Pick<IdeFsEntry, 'name' | 'path'>[];
  openTabs: readonly { path: string; language?: string }[];
  goBuildTags: readonly string[];
  inheritShellEnv?: boolean;
}): RepoTestExecutionPlan {
  const repoRoot = cleanPath(opts.repoRoot);
  const repoName = opts.repoName || repoBaseName(repoRoot);
  const eco = detectRepoTestEcosystem(opts);
  const goFlags = eco === 'go' ? mergeGoBuildTagsIntoFlags([], opts.goBuildTags) : [];

  if (opts.mode === 'debug') {
    if (eco === 'go') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'go',
        launch: {
          program: `${repoRoot}/...`,
          args: [],
          build_flags: goFlags,
          cwd: repoRoot,
        },
      };
    }
    if (eco === 'rust') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'rust',
        launch: { program: repoRoot, args: [], build_flags: [], cwd: repoRoot },
      };
    }
    if (eco === 'zig') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'zig',
        launch: { program: repoRoot, args: [], build_flags: [], cwd: repoRoot, is_test: true },
      };
    }
    if (eco === 'cpp_cmake' || eco === 'cpp_meson') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'cpp',
        launch: { program: repoRoot, args: [], build_flags: [], cwd: repoRoot },
      };
    }
    if (eco === 'dotnet') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'csharp',
        launch: { program: repoRoot, args: [], build_flags: [], cwd: repoRoot, is_test: true },
      };
    }
    if (eco === 'maven' || eco === 'gradle') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'java',
        launch: {
          program: repoRoot,
          args: eco === 'maven' ? ['-Dmaven.surefire.debug', 'test'] : ['test', '--debug-jvm'],
          build_flags: [],
          cwd: repoRoot,
        },
      };
    }
    if (eco === 'pytest') {
      return {
        kind: 'debug',
        repoRoot,
        repoName,
        language: 'python',
        launch: { program: repoRoot, args: ['-m', 'pytest'], build_flags: [], cwd: repoRoot },
      };
    }
    return {
      kind: 'debug',
      repoRoot,
      repoName,
      language: 'typescript',
      launch: { program: repoRoot, args: [], build_flags: [], cwd: repoRoot },
    };
  }

  const isCoverage = opts.mode === 'coverage';
  const titlePrefix = isCoverage ? 'Test All with Coverage' : 'Test All';
  const name = `${titlePrefix} (${repoName})`;
  const common = {
    id: `repo-${opts.mode}-${repoName}`,
    name,
    cwd: repoRoot,
    coverage: isCoverage,
    env_overrides: {},
    inherit_shell_env: opts.inheritShellEnv ?? true,
  };

  switch (eco) {
    case 'go':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: {
          ...common,
          runner: 'go_test',
          // No args: the daemon adds `-v` and runs `target_path` only when `args` is empty.
          target_path: './...',
          args: [],
          build_flags: goFlags,
        },
      };
    case 'rust':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'cargo_test', args: [] },
      };
    case 'zig':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'zig_test', args: ['build', 'test'] },
      };
    case 'cpp_cmake':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'ctest', args: ['--test-dir', 'build', '--output-on-failure'] },
      };
    case 'cpp_meson':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'meson', args: ['test', '-C', 'builddir'] },
      };
    case 'dotnet':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'dotnet_test', args: [] },
      };
    case 'maven':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'maven', args: ['test'] },
      };
    case 'gradle':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'gradle', args: ['test'] },
      };
    case 'vitest':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'vitest', args: ['run'] },
      };
    case 'npm':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'npm', args: ['test'] },
      };
    case 'pytest':
      return {
        kind: 'run',
        repoRoot,
        repoName,
        adhoc: { ...common, runner: 'pytest', args: [] },
      };
  }
}

/** Extract `is_test` and `OTTO_NPM_SCRIPT` hints from a selected run configuration
 *  so auto-discovered `npm run test` / `dotnet_test` configs still carry test/script
 *  intent to `/ide/debug/sessions` even when `config_id` is omitted (BUG-30, BUG-25). */
export function resolveConfigDebugHints(
  cfg?: { runner?: string; kind?: string; args?: readonly string[] } | null,
): { isTest: boolean; envHints: Record<string, string> } {
  const args = cfg?.args ?? [];
  const npmScript = cfg?.runner === 'npm'
    ? (args[0] === 'run' ? args[1] : args[0] === 'test' ? 'test' : undefined)
    : undefined;
  const isTest = Boolean(cfg?.runner === 'dotnet_test' || cfg?.kind === 'test' || npmScript === 'test');
  const envHints: Record<string, string> = {};
  if (cfg?.runner === 'dotnet_test') envHints.OTTO_DOTNET_TEST_DEBUG = '1';
  if (npmScript) envHints.OTTO_NPM_SCRIPT = npmScript;
  return { isTest, envHints };
}
