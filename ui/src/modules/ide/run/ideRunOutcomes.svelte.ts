// State and actions belong to the mounted Run panel, including while its outcomes card is hidden.
import { untrack } from 'svelte';
import { api } from '../../../lib/api/client';
import type { IdeTestSession } from '../../../lib/api/types';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ide, type IdeRunState, type IdeTestResult } from '../ideStore.svelte';
import {
  buildFailingScratchInputForRun,
  collectCompoundStepOutcomesForParent,
  parseBenchmarkSamplesFromOutput,
  resolveToolchainIdentityAtLaunch,
  selectRunsToStopForCompound,
  snapshotRunConfigAtLaunch,
  type BenchmarkSamplesInput,
  type CompoundChildOutcome,
  type FailingScratchRunInput,
  type RunConfigLike,
} from '../ideRunDebugEnv';

interface RunInputs {
  readonly shownRun: IdeRunState | null;
  readonly shownRunCwd: string | null;
  readonly allRuns: IdeRunState[];
  readonly historySession: IdeTestSession | null;
  readonly tests: IdeTestResult[];
  readonly stoppingRun: boolean;
}

export function createRunOutcomes(input: RunInputs) {
  const shownRun = $derived(input.shownRun);
  const shownRunCwd = $derived(input.shownRunCwd);
  const allRuns = $derived(input.allRuns);
  const historySession = $derived(input.historySession);
  const tests = $derived(input.tests);
  /** Snapshot of open tab contents when a run was observed so post-run edits trigger OT-17.07. */
  let runTabBaselines = $state<Record<string, Record<string, string>>>({});
  /** Immutable fallback snapshots by run ID for runs observed without a launch memo (OT-17.07, OT-17.19). */
  let fallbackConfigByRunId = $state<Record<string, RunConfigLike>>({});
  let fallbackToolchainByRunId = $state<Record<string, string>>({});
  /** Track force-killed and already-stopped run IDs for compound stop reporting (OT-17.18). */
  let forcedKillRunIds = $state<Record<string, boolean>>({});
  let preStoppedRunIds = $state<Record<string, boolean>>({});

  // Record tab and launch-config baselines on first observation of a run ID.
  $effect(() => {
    const run = shownRun;
    if (!run) return;
    untrack(() => {
      if (!runTabBaselines[run.id]) {
        const snap: Record<string, string> = {};
        for (const tab of ide.tabs) snap[tab.path] = tab.content;
        runTabBaselines = { ...runTabBaselines, [run.id]: snap };
      }
      const memo = ide.envState.runLaunchById[run.id];
      if (!memo?.snapshotConfig && !fallbackConfigByRunId[run.id]) {
        const saved = memo?.configId ? ide.runConfigs.find((c) => c.id === memo.configId) : null;
        const frozen = snapshotRunConfigAtLaunch(saved ?? memo?.adhoc ?? null, {
          id: run.id,
          name: run.title,
          runner: run.runner,
          cwd: shownRunCwd,
        });
        fallbackConfigByRunId = { ...fallbackConfigByRunId, [run.id]: frozen };
      }
      if (!memo?.toolchainVersion && !fallbackToolchainByRunId[run.id]) {
        const saved = memo?.configId ? ide.runConfigs.find((c) => c.id === memo.configId) : null;
        const label = resolveToolchainIdentityAtLaunch(saved ?? memo?.adhoc ?? null, run.runner, ide.toolchains);
        fallbackToolchainByRunId = { ...fallbackToolchainByRunId, [run.id]: label };
      }
    });
  });

  // OT-17.07: always resolve the immutable launch parameters frozen by run ID, never live edited config.
  const activeRunConfigLike = $derived.by((): RunConfigLike => {
    const run = shownRun;
    const memo = run ? ide.envState.runLaunchById[run.id] : null;
    if (memo?.snapshotConfig) return memo.snapshotConfig;
    if (run && fallbackConfigByRunId[run.id]) return fallbackConfigByRunId[run.id];
    const saved = memo?.configId ? ide.runConfigs.find((c) => c.id === memo.configId) : null;
    return snapshotRunConfigAtLaunch(saved ?? memo?.adhoc ?? null, {
      id: run?.id ?? 'run',
      name: run?.title ?? 'Run',
      runner: run?.runner ?? 'custom',
      cwd: shownRunCwd,
    });
  });

  // OT-17.07: collect files edited since the shown run started.
  const changedFilesSinceRun = $derived.by((): string[] => {
    const run = shownRun;
    if (!run || run.status === 'running') return [];
    const baseline = runTabBaselines[run.id] ?? {};
    const out: string[] = [];
    for (const tab of ide.tabs) {
      if (tab.dirty || (Object.prototype.hasOwnProperty.call(baseline, tab.path) && baseline[tab.path] !== tab.content)) {
        out.push(ide.relativePath(tab.path));
      }
    }
    return out;
  });

  // OT-17.18: report actual step/child outcomes strictly scoped to `shownRun.id`, never matching independent runs by configId.
  const compoundChildren = $derived.by((): CompoundChildOutcome[] => {
    const run = shownRun;
    if (!run || run.status === 'running') return [];
    const memo = ide.envState.runLaunchById[run.id];
    const ids = activeRunConfigLike.compound_configs ?? [];
    const childSpecs =
      memo?.compoundStepSpecs && memo.compoundStepSpecs.length > 0
        ? memo.compoundStepSpecs
        : ids.map((cid) => {
            const cfg = ide.runConfigs.find((c) => c.id === cid);
            return { configId: cid, configName: cfg?.name ?? cid };
          });
    if (childSpecs.length === 0) return [];
    return collectCompoundStepOutcomesForParent(
      run.id,
      childSpecs,
      run,
      allRuns.map((r) => ({
        id: r.id,
        config_id: ide.envState.runLaunchById[r.id]?.configId ?? null,
        parent_run_id: ide.envState.runLaunchById[r.id]?.parentRunId ?? null,
        title: r.title,
        status: r.status,
        exit_code: r.exit_code ?? null,
        duration_ms: r.duration_ms ?? null,
        stopping: r.stopping,
      })),
      new Set(Object.keys(forcedKillRunIds).filter((k) => forcedKillRunIds[k])),
      new Set(Object.keys(preStoppedRunIds).filter((k) => preStoppedRunIds[k])),
    );
  });

  // OT-17.19: always use the toolchain identity persisted with each run ID.
  function toolchainLabelForRun(r: IdeRunState): string {
    const memo = ide.envState.runLaunchById[r.id];
    if (memo?.toolchainVersion) return memo.toolchainVersion;
    if (fallbackToolchainByRunId[r.id]) return fallbackToolchainByRunId[r.id];
    const cfg = memo?.snapshotConfig ?? memo?.adhoc ?? (memo?.configId ? ide.runConfigs.find((c) => c.id === memo.configId) : null);
    return resolveToolchainIdentityAtLaunch(cfg, r.runner, ide.toolchains);
  }

  // OT-17.19: gather benchmark samples across runs carrying their original persisted toolchain identities.
  const benchmarkComparisonSets = $derived.by((): { baseline: BenchmarkSamplesInput[]; candidate: BenchmarkSamplesInput[] } => {
    const parsedRuns: Array<{ runId: string; toolchain: string; samples: BenchmarkSamplesInput[] }> = [];
    for (const r of allRuns) {
      const tc = toolchainLabelForRun(r);
      const samples = parseBenchmarkSamplesFromOutput(r.output ?? [], {
        configId: ide.envState.runLaunchById[r.id]?.configId ?? r.id,
        toolchainVersion: tc,
      });
      if (samples.length > 0) parsedRuns.push({ runId: r.id, toolchain: tc, samples });
    }
    if (parsedRuns.length < 2) return { baseline: [], candidate: [] };
    const candidate = parsedRuns[0];
    const baseline = parsedRuns.find((p, i) => i > 0 && p.toolchain !== candidate.toolchain) ?? parsedRuns[1];
    return { baseline: baseline.samples, candidate: candidate.samples };
  });

  // OT-17.24: export strictly from the executed source captured for `run.id`, never live edited tabs or activeTab.
  const failingScratchInput = $derived.by((): FailingScratchRunInput | null => {
    const run = shownRun;
    if (!run) return null;
    const memo = ide.envState.runLaunchById[run.id] ?? null;
    return buildFailingScratchInputForRun({
      run,
      hasHistorySession: Boolean(historySession),
      testCount: tests.length,
      memo,
      runConfig: activeRunConfigLike,
      baselineTabSnapshot: runTabBaselines[run.id] ?? null,
    });
  });

  const hasOutcomesContent = $derived(
    !historySession &&
      Boolean(
        changedFilesSinceRun.length > 0 ||
          tests.length > 0 ||
          compoundChildren.length > 0 ||
          (benchmarkComparisonSets.baseline.length > 0 && benchmarkComparisonSets.candidate.length > 0) ||
          failingScratchInput !== null,
      ),
  );

  function launchRunFromConfigLike(nextConfig: RunConfigLike): void {
    if (!ide.hasTarget || ide.collabIsGuest) return;
    void ide.startRun({
      adhoc: {
        name: nextConfig.name,
        runner: nextConfig.runner,
        command: nextConfig.command ?? undefined,
        args: nextConfig.args ?? [],
        build_flags: nextConfig.build_flags ?? [],
        cwd: nextConfig.cwd ?? undefined,
        env_overrides: nextConfig.env_overrides ?? {},
        env_file: nextConfig.env_file ?? undefined,
        inherit_shell_env: nextConfig.inherit_shell_env ?? true,
        sdk_path: nextConfig.sdk_path ?? undefined,
        toolchain_id: nextConfig.toolchain_id ?? undefined,
        target_path: nextConfig.target_path ?? undefined,
        test_filter: nextConfig.test_filter ?? undefined,
      },
    });
  }

  async function exportScratchFixture(relPath: string, testSource: string, manifestJson: string): Promise<void> {
    if (!ide.hasTarget) return;
    const fullTestPath = ide.resolvePath(relPath);
    const fullManifestPath = ide.resolvePath(`${relPath}.manifest.json`);
    try {
      await api.put('/ide/fs/file', { target: ide.targetPayload, path: fullTestPath, content: testSource });
      await api.put('/ide/fs/file', { target: ide.targetPayload, path: fullManifestPath, content: manifestJson });
      toasts.success(`Saved isolated fixture ${relPath}`);
      void ide.openFile(fullTestPath, { preview: false });
    } catch (e) {
      toastError('Couldn’t save scratch fixture', e);
    }
  }

  // OT-17.18: stop ONLY the selected parent run and verified child runs whose `parentRunId === runId`.
  // Independent runs with the same member `configId` are NEVER stopped.
  async function stopShownRun(): Promise<void> {
    if (!shownRun) return;
    const runId = shownRun.id;
    const force = input.stoppingRun;
    if (force) forcedKillRunIds = { ...forcedKillRunIds, [runId]: true };
    const { verifiedChildRunIdsToStop, alreadyStoppedChildRunIds } = selectRunsToStopForCompound(
      runId,
      allRuns,
      ide.envState.runLaunchById,
    );
    if (verifiedChildRunIdsToStop.length > 0 || alreadyStoppedChildRunIds.length > 0) {
      const nextPre = { ...preStoppedRunIds };
      const nextForced = { ...forcedKillRunIds };
      for (const id of alreadyStoppedChildRunIds) nextPre[id] = true;
      for (const id of verifiedChildRunIdsToStop) {
        if (force) nextForced[id] = true;
        void ide.stopRun(id, force);
      }
      preStoppedRunIds = nextPre;
      forcedKillRunIds = nextForced;
    }
    await ide.stopRun(runId, force);
  }

  return {
    get activeRunConfigLike() { return activeRunConfigLike; },
    get changedFilesSinceRun() { return changedFilesSinceRun; },
    get compoundChildren() { return compoundChildren; },
    get benchmarkComparisonSets() { return benchmarkComparisonSets; },
    get failingScratchInput() { return failingScratchInput; },
    get hasOutcomesContent() { return hasOutcomesContent; },
    launchRunFromConfigLike,
    exportScratchFixture,
    stopShownRun,
  };
}
