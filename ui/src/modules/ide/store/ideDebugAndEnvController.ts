// Toolchains, Shell Environment, Project Environments, Run Configurations,
// and DAP Debugger helpers for `IdeStore`.

import { api } from '../../../lib/api/client';
import { confirmer } from '../../../lib/confirm.svelte';
import { idePreferences } from '../../../lib/idePreferences.svelte';
import type { Poller } from '../../../lib/poll';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { getIdeMobileRunTarget } from '../devices/ideDeviceRunTarget';
import {
  collectPortOccupantsFromSessions,
  detectStalePortBeforeLaunch,
  explainRemoteLocalRunnerIncompatibility,
  extractDebugPortFromArgs,
  isExplicitDebugAttachIntent,
  resolveToolchainIdentityAtLaunch,
  snapshotRunConfigAtLaunch,
  type PortOccupant,
} from '../ideRunDebugEnv.ts';
import { ideCollabNotices } from './ideCollabNotices.svelte';
import { hotSwapRun } from '../debug/ideHotSwapState.svelte';
import { debugActionVerb, debugStartErrorFrom, guardDebugRelaunch, ideDebugLaunch, markDebugLaunchedHere } from './ideDebugLaunch.svelte';
import {
  CURRENT_FILE_CONFIG_ID, loadLaunchMemory, planLaunch, saveLaunchMemory, type LaunchPlan,
} from './ideLaunchTarget';
import {
  applyWatchRetentionOnRestart,
  attachDebugSessionStream,
  debugRevealTarget,
  normalizeIncomingDebugSnapshot,
  refreshWatchValues,
  resetForNewDebugSession,
  syncSnapshotBreakpointsToStore,
  syncStopVariables,
} from './ideDebugSnapshotSync';
import {
  mergeGoBuildTagsIntoFlags,
  resolveConfigDebugHints,
  resolveRepoGoBuildTags,
  resolveRepoRootForPath,
} from './ideRepoTestAndBuildTags';
export {
  applyWatchRetentionOnRestart,
  attachDebugSessionStream,
  debugRevealTarget,
  normalizeIncomingDebugSnapshot,
  refreshWatchValues,
  resetForNewDebugSession,
  syncSnapshotBreakpointsToStore,
  syncStopVariables,
};
import { liveDebugTwin } from '../debug/ideDebugSessions';
import { toolOutdatedNotice, updateDelveAndRetry } from './ideToolchainJobs';
import { followIdeRun } from './ideRunFollow';
import { fetchEnvironments } from './ideEnvironmentController';
export { followIdeRun };
export {
  fetchEnvironments, fetchShellEnv, fetchToolchains, mergeRunConfigs, persistEnvironment,
  registerLocalToolchain, startJobsPoller,
} from './ideEnvironmentController';
export { createProjectPythonVenv, installToolchainJob, toolOutdatedNotice } from './ideToolchainJobs';
import {
  collabGuestPost, defaultRunnerForLanguage, GUTTER_TARGET_ID, IdeCollabHttpError, ideTargetKey, streamIdeSse, type IdeBottomTab,
  type IdeBreakpoint, type IdeCollabRoom, type IdeDebugSessionSnapshot, type IdeDetectedSdk,
  type IdeGutterItem, type IdeInstallJob,
  type IdeMlAcceleratorInfo, type IdeOpenTab, type IdeProjectEnvironment, type IdeProjectRoot, type IdePythonVenv,
  type IdeReplEntry, type IdeRunConfig, type IdeRunState, type IdeShellEnvResp,
  type IdeTargetSpec, type IdeToolchainEcosystem, type IdeVariable, type IdeWatch,
} from './ideTypes';

export interface DebugAndEnvHost {
  target: IdeTargetSpec;
  readonly targetPayload: IdeTargetSpec;
  readonly projectRoots: IdeProjectRoot[];
  targetOs: string;
  targetArch: string;
  activePath: string | null;
  readonly activeTab: IdeOpenTab | null;
  readonly tabs?: readonly IdeOpenTab[];
  toolchains: IdeToolchainEcosystem[];
  detectedSdks: IdeDetectedSdk[];
  toolchainsLoading: boolean;
  toolchainsError: string | null;
  installJobs: IdeInstallJob[];
  projectEnv: IdeProjectEnvironment | null;
  effectiveEnv: Record<string, string>;
  shellEnv: IdeShellEnvResp | null;
  shellEnvLoading: boolean;
  shellEnvAttempted?: boolean;
  shellEnvError?: string | null;
  keepTestcontainersAlive?: boolean;
  pythonVenvs: IdePythonVenv[];
  accelerators: IdeMlAcceleratorInfo[];
  dotenvFiles: string[];
  runConfigs: IdeRunConfig[];
  detectedConfigs: IdeRunConfig[];
  selectedConfigId: string | null;
  readonly envState: { gutterTarget: IdeGutterItem | null; envFullLoaded?: boolean };
  envLoading: boolean;
  envError: string | null;
  activeRun: IdeRunState | null;
  runsHistory: IdeRunState[];
  readonly allBreakpoints: IdeBreakpoint[];
  readonly effectiveBreakpoints: IdeBreakpoint[];
  breakOnExceptions: boolean;
  activeDebug: IdeDebugSessionSnapshot | null;
  readonly debugSessions: IdeDebugSessionSnapshot[]; // every session of the window; `activeDebug` is the shown one
  expandedVariables: Record<number, IdeVariable[]>;
  watches: IdeWatch[];
  replEntries: IdeReplEntry[];
  debugLoading: boolean;
  debugStreamActive?: boolean;
  lastDebugLaunch?: {
    configId?: string;
    language?: string;
    launch?: {
      program: string;
      args?: string[];
      build_flags?: string[];
      cwd?: string;
      test_name?: string;
      attach_port?: number;
      env?: Record<string, string>;
      env_file?: string | null;
      inherit_shell_env?: boolean;
      sdk_path?: string | null;
    };
  } | null;
  recordRunLaunch?(runId: string, memo: import('./ideStateSlices.svelte').IdeRunLaunchMemo): void;
  activeMavenProfiles: string[];
  activeSpringProfiles: string[];
  buildSkipTests: boolean;
  buildOffline: boolean;
  collabIsGuest: boolean;
  collabRoom: IdeCollabRoom | null;
  collabPeerId: string | null;
  collabPeerSecret: string | null;
  collabGuestToken: string | null;
  targetQuery(extra?: Record<string, string | boolean | null | undefined>): string;
  openBottomTab(tab: IdeBottomTab): void;
  openFile(path: string, opts?: { line?: number; col?: number; preview?: boolean }): Promise<void>;
  syncAdditionalRootsFromEnv?(roots: string[]): void;
}

export function languageFromRunner(runner: string | undefined, fallback: string): string {
  if (!runner) return fallback;
  if (runner.startsWith('go_')) return 'go';
  if (runner.startsWith('cargo_')) return 'rust';
  if (runner.startsWith('zig_')) return 'zig';
  if (runner === 'cmake' || runner === 'ctest' || runner === 'cpp_run' || runner === 'make' || runner === 'meson' || runner === 'unreal') return 'cpp';
  if (runner.startsWith('dotnet_') || runner === 'unity_attach') return 'csharp';
  if (runner.startsWith('java_') || runner === 'maven' || runner === 'gradle') return 'java';
  if (runner === 'pytest' || runner === 'python') return 'python';
  if (runner === 'node' || runner === 'npm' || runner === 'vitest' || runner === 'playwright' || runner === 'karma') return 'javascript';
  if (runner === 'shell') return 'shell';
  return fallback;
}

export async function upsertRunConfig(host: DebugAndEnvHost, cfg: Partial<IdeRunConfig> & { name: string; runner: string }): Promise<IdeRunConfig | null> {
  const target = host.target;
  try {
    const cleanId = cfg.id && !cfg.id.startsWith('auto:') ? cfg.id : undefined;
    const existing = cleanId ? host.runConfigs.find((c) => c.id === cleanId) : undefined;
    const resp = await api.post<{ config?: IdeRunConfig } & Partial<IdeRunConfig>>('/ide/run-configs', {
      target: host.targetPayload,
      id: cleanId,
      name: cfg.name,
      runner: cfg.runner,
      command: cfg.command ?? null,
      args: cfg.args ?? [],
      build_flags: cfg.build_flags ?? [],
      cwd: cfg.cwd ?? null,
      env_overrides: cfg.env_overrides ?? {},
      env_file: cfg.env_file ?? null,
      inherit_shell_env: cfg.inherit_shell_env ?? true,
      sdk_path: cfg.sdk_path ?? null,
      toolchain_id: cfg.toolchain_id ?? null,
      compound_configs: cfg.compound_configs ?? [],
      auto_detected: false,
      before_launch: cfg.before_launch ?? null,
      target_path: cfg.target_path ?? null,
      test_filter: cfg.test_filter ?? null,
      maven_profiles: cfg.maven_profiles ?? existing?.maven_profiles ?? [],
      spring_profiles: cfg.spring_profiles ?? existing?.spring_profiles ?? [],
      skip_tests: cfg.skip_tests ?? existing?.skip_tests ?? false,
      offline: cfg.offline ?? existing?.offline ?? false,
      coverage: cfg.coverage ?? existing?.coverage ?? false,
    });
    if (target !== host.target) return null;
    const saved = (resp.config ?? resp) as IdeRunConfig;
    if (saved?.id) saveLaunchMemory(host.target, { selected: saved.id });
    await fetchEnvironments(host);
    if (target !== host.target) return null;
    if (saved?.id) host.selectedConfigId = saved.id;
    return saved;
  } catch (e) { toastError('Couldn’t save run configuration', e); return null; }
}

function resolveModuleSdkOverride(host: DebugAndEnvHost, candidatePath?: string | null): string | null {
  if (!candidatePath) return null;
  const prefsMap = idePreferences.current.moduleSdkMap ?? {};
  const envMap = host.projectEnv?.module_sdks;
  const map = envMap && Object.keys(envMap).length > 0 ? { ...prefsMap, ...envMap } : prefsMap;
  let bestLen = 0;
  let bestSdk: string | null = null;
  for (const [modRoot, sdkPath] of Object.entries(map)) {
    if (sdkPath && (candidatePath === modRoot || candidatePath.startsWith(`${modRoot}/`)) && modRoot.length > bestLen) {
      bestLen = modRoot.length;
      bestSdk = sdkPath;
    }
  }
  return bestSdk;
}

export async function launchIdeRun(
  host: DebugAndEnvHost,
  // `rerunFailedOf`: run only the tests that run failed.
  opts: { configId?: string; adhoc?: Partial<IdeRunConfig>; keepTestcontainers?: boolean; coverage?: boolean; confirmProdTargets?: boolean; rerunFailedOf?: string; stayOnTab?: boolean },
  prevPoller: Poller | null,
  prevSseCtl: AbortController | null = null,
): Promise<{ poller: Poller | null; sseCtl: AbortController | null }> {
  if (!host.target.root) return { poller: prevPoller, sseCtl: prevSseCtl };
  const key = ideTargetKey(host.target);
  const stale = (): boolean => ideTargetKey(host.target) !== key;
  const gutterItem = opts.adhoc || opts.configId ? null : selectedGutterTarget(host);
  if (gutterItem) launchGutterAction(host, gutterItem, 'run', (adhoc) => { opts = { ...opts, adhoc }; }, () => {});
  const plan = toolbarLaunchPlan(host, opts);
  if (plan?.kind === 'none') {
    toasts.info('Nothing to run', plan.reason);
    return { poller: prevPoller, sseCtl: prevSseCtl };
  }
  const keepTc = Boolean(opts.keepTestcontainers || host.keepTestcontainersAlive);
  const wantCoverage = Boolean(opts.coverage || opts.adhoc?.coverage);
  const rawId = opts.configId ?? (plan?.kind === 'config' ? plan.configId : undefined);
  const selectedCfg = rawId ? host.runConfigs.find((c) => c.id === rawId) : undefined;
  const isClientAuto = Boolean(rawId?.startsWith('auto:') || selectedCfg?.auto_detected);
  const cfgId = isClientAuto || keepTc || wantCoverage ? undefined : rawId;
  const rawAdhoc = opts.adhoc ?? ((isClientAuto || keepTc || wantCoverage) && selectedCfg ? selectedCfg : (!cfgId && host.activeTab ? {
    id: 'adhoc', name: `Run ${host.activeTab.name}`, runner: defaultRunnerForLanguage(host.activeTab.language),
    args: [], env_overrides: {}, inherit_shell_env: host.projectEnv?.inherit_shell_env ?? true, target_path: host.activeTab.path,
  } : undefined));
  const candidatePath = rawAdhoc?.target_path || rawAdhoc?.cwd || selectedCfg?.cwd || host.activePath;
  const modSdk = resolveModuleSdkOverride(host, candidatePath);
  const effectiveRunner = rawAdhoc?.runner ?? selectedCfg?.runner ?? '';
  const repoInfo = resolveRepoRootForPath(host.target.root, host.projectRoots, candidatePath);
  const openSourceForGo =
    effectiveRunner.startsWith('go_') && host.activeTab && (rawAdhoc?.target_path === host.activeTab.path || (!rawAdhoc?.target_path && !selectedCfg))
      ? host.activeTab.content
      : null;
  const goTags = effectiveRunner.startsWith('go_')
    ? resolveRepoGoBuildTags(host.projectEnv, host.target.root, repoInfo.path, openSourceForGo)
    : [];
  const springEnv: Record<string, string> = host.activeSpringProfiles.length > 0
    ? { SPRING_PROFILES_ACTIVE: host.activeSpringProfiles.join(',') }
    : {};
  const tcEnv: Record<string, string> = keepTc ? { TESTCONTAINERS_RYUK_DISABLED: 'true' } : {};
  const adhoc = rawAdhoc
    ? {
        ...rawAdhoc,
        build_flags: goTags.length > 0 ? mergeGoBuildTagsIntoFlags(rawAdhoc.build_flags, goTags) : rawAdhoc.build_flags,
        coverage: wantCoverage || rawAdhoc.coverage,
        sdk_path: rawAdhoc.sdk_path ?? modSdk ?? null,
        env_overrides: { ...springEnv, ...tcEnv, ...(rawAdhoc.env_overrides ?? {}) },
      }
    : undefined;
  // OT-17.25: explain why a remote SSH target cannot run a local-only runner or local SDK before launching.
  const cfgForCheck = adhoc ?? selectedCfg;
  if (cfgForCheck && host.target.kind === 'ssh') {
    const compat = explainRemoteLocalRunnerIncompatibility(host.target, {
      id: cfgForCheck.id ?? 'adhoc',
      name: cfgForCheck.name ?? effectiveRunner,
      runner: cfgForCheck.runner ?? effectiveRunner,
      sdk_path: cfgForCheck.sdk_path ?? null,
    });
    if (compat.incompatible) {
      const altText = compat.alternatives.length > 0 ? ` Alternatives: ${compat.alternatives.join(' ')}` : '';
      toasts.warn(compat.headline, `${compat.explanation}${altText}`);
      return { poller: prevPoller, sseCtl: prevSseCtl };
    }
  }
  try {
    if (!opts.stayOnTab) host.openBottomTab('run');
    const resp = await api.post<{ run: IdeRunState }>('/ide/runs', {
      target: host.targetPayload,
      project_folders: host.projectRoots.map((r) => r.path),
      config_id: cfgId,
      adhoc,
      maven_profiles: host.activeMavenProfiles,
      spring_profiles: host.activeSpringProfiles,
      skip_tests: host.buildSkipTests,
      offline: host.buildOffline,
      coverage: wantCoverage || undefined,
      rerun_failed_of: opts.rerunFailedOf,
      ...getIdeMobileRunTarget(),
      ...(opts.confirmProdTargets ? { confirm_prod_targets: true } : {}),
    });
    if (stale()) { prevPoller?.stop(); prevSseCtl?.abort(); return { poller: null, sseCtl: null }; }
    rememberLaunchedConfig(host, rawId);
    const launchCwd = selectedCfg?.cwd || rawAdhoc?.cwd || repoInfo.path || host.target.root;
    const effectiveCfgForSnap = adhoc ?? selectedCfg ?? null;
    const snapshotConfig = snapshotRunConfigAtLaunch(effectiveCfgForSnap, {
      id: selectedCfg?.id ?? adhoc?.id ?? resp.run.id,
      name: selectedCfg?.name ?? adhoc?.name ?? resp.run.title,
      runner: selectedCfg?.runner ?? adhoc?.runner ?? resp.run.runner,
      cwd: launchCwd,
    });
    const toolchainVersion = resolveToolchainIdentityAtLaunch(
      snapshotConfig,
      snapshotConfig.runner,
      host.toolchains ?? [],
    );
    const targetPathForSource = snapshotConfig.target_path || '';
    const sourceTab = targetPathForSource
      ? (host.tabs?.find((t) => t.path === targetPathForSource || t.path.endsWith(`/${targetPathForSource}`)) ??
          (host.activeTab && (host.activeTab.path === targetPathForSource || host.activeTab.path.endsWith(`/${targetPathForSource}`))
            ? host.activeTab
            : null))
      : null;
    const executedSource = sourceTab
      ? {
          path: sourceTab.path,
          name: sourceTab.name,
          language: sourceTab.language,
          content: sourceTab.content,
        }
      : null;
    const compoundStepSpecs = (snapshotConfig.compound_configs ?? []).map((cid) => {
      const m = host.runConfigs.find((c) => c.id === cid);
      return { configId: cid, configName: m?.name ?? cid };
    });
    host.recordRunLaunch?.(resp.run.id, {
      configId: cfgId,
      adhoc,
      keepTestcontainers: keepTc,
      coverage: wantCoverage || undefined,
      cwd: launchCwd,
      snapshotConfig,
      toolchainVersion,
      executedSource,
      compoundStepSpecs: compoundStepSpecs.length > 0 ? compoundStepSpecs : undefined,
    });
    return followIdeRun(host, resp.run, stale, prevPoller, prevSseCtl);
  } catch (e) {
    if (stale()) { prevPoller?.stop(); prevSseCtl?.abort(); return { poller: null, sseCtl: null }; }
    toastError('Couldn’t start run', e);
    return { poller: prevPoller, sseCtl: prevSseCtl };
  }
}

/** The selected toolbar target when it is the last gutter launch ("From the editor"). */
function selectedGutterTarget(host: DebugAndEnvHost): IdeGutterItem | null {
  return host.selectedConfigId === GUTTER_TARGET_ID ? host.envState.gutterTarget : null;
}

const TOOL_ARGV_RUNNERS = new Set([
  'go_run', 'go_test', 'go_build', 'cargo_run', 'cargo_test', 'zig_build', 'zig_run', 'zig_test', 'cmake', 'ctest', 'cpp_run', 'make', 'meson', 'unreal', 'dotnet_build', 'dotnet_run', 'dotnet_test', 'pytest', 'npm', 'vitest', 'maven', 'java_junit', 'gradle',
]);

import { resolveFrameworkDevDebugLaunch, runOnlyDebugRefusal } from './ideDebugLaunchHelpers';
export { resolveFrameworkDevDebugLaunch };

/** The toolbar/shortcut target when the caller named none (`null` = the caller did). */
function toolbarLaunchPlan(host: DebugAndEnvHost, opts: { configId?: string; adhoc?: unknown; launch?: unknown }): LaunchPlan | null {
  if (opts.configId || opts.adhoc || opts.launch) return null;
  return planLaunch(host.selectedConfigId, host.activeTab, loadLaunchMemory(host.target), host.runConfigs);
}

/** Remember the configuration the person launched: Run falls back to it when the
 *  active tab can't run (a README), instead of to an arbitrary config. */
function rememberLaunchedConfig(host: DebugAndEnvHost, id: string | undefined): void {
  if (id && id !== CURRENT_FILE_CONFIG_ID && host.runConfigs.some((c) => c.id === id)) saveLaunchMemory(host.target, { lastUsed: id });
}

export function launchGutterAction(
  host: DebugAndEnvHost,
  item: IdeGutterItem,
  mode: 'run' | 'debug' | 'run_keep_tc',
  onRun: (adhoc: Partial<IdeRunConfig>, keepTestcontainers?: boolean) => void,
  onDebug: (opts: { language: string; launch: { program: string; args: string[]; build_flags?: string[]; cwd: string; test_name?: string; test_line?: number; test_path?: string[] } }) => void,
): void {
  const spec = item.run_spec ?? {};
  const filePath = spec.target_path || spec.program || host.activePath || '';
  const lang = spec.language || item.language || host.activeTab?.language || 'go';
  const repoInfo = resolveRepoRootForPath(host.target.root, host.projectRoots, filePath || spec.cwd);
  const openDoc = host.activeTab && (!filePath || host.activeTab.path === filePath) ? host.activeTab.content : null;
  const goFlags = lang === 'go'
    ? mergeGoBuildTagsIntoFlags([], resolveRepoGoBuildTags(host.projectEnv, host.target.root, repoInfo.path, openDoc))
    : [];
  // The toolbar Run / Debug (and ⌃R / ⌃D) now repeat this test / main.
  host.envState.gutterTarget = item;
  host.selectedConfigId = GUTTER_TARGET_ID;
  if (mode === 'debug') {
    onDebug({
      language: lang,
      launch: {
        program: spec.debug_program || filePath,
        // `spec.args` is the Run command line (`cargo run`, a pytest node id…);
        // each debug adapter builds its own argv from program / test_name.
        args: [],
        ...(goFlags.length > 0 ? { build_flags: goFlags } : {}),
        cwd: spec.cwd || repoInfo.path || host.target.root,
        test_name: spec.debug_test_name || spec.test_name || spec.test_filter || (item.kind === 'test' ? item.label : undefined),
        // Playwright selects a test by its line; Kotest a container or test by its path of names.
        ...(spec.runner === 'playwright' ? { test_line: item.line } : {}), ...(spec.runner === 'kotest' ? { test_path: spec.test_path ?? [] } : {}),
      },
    });
    return;
  }
  const keepTc = mode === 'run_keep_tc';
  onRun(
    {
      id: `gutter-${item.line}`, name: item.label, runner: spec.runner || defaultRunnerForLanguage(item.language),
      command: spec.command ?? null, args: spec.args ?? [],
      ...(goFlags.length > 0 ? { build_flags: goFlags } : {}),
      cwd: spec.cwd ?? repoInfo.path ?? null,
      env_overrides: keepTc ? { TESTCONTAINERS_RYUK_DISABLED: 'true' } : {},
      inherit_shell_env: host.projectEnv?.inherit_shell_env ?? true,
      target_path: filePath || null, test_filter: spec.test_filter || spec.test_name || null, ...(spec.runner === 'kotest' ? { test_path: spec.test_path ?? [] } : {}),
    },
    keepTc,
  );
}

export async function launchDebugSession(
  host: DebugAndEnvHost,
  opts: {
    configId?: string;
    language?: string;
    confirmProdTargets?: boolean;
    launch?: { program: string; args?: string[]; build_flags?: string[]; cwd?: string; test_name?: string; test_line?: number; test_path?: string[]; attach_port?: number; attach_pid?: number; attach_process_name?: string; is_test?: boolean; core_file?: string; env?: Record<string, string>; env_file?: string | null; inherit_shell_env?: boolean; sdk_path?: string | null };
  },
  onSnapshot: (snap: IdeDebugSessionSnapshot, launched?: boolean) => void,
  retry?: () => Promise<void>,
): Promise<void> {
  if (!host.target.root) return;
  const key = ideTargetKey(host.target);
  const stale = (): boolean => ideTargetKey(host.target) !== key;
  const gutterItem = opts.launch || opts.configId ? null : selectedGutterTarget(host);
  if (gutterItem) launchGutterAction(host, gutterItem, 'debug', () => {}, (o) => { opts = { ...opts, ...o }; });
  ideDebugLaunch.startError = null;
  const plan = toolbarLaunchPlan(host, opts);
  if (plan?.kind === 'none') {
    host.openBottomTab('debug');
    ideDebugLaunch.startError = { message: plan.reason, kind: null, ecosystem: null };
    return;
  }
  const rawCfgId = opts.configId ?? (plan?.kind === 'config' ? plan.configId : undefined);
  const cfg = rawCfgId ? host.runConfigs.find((c) => c.id === rawCfgId) : undefined;
  const unrealSub = cfg?.runner === 'unreal' ? (cfg.args?.[0] ?? '').trim() : '';
  // Build-only and run-only (BUG-30, the daemon's own text) configurations, whatever tab is focused.
  const refusal = unrealSub === 'build' || unrealSub === 'gen-cdb' || unrealSub === 'build-plugin'
    ? `Unreal '${unrealSub}' run configuration is build-only; start Debug on the Unreal Editor launch configuration instead`
    : runOnlyDebugRefusal(cfg);
  if (refusal) {
    host.openBottomTab('debug');
    ideDebugLaunch.startError = { message: refusal, kind: null, ecosystem: null };
    return;
  }
  // OT-17.25: prevent launching a local-only runner or local macOS SDK on a remote SSH target.
  if (host.target.kind === 'ssh' && (cfg || opts.launch?.sdk_path)) {
    const compat = explainRemoteLocalRunnerIncompatibility(host.target, {
      id: cfg?.id ?? 'debug-launch',
      name: cfg?.name ?? opts.launch?.program ?? 'Debug launch',
      runner: cfg?.runner ?? opts.language ?? '',
      sdk_path: opts.launch?.sdk_path ?? cfg?.sdk_path ?? null,
    });
    if (compat.incompatible) {
      host.openBottomTab('debug');
      const alt = compat.alternatives.length > 0 ? ` ${compat.alternatives.join(' ')}` : '';
      ideDebugLaunch.startError = { message: `${compat.headline}: ${compat.explanation}${alt}`, kind: null, ecosystem: null };
      return;
    }
  }
  const fallbackLang = host.activeTab?.language || 'go';
  const language = opts.language || languageFromRunner(cfg?.runner, fallbackLang);
  // A configuration's target is relative to its own folder (`./cmd/orders` in an added
  // project folder), the way its Run resolves it; the daemon reads relative to the root.
  const rel = cfg?.target_path;
  const cfgProgram = rel && cfg?.cwd && !/^[/~]/.test(rel) ? `${cfg.cwd.replace(/\/+$/, '')}/${rel.replace(/^\.(?:\/|$)/, '')}`.replace(/\/+$/, '') : rel;
  const program = opts.launch?.program || cfgProgram || host.activePath || host.target.root;
  const persistedConfigId = cfg && !cfg.auto_detected && !cfg.id.startsWith('auto:') ? cfg.id : undefined;
  host.debugLoading = true;
  host.openBottomTab('debug');
  try {
    const modSdk = resolveModuleSdkOverride(host, program);
    const repoInfo = resolveRepoRootForPath(host.target.root, host.projectRoots, opts.launch?.cwd || program);
    const openDocForGo = language === 'go' && host.activeTab && host.activeTab.path === program ? host.activeTab.content : null;
    const goTags = language === 'go'
      ? resolveRepoGoBuildTags(host.projectEnv, host.target.root, repoInfo.path, openDocForGo)
      : [];
    const springEnv: Record<string, string> = host.activeSpringProfiles.length > 0
      ? { SPRING_PROFILES_ACTIVE: host.activeSpringProfiles.join(',') }
      : {};
    const tcEnv: Record<string, string> = host.keepTestcontainersAlive ? { TESTCONTAINERS_RYUK_DISABLED: 'true' } : {};
    const fwCliDebug = cfg ? resolveFrameworkDevDebugLaunch(cfg) : null;
    const { isTest, envHints } = resolveConfigDebugHints(cfg);
    const baseLaunch: NonNullable<typeof opts.launch> = opts.launch ?? {
      program: fwCliDebug?.program ?? program,
      // A tool runner's args are its own command line (`run ./cmd/x`, `test -v ./...`),
      // not the debuggee's argv; script and custom runners pass theirs through.
      // A config saved with its script as the first argument names it once.
      args: fwCliDebug
        ? fwCliDebug.args
        : (cfg && !TOOL_ARGV_RUNNERS.has(cfg.runner) ? cfg.args.filter((a, i) => i > 0 || a !== cfg.target_path) : []),
      build_flags: cfg?.build_flags ?? [],
      cwd: cfg?.cwd || repoInfo.path || host.target.root,
      test_name: cfg?.test_filter || undefined,
      is_test: isTest,
      env: { ...envHints, ...(cfg?.env_overrides ?? {}) },
      env_file: cfg?.env_file ?? null,
      inherit_shell_env: cfg?.inherit_shell_env ?? host.projectEnv?.inherit_shell_env ?? true,
      sdk_path: cfg?.sdk_path ?? modSdk ?? null,
    };
    const mergedBuildFlags = goTags.length > 0
      ? mergeGoBuildTagsIntoFlags(baseLaunch.build_flags, goTags)
      : baseLaunch.build_flags;
    const effectiveLaunch = {
      ...baseLaunch,
      ...(mergedBuildFlags && mergedBuildFlags.length > 0 ? { build_flags: mergedBuildFlags } : {}),
      sdk_path: baseLaunch.sdk_path ?? modSdk ?? null,
      env: { ...springEnv, ...tcEnv, ...(baseLaunch.env ?? {}) },
    };
    const twin = liveDebugTwin(host.debugSessions, persistedConfigId, effectiveLaunch); // others keep running; this one twice asks
    if (twin && !(await guardDebugRelaunch({ activeDebug: twin, collabIsGuest: host.collabIsGuest }, onSnapshot))) return;
    if (stale()) return;

    // OT-17.06: collect target port ownership before debug launch, distinguish intended attach
    // listeners, and let the user resolve stale port assignments before starting the adapter.
    let launchToSend = effectiveLaunch;
    const targetPort =
      launchToSend.attach_port ?? extractDebugPortFromArgs(launchToSend.args ?? []);
    if (targetPort != null) {
      let probedProcs: Array<{ pid: number; name: string; command?: string }> = [];
      if (host.target.kind === 'local') {
        try {
          const procResp = await api.bg.get<{ processes?: Array<{ pid: number; name: string; command?: string }> }>('/ide/debug/processes');
          probedProcs = procResp?.processes ?? [];
        } catch {
          /* best-effort process probe; session-derived occupants still apply */
        }
      }
      const occupants: PortOccupant[] = collectPortOccupantsFromSessions(
        host.debugSessions.filter((s) => s.id !== twin?.id),
        probedProcs,
      );
      const isAttach = isExplicitDebugAttachIntent(cfg, launchToSend);
      const diag = detectStalePortBeforeLaunch(
        persistedConfigId || cfg?.id || 'debug-launch',
        { attach_port: launchToSend.attach_port ?? null, args: launchToSend.args ?? [], mode: isAttach ? 'attach' : 'launch' },
        occupants,
      );
      if (diag?.blocksLaunch) {
        if (diag.suggestedFreePort != null) {
          const reassign = await confirmer.ask(
            `${diag.remediation}\n\nSwitch this launch to port ${diag.suggestedFreePort}?`,
            {
              title: `Port ${diag.port} is already occupied`,
              confirmLabel: `Use port ${diag.suggestedFreePort}`,
            },
          );
          if (!reassign) {
            ideDebugLaunch.startError = { message: diag.remediation, kind: null, ecosystem: null };
            return;
          }
          const nextPort = diag.suggestedFreePort;
          launchToSend = {
            ...launchToSend,
            ...(launchToSend.attach_port != null ? { attach_port: nextPort } : {}),
            ...(launchToSend.args?.length
              ? {
                  args: launchToSend.args.map((a) =>
                    a.replace(new RegExp(`(:|=)${diag.port}\\b`), `$1${nextPort}`),
                  ),
                }
              : {}),
          };
        } else {
          ideDebugLaunch.startError = { message: diag.remediation, kind: null, ecosystem: null };
          return;
        }
      }
    }
    if (stale()) return;

    const resp = await api.post<{ session: IdeDebugSessionSnapshot }>('/ide/debug/sessions', {
      target: host.targetPayload,
      project_folders: host.projectRoots.map((r) => r.path),
      language,
      config_id: persistedConfigId,
      launch: launchToSend,
      maven_profiles: host.activeMavenProfiles,
      spring_profiles: host.activeSpringProfiles,
      skip_tests: host.buildSkipTests,
      offline: host.buildOffline,
      breakpoints: host.effectiveBreakpoints,
      break_on_exceptions: Boolean(host.breakOnExceptions),
      ...(opts.confirmProdTargets ? { confirm_prod_targets: true } : {}),
    });
    markDebugLaunchedHere(resp.session.id);
    if (stale()) return;
    host.lastDebugLaunch = { configId: persistedConfigId, language, launch: launchToSend };
    rememberLaunchedConfig(host, rawCfgId);
    onSnapshot(resp.session, true);
  } catch (e) {
    if (stale()) return;
    // No session exists: the debugger panel shows this inline (with the
    // snapshot's own `error` once a session does exist), not as a toast.
    ideDebugLaunch.startError = debugStartErrorFrom(e);
    const outdated = toolOutdatedNotice(e);
    if (outdated && retry) {
      const run = () => updateDelveAndRetry(host, retry);
      toasts.push('warn', outdated.title, outdated.body, 20_000, { action: { label: outdated.action, run } });
    }
    return;
  } finally {
    if (!stale()) host.debugLoading = false;
  }
}

export async function sendDebugAction(
  host: DebugAndEnvHost,
  action: string,
  extra: { thread_id?: number; frame_id?: number; path?: string; line?: number },
  onSnapshot: (snap: IdeDebugSessionSnapshot) => void,
  session: IdeDebugSessionSnapshot | null = host.activeDebug, // the shown one unless the switcher names another
): Promise<void> {
  // While Apply code changes rebuilds, the bridge would run a step only after the build.
  if (!session || (hotSwapRun.busy && action !== 'stop' && action !== 'kill' && action !== 'restart')) return;
  try {
    if (host.collabIsGuest && host.collabRoom && host.collabPeerId && host.collabPeerSecret) {
      const resp = await collabGuestPost<{ session: IdeDebugSessionSnapshot }>(
        `/ide/collab/guest/${encodeURIComponent(host.collabRoom.id)}/debug-action`,
        host.collabGuestToken,
        { peer_id: host.collabPeerId, peer_secret: host.collabPeerSecret, debug_id: session.id, action, ...extra },
      );
      if (resp.session) onSnapshot(resp.session);
      return;
    }
    const resp = await api.post<{ session: IdeDebugSessionSnapshot }>(
      `/ide/debug/sessions/${encodeURIComponent(session.id)}/command`,
      {
        action, thread_id: extra.thread_id ?? session.active_thread_id ?? undefined,
        // Switching thread: the current frame id belongs to the old thread (the daemon would 404);
        // without one it picks the new thread's top frame.
        frame_id: extra.frame_id ?? (action === 'select_frame' && extra.thread_id != null ? undefined : session.active_frame_id ?? undefined),
        path: extra.path, line: extra.line,
      },
    );
    onSnapshot(resp.session);
  } catch (e) {
    // The host owns its debug session: a guest's refused action (Restart) is said next to
    // the button, not as a raw error toast.
    if (host.collabIsGuest && e instanceof IdeCollabHttpError && e.status === 403) {
      ideCollabNotices.debug = e.message ? `${e.message.charAt(0).toUpperCase()}${e.message.slice(1)}` : 'Only the host can do that.';
      return;
    }
    toastError(`Couldn’t ${debugActionVerb(action)}`, e);
  }
}

const removingRunConfigIds = new Set<string>();

export async function removeSavedRunConfig(
  host: DebugAndEnvHost & { targetQuery(): string },
  id: string,
): Promise<void> {
  if (removingRunConfigIds.has(id)) return;
  removingRunConfigIds.add(id);
  const target = host.target;
  try {
    await api.del(`/ide/run-configs/${encodeURIComponent(id)}?${host.targetQuery()}`);
    if (target !== host.target) return;
    host.runConfigs = host.runConfigs.filter((c) => c.id !== id);
    if (host.selectedConfigId === id) {
      host.selectedConfigId = CURRENT_FILE_CONFIG_ID;
      saveLaunchMemory(host.target, { selected: CURRENT_FILE_CONFIG_ID });
    }
  } catch (e) {
    toastError('Couldn’t delete run configuration', e);
  } finally {
    removingRunConfigIds.delete(id);
  }
}
