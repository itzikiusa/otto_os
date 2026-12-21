// Post-run outcomes & target diagnostics (Pass 5):
// - OT-17.07: Offer restart from a changed test with the same parameters
// - OT-17.17: Provide per-test rerun commands from structured output
// - OT-17.18: Report terminated children after stopping a compound run
// - OT-17.19: Compare benchmark distributions across toolchain versions
// - OT-17.24: Capture a failing scratch run as an isolated test fixture
// - OT-17.25: Explain why a remote target cannot use a local runner

import type { RunConfigLike, TestCaseResultLike } from '../ideRunDebugEnv.ts';

export {
  buildFailingScratchInputForRun,
  captureFailingScratchFixture,
  compareBenchmarkDistributions,
  explainRemoteLocalRunnerIncompatibility,
  parseBenchmarkSamplesFromOutput,
  type BenchmarkDistributionComparison,
  type BenchmarkSamplesInput,
  type BenchmarkStats,
  type BenchmarkVerdict,
  type CapturedScratchFixture,
  type FailingScratchRunInput,
  type RemoteRunnerExplanation,
} from './ideRunDiagnosticsAndBenchmarks.ts';

function shellQuote(arg: string): string {
  if (arg.length > 0 && /^[A-Za-z0-9_./:=+-]+$/.test(arg)) return arg;
  return `'${arg.replace(/'/g, "'\\''")}'`;
}

function normalizePath(p: string): string {
  return p.trim().replace(/\\/g, '/').replace(/^\.\//, '');
}

// ---------------------------------------------------------------------------
// OT-17.07: Offer restart from a changed test with the same parameters
// ---------------------------------------------------------------------------

export interface ChangedTestRestartOffer {
  configId: string;
  configName: string;
  changedFiles: string[];
  matchedTestNames: string[];
  restartConfig: RunConfigLike;
  preservedArgs: string[];
  preservedEnvKeys: string[];
  summary: string;
}

export function planChangedTestRestart(
  previousConfig: RunConfigLike,
  previousResults: readonly TestCaseResultLike[],
  changedFiles: readonly string[],
): ChangedTestRestartOffer | null {
  const normChanged = changedFiles.map(normalizePath).filter(Boolean);
  if (normChanged.length === 0) return null;

  const matchedTests: string[] = [];
  const matchedFiles = new Set<string>();

  for (const tc of previousResults) {
    if (!tc.file) continue;
    const normTc = normalizePath(tc.file);
    if (normChanged.some((c) => normTc === c || normTc.endsWith(`/${c}`) || c.endsWith(`/${normTc}`))) {
      if (!matchedTests.includes(tc.name)) matchedTests.push(tc.name);
      matchedFiles.add(normTc);
    }
  }

  if (matchedFiles.size === 0 && previousConfig.target_path) {
    const normTp = normalizePath(previousConfig.target_path);
    if (normChanged.some((c) => normTp === c || normTp.endsWith(`/${c}`))) {
      matchedFiles.add(normTp);
      if (previousConfig.test_filter) matchedTests.push(previousConfig.test_filter);
    }
  }

  if (matchedFiles.size === 0) return null;

  const runner = previousConfig.runner.toLowerCase();
  const nextFilter =
    matchedTests.length > 0
      ? runner === 'go_test'
        ? `^(${matchedTests.join('|')})$`
        : runner === 'pytest'
          ? matchedTests.join(' or ')
          : matchedTests.join('|')
      : previousConfig.test_filter ?? null;

  const restartConfig: RunConfigLike = {
    ...previousConfig,
    args: [...(previousConfig.args ?? [])],
    build_flags: [...(previousConfig.build_flags ?? [])],
    env_overrides: { ...(previousConfig.env_overrides ?? {}) },
    test_filter: nextFilter,
  };

  return {
    configId: previousConfig.id,
    configName: previousConfig.name,
    changedFiles: [...matchedFiles].sort(),
    matchedTestNames: matchedTests,
    restartConfig,
    preservedArgs: [...(previousConfig.args ?? [])],
    preservedEnvKeys: Object.keys(previousConfig.env_overrides ?? {}).sort(),
    summary: `Restart ${Math.max(matchedTests.length, matchedFiles.size)} changed test target using “${previousConfig.name}” with the same parameters.`,
  };
}

// ---------------------------------------------------------------------------
// OT-17.17: Provide per-test rerun commands from structured output
// ---------------------------------------------------------------------------

export interface PerTestRerunCommand {
  /** Stable unique row key including config, file, suite, testName, and occurrence index (OT-17.17). */
  rowKey: string;
  configId: string;
  testName: string;
  suite: string | null;
  file: string | null;
  status: TestCaseResultLike['status'];
  commandLine: string;
  runConfig: RunConfigLike;
}

function escapeRegex(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function goTestRunPattern(testName: string): string {
  return testName
    .split('/')
    .map((seg) => `^${escapeRegex(seg)}$`)
    .join('/');
}

export function buildPerTestRerunCommands(
  baseConfig: RunConfigLike,
  results: readonly TestCaseResultLike[],
): PerTestRerunCommand[] {
  const runner = baseConfig.runner.toLowerCase();
  const seenCounts = new Map<string, number>();
  return results.map((tc) => {
    let commandLine: string;
    let testFilter = tc.name;
    if (runner === 'go_test') {
      testFilter = goTestRunPattern(tc.name);
      const pkg = tc.suite && tc.suite.trim() ? tc.suite.trim() : './...';
      commandLine = `go test ${shellQuote(pkg)} -run ${shellQuote(testFilter)}`;
    } else if (runner === 'cargo_test') {
      commandLine = `cargo test ${shellQuote(tc.name)} -- --exact`;
    } else if (runner === 'pytest') {
      const nodeId = tc.file
        ? tc.suite
          ? `${tc.file}::${tc.suite}::${tc.name}`
          : `${tc.file}::${tc.name}`
        : tc.suite
          ? `${tc.suite}::${tc.name}`
          : tc.name;
      testFilter = nodeId;
      commandLine = `pytest ${shellQuote(nodeId)}`;
    } else if (runner === 'vitest') {
      const fileArg = tc.file ? ` ${shellQuote(tc.file)}` : '';
      commandLine = `npx vitest run${fileArg} -t ${shellQuote(tc.name)}`;
    } else if (runner === 'jest') {
      const fileArg = tc.file ? ` ${shellQuote(tc.file)}` : '';
      commandLine = `npx jest${fileArg} -t ${shellQuote(tc.name)}`;
    } else if (runner === 'maven') {
      testFilter = tc.suite ? `${tc.suite}#${tc.name}` : tc.name;
      commandLine = `mvn test -Dtest=${shellQuote(testFilter)}`;
    } else if (runner === 'gradle') {
      testFilter = tc.suite ? `${tc.suite}.${tc.name}` : tc.name;
      commandLine = `./gradlew test --tests ${shellQuote(testFilter)}`;
    } else if (runner === 'dotnet_test') {
      testFilter = tc.suite ? `${tc.suite}.${tc.name}` : tc.name;
      commandLine = `dotnet test --filter ${shellQuote(`FullyQualifiedName~${testFilter}`)}`;
    } else if (runner === 'playwright') {
      const target = tc.file ? ` ${shellQuote(tc.line ? `${tc.file}:${tc.line}` : tc.file)}` : '';
      commandLine = `npx playwright test${target} -g ${shellQuote(tc.name)}`;
    } else {
      commandLine = `${shellQuote(baseConfig.command || 'test')} ${shellQuote(tc.name)}`;
    }

    const baseKey = `${baseConfig.id}\0${tc.file ?? ''}\0${tc.suite ?? ''}\0${tc.name}`;
    const occ = seenCounts.get(baseKey) ?? 0;
    seenCounts.set(baseKey, occ + 1);
    const rowKey = `${baseKey}\0${occ}`;

    return {
      rowKey,
      configId: baseConfig.id,
      testName: tc.name,
      suite: tc.suite ?? null,
      file: tc.file ?? null,
      status: tc.status,
      commandLine,
      runConfig: {
        ...baseConfig,
        name: `${baseConfig.name}: ${tc.suite ? `${tc.suite}::${tc.name}` : tc.name}`,
        test_filter: testFilter,
      },
    };
  });
}

// ---------------------------------------------------------------------------
// OT-17.18: Report terminated children after stopping a compound run
// ---------------------------------------------------------------------------

export type CompoundChildStatus = 'terminated_gracefully' | 'force_killed' | 'already_exited' | 'still_running';

export interface CompoundChildOutcome {
  configId: string;
  configName: string;
  pid?: number | null;
  pgid?: number | null;
  status: CompoundChildStatus;
  exitCode?: number | null;
  elapsedMs: number;
}

export interface CompoundStopReport {
  compoundConfigId: string;
  compoundConfigName: string;
  totalChildren: number;
  terminatedGracefully: number;
  forceKilled: number;
  alreadyExited: number;
  stragglerCount: number;
  allStopped: boolean;
  children: CompoundChildOutcome[];
  summary: string;
}

export function summarizeCompoundStop(
  compoundConfigId: string,
  compoundConfigName: string,
  children: readonly CompoundChildOutcome[],
): CompoundStopReport {
  const terminatedGracefully = children.filter((c) => c.status === 'terminated_gracefully').length;
  const forceKilled = children.filter((c) => c.status === 'force_killed').length;
  const alreadyExited = children.filter((c) => c.status === 'already_exited').length;
  const stragglerCount = children.filter((c) => c.status === 'still_running').length;
  const allStopped = stragglerCount === 0;
  const summary = allStopped
    ? `Stopped compound run “${compoundConfigName}”: ${children.length} terminated (${terminatedGracefully} graceful, ${forceKilled} force-killed, ${alreadyExited} already exited).`
    : `Compound run “${compoundConfigName}” stop incomplete: ${stragglerCount} of ${children.length} still running.`;

  return {
    compoundConfigId,
    compoundConfigName,
    totalChildren: children.length,
    terminatedGracefully,
    forceKilled,
    alreadyExited,
    stragglerCount,
    allStopped,
    children: [...children],
    summary,
  };
}

/** Select ONLY the parent run and verified child runs whose `parentRunId === parentRunId` (OT-17.18).
 *  Independent runs that merely share a member `configId` are NEVER stopped. */
export function selectRunsToStopForCompound(
  parentRunId: string,
  allRuns: readonly { id: string; status: string }[],
  launchById: Readonly<Record<string, { parentRunId?: string | null } | undefined>>,
): { verifiedChildRunIdsToStop: string[]; alreadyStoppedChildRunIds: string[] } {
  const verifiedChildRunIdsToStop: string[] = [];
  const alreadyStoppedChildRunIds: string[] = [];
  for (const r of allRuns) {
    if (r.id === parentRunId) continue;
    if (launchById[r.id]?.parentRunId !== parentRunId) continue;
    if (r.status === 'running') verifiedChildRunIdsToStop.push(r.id);
    else alreadyStoppedChildRunIds.push(r.id);
  }
  return { verifiedChildRunIdsToStop, alreadyStoppedChildRunIds };
}

const COMPOUND_STEP_HEADER_RE = /^──\s*\[(\d+)\/[^\]]+\]\s*(.+?)\s*──$/;

/** Collect actual step/child outcomes for a compound parent run (OT-17.18):
 *  - If verified child runs exist with `parent_run_id === parentRunId`, report ONLY those verified children.
 *  - Otherwise (the daemon's sequential multi-step execution inside `parentRun`), derive each step's
 *    actual outcome from `parentRun.output` step headers (`── [N/...] Name ──`) and `parentRun.status`.
 *  Independent runs with the same `config_id` are strictly ignored. */
export function collectCompoundStepOutcomesForParent(
  parentRunId: string,
  childSpecs: readonly { configId: string; configName: string }[],
  parentRun: {
    id: string;
    status: string;
    exit_code?: number | null;
    duration_ms?: number | null;
    output?: readonly string[];
  },
  allRuns: readonly {
    id: string;
    config_id?: string | null;
    parent_run_id?: string | null;
    title: string;
    status: string;
    exit_code?: number | null;
    duration_ms?: number | null;
    stopping?: boolean;
    pid?: number | null;
    pgid?: number | null;
  }[],
  forcedKillIds: ReadonlySet<string> = new Set(),
  preStoppedIds: ReadonlySet<string> = new Set(),
): CompoundChildOutcome[] {
  const verifiedChildren = allRuns.filter((r) => r.parent_run_id === parentRunId);
  if (verifiedChildren.length > 0) {
    return collectCompoundChildOutcomes(childSpecs, verifiedChildren, forcedKillIds, preStoppedIds);
  }

  // Parse actual sequential step execution from the parent compound run's output.
  const lines = parentRun.output ?? [];
  const startedStepIndices = new Set<number>();
  let lastStartedStepIdx = -1;
  let sawForcedKill = forcedKillIds.has(parentRunId) || parentRun.exit_code === -9 || parentRun.exit_code === 137;

  for (const raw of lines) {
    const line = raw.trim();
    if (line === '[Killed by user]') {
      sawForcedKill = true;
      continue;
    }
    const m = COMPOUND_STEP_HEADER_RE.exec(line);
    if (m) {
      const idx = Number(m[1]) - 1;
      if (Number.isInteger(idx) && idx >= 0 && idx < childSpecs.length) {
        startedStepIndices.add(idx);
        lastStartedStepIdx = idx;
      }
    }
  }

  // Single-step compound runs do not emit `── [1/...] ──` headers in `runner.rs`.
  if (childSpecs.length === 1 && startedStepIndices.size === 0) {
    startedStepIndices.add(0);
    lastStartedStepIdx = 0;
  }

  return childSpecs.map((spec, idx) => {
    if (!startedStepIndices.has(idx)) {
      return {
        configId: spec.configId,
        configName: spec.configName,
        pid: null,
        pgid: null,
        status: 'already_exited',
        exitCode: null,
        elapsedMs: 0,
      };
    }
    if (idx < lastStartedStepIdx) {
      return {
        configId: spec.configId,
        configName: spec.configName,
        pid: null,
        pgid: null,
        status: 'already_exited',
        exitCode: 0,
        elapsedMs: 0,
      };
    }
    let status: CompoundChildStatus;
    if (parentRun.status === 'running') {
      status = 'still_running';
    } else if (sawForcedKill) {
      status = 'force_killed';
    } else if (parentRun.status === 'stopped') {
      status = 'terminated_gracefully';
    } else {
      status = 'already_exited';
    }
    return {
      configId: spec.configId,
      configName: spec.configName,
      pid: null,
      pgid: null,
      status,
      exitCode: parentRun.exit_code ?? null,
      elapsedMs: parentRun.duration_ms ?? 0,
    };
  });
}

/** Collect child outcomes for a compound run from tracked run states & stop results (OT-17.18). */
export function collectCompoundChildOutcomes(
  childSpecs: readonly { configId: string; configName: string }[],
  runs: readonly {
    id: string;
    config_id?: string | null;
    parent_run_id?: string | null;
    title: string;
    status: string;
    exit_code?: number | null;
    duration_ms?: number | null;
    stopping?: boolean;
    pid?: number | null;
    pgid?: number | null;
  }[],
  forcedKillIds: ReadonlySet<string> = new Set(),
  preStoppedIds: ReadonlySet<string> = new Set(),
  parentRunId?: string,
): CompoundChildOutcome[] {
  const pool = parentRunId ? runs.filter((r) => r.parent_run_id === parentRunId) : runs;
  return childSpecs.map((spec) => {
    const match = pool.find(
      (r) => r.config_id === spec.configId || r.id === spec.configId || r.title === spec.configName,
    );
    if (!match) {
      return {
        configId: spec.configId,
        configName: spec.configName,
        pid: null,
        pgid: null,
        status: 'already_exited',
        exitCode: null,
        elapsedMs: 0,
      };
    }
    let status: CompoundChildStatus;
    if (match.status === 'running') {
      status = 'still_running';
    } else if (preStoppedIds.has(match.id) || preStoppedIds.has(spec.configId)) {
      status = 'already_exited';
    } else if (forcedKillIds.has(match.id) || forcedKillIds.has(spec.configId) || match.exit_code === -9 || match.exit_code === 137) {
      status = 'force_killed';
    } else {
      status = 'terminated_gracefully';
    }
    return {
      configId: spec.configId,
      configName: spec.configName,
      pid: match.pid ?? null,
      pgid: match.pgid ?? null,
      status,
      exitCode: match.exit_code ?? null,
      elapsedMs: match.duration_ms ?? 0,
    };
  });
}

/** Freeze an immutable `RunConfigLike` snapshot at launch time so later edits to a saved
 *  configuration never alter restart parameters or benchmark toolchain labels (OT-17.07, OT-17.19). */
export function snapshotRunConfigAtLaunch(
  cfg: Partial<RunConfigLike> | null | undefined,
  fallback: { id: string; name: string; runner: string; cwd?: string | null },
): RunConfigLike {
  return {
    id: cfg?.id ?? fallback.id,
    name: cfg?.name ?? fallback.name,
    runner: cfg?.runner ?? fallback.runner,
    command: cfg?.command ?? null,
    args: [...(cfg?.args ?? [])],
    build_flags: [...(cfg?.build_flags ?? [])],
    cwd: cfg?.cwd ?? fallback.cwd ?? null,
    env_overrides: { ...(cfg?.env_overrides ?? {}) },
    env_file: cfg?.env_file ?? null,
    inherit_shell_env: cfg?.inherit_shell_env ?? true,
    sdk_path: cfg?.sdk_path ?? null,
    toolchain_id: cfg?.toolchain_id ?? null,
    target_path: cfg?.target_path ?? null,
    test_filter: cfg?.test_filter ?? null,
    compound_configs: [...(cfg?.compound_configs ?? [])],
  };
}

/** Resolve an immutable toolchain identity label for a run at launch time (OT-17.19). */
export function resolveToolchainIdentityAtLaunch(
  cfg: { toolchain_id?: string | null; sdk_path?: string | null; runner?: string | null } | null | undefined,
  runner: string | null | undefined,
  toolchains?: readonly { ecosystem: string; installed?: readonly { version?: string | null; path?: string | null; active?: boolean }[] }[] | null,
): string {
  const explicitTc = cfg?.toolchain_id?.trim();
  if (explicitTc) return explicitTc;
  const safeRunner = runner ?? '';
  const eco = safeRunner.startsWith('go')
    ? 'go'
    : safeRunner.startsWith('cargo')
      ? 'rust'
      : safeRunner.startsWith('py')
        ? 'python'
        : 'node';
  const installed = (toolchains ?? []).find((t) => t.ecosystem === eco)?.installed ?? [];
  const explicitSdk = cfg?.sdk_path?.trim();
  if (explicitSdk) {
    const hit = installed.find((s) => s.path === explicitSdk);
    return hit?.version ? `${eco}:${hit.version}` : explicitSdk;
  }
  const active = installed.find((s) => s.active) ?? installed[0];
  return active?.version ? `${eco}:${active.version}` : safeRunner;
}
