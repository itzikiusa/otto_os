// Toolchain discovery, installation status, and project and shell environments.
import { api, ApiError } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { auth } from '../../../lib/stores/auth.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import type { DebugAndEnvHost } from './ideDebugAndEnvController';
import { loadLaunchMemory, resolveLaunchSelection } from './ideLaunchTarget';
import {
  GUTTER_TARGET_ID, ideTargetKey, type IdeDetectedSdk, type IdeEnvVar, type IdeInstalledSdk,
  type IdeInstallJob, type IdeMlAcceleratorInfo, type IdeProjectEnvironment, type IdePythonVenv,
  type IdeRunConfig, type IdeShellEnvResp, type IdeToolchainEcosystem,
} from './ideTypes';

export function mergeRunConfigs(saved: IdeRunConfig[], detected: IdeRunConfig[]): IdeRunConfig[] {
  const explicit = saved.filter((c) => !c.auto_detected);
  const autoFromSaved = saved.filter((c) => c.auto_detected);
  const seenIds = new Set(explicit.map((c) => c.id));
  const seenNames = new Set(explicit.map((c) => `${c.runner}:${c.name.toLowerCase()}`));
  const mergedAuto: IdeRunConfig[] = [];
  for (const item of [...autoFromSaved, ...detected]) {
    const key = `${item.runner}:${item.name.toLowerCase()}`;
    if (seenIds.has(item.id) || seenNames.has(key)) continue;
    seenIds.add(item.id);
    seenNames.add(key);
    mergedAuto.push({ ...item, auto_detected: true });
  }
  return [...explicit, ...mergedAuto];
}

export async function fetchToolchains(
  host: DebugAndEnvHost,
  onEnsureJobs: () => void,
  opts: { includeCatalog?: boolean } = {},
): Promise<void> {
  if (!host.target.root) return;
  const key = ideTargetKey(host.target);
  const stale = (): boolean => ideTargetKey(host.target) !== key;
  host.toolchainsLoading = true;
  host.toolchainsError = null;
  try {
    const q = host.targetQuery({ include_catalog: opts.includeCatalog ? 'true' : undefined });
    const resp = await api.long.get<{
      target_os: string; target_arch: string; ecosystems: IdeToolchainEcosystem[];
      detected?: IdeDetectedSdk[]; jobs: IdeInstallJob[];
    }>(`/ide/toolchains?${q}`);
    if (stale()) return;
    if (resp.target_os) host.targetOs = resp.target_os;
    if (resp.target_arch) host.targetArch = resp.target_arch;
    const ecosystems = resp.ecosystems ?? [];
    host.toolchains = ecosystems;
    const rawDetected: IdeDetectedSdk[] = [
      ...(resp.detected ?? []),
      ...ecosystems.flatMap((eco) =>
        (eco.detected ?? []).map((d) => ({ ...d, ecosystem: d.ecosystem || eco.ecosystem })),
      ),
    ];
    const seen = new Set<string>();
    const normalizedDetected: IdeDetectedSdk[] = [];
    for (let i = 0; i < rawDetected.length; i++) {
      const d = rawDetected[i];
      const p = (d.path || d.home_path || '').trim();
      if (!p) continue;
      const sdkKey = `${d.ecosystem}:${p}`;
      if (seen.has(sdkKey)) continue;
      seen.add(sdkKey);
      normalizedDetected.push({
        ...d,
        name: d.name || d.label || `${d.ecosystem.toUpperCase()} ${d.version || ''}`.trim(),
        path: p,
        home_path: d.home_path || p,
      });
    }
    host.detectedSdks = normalizedDetected;
    host.installJobs = resp.jobs ?? [];
    onEnsureJobs();
  } catch (e) { if (!stale()) host.toolchainsError = loadErrorText(e); }
  finally { if (!stale()) host.toolchainsLoading = false; }
}

export async function registerLocalToolchain(
  host: DebugAndEnvHost,
  ecosystem: string,
  sdkPath: string,
): Promise<IdeInstalledSdk | null> {
  const clean = sdkPath.trim();
  if (!clean) return null;
  try {
    const resp = await api.post<{ sdk: IdeInstalledSdk }>('/ide/toolchains/local', {
      target: host.targetPayload,
      ecosystem,
      path: clean,
    });
    const sdk = resp.sdk;
    host.toolchains = host.toolchains.map((eco) =>
      eco.ecosystem === ecosystem
        ? { ...eco, installed: [sdk, ...eco.installed.filter((x) => x.path !== sdk.path)] }
        : eco,
    );
    toasts.success(`Added local ${ecosystem.toUpperCase()} SDK`, sdk.version || clean);
    return sdk;
  } catch (e) {
    toastError('Couldn’t register local SDK', e);
    return null;
  }
}

export async function fetchShellEnv(host: DebugAndEnvHost, reload = false): Promise<IdeShellEnvResp | null> {
  host.shellEnvAttempted = true;
  if (!auth.isRoot) return null;
  const key = ideTargetKey(host.target);
  const stale = (): boolean => ideTargetKey(host.target) !== key;
  host.shellEnvLoading = true;
  host.shellEnvError = null;
  try {
    const resp = reload
      ? await api.post<IdeShellEnvResp>('/ide/shell-env/reload', { target: host.targetPayload })
      : await api.get<IdeShellEnvResp>(`/ide/shell-env?${host.targetQuery()}`);
    if (stale()) return null;
    const normalized: IdeShellEnvResp = {
      ...resp,
      shell: resp.shell || '/bin/zsh',
      vars: resp.vars ?? resp.env ?? {},
    };
    host.shellEnv = normalized;
    host.shellEnvError = null;
    if (reload) toasts.success('Reloaded shell environment', `${Object.keys(normalized.vars).length} variables`);
    return normalized;
  } catch (e) {
    if (!stale()) {
      host.shellEnvError = loadErrorText(e);
      if (reload) toastError('Couldn’t reload shell environment', e);
    }
    return null;
  } finally {
    if (!stale()) host.shellEnvLoading = false;
  }
}

export function startJobsPoller(host: DebugAndEnvHost, prev: Poller | null, onDone: () => void): Poller | null {
  if (!host.installJobs.some((j) => j.status === 'running')) { prev?.stop(); return null; }
  if (prev) return prev;
  const key = host.target ? ideTargetKey(host.target) : null;
  const stale = (): boolean => key !== null && Boolean(host.target) && ideTargetKey(host.target) !== key;
  const poller = pollWhileVisible(async (signal) => {
    if (stale()) { poller.stop(); return; }
    const running = host.installJobs.filter((j) => j.status === 'running');
    if (running.length === 0) { poller.stop(); return; }
    const settled = await Promise.allSettled(
      running.map((job) =>
        api.bg.get<{ job: IdeInstallJob }>(`/ide/toolchains/jobs/${encodeURIComponent(job.id)}`, signal)
          .then((resp) => ({ id: job.id, job: resp.job, notFound: false as const }))
          .catch((e: unknown) => {
            if (e instanceof ApiError && e.status === 404) {
              return { id: job.id, job: null, notFound: true as const };
            }
            throw e;
          }),
      ),
    );
    if (signal.aborted || stale()) { if (stale()) poller.stop(); return; }
    const updates = new Map<string, IdeInstallJob>();
    let finishedAny = false;
    const errorToasts: string[] = [];
    for (const res of settled) {
      if (res.status !== 'fulfilled') continue;
      const item = res.value;
      if (item.notFound) {
        const msg = 'Install job is no longer available on the daemon';
        const cur = host.installJobs.find((j) => j.id === item.id);
        if (cur) updates.set(item.id, { ...cur, status: 'error', error: msg });
        finishedAny = true;
        errorToasts.push(msg);
      } else {
        updates.set(item.job.id, item.job);
        if (item.job.status !== 'running') {
          finishedAny = true;
          if (item.job.status === 'error') {
            errorToasts.push(item.job.error || 'Installation exited with an error');
          }
        }
      }
    }
    if (updates.size > 0) {
      host.installJobs = host.installJobs.map((j) => updates.get(j.id) ?? j);
    }
    for (const msg of errorToasts) toasts.error('Couldn’t install toolchain', msg);
    if (finishedAny && !stale()) onDone();
  }, { ms: 1200, immediate: false });
  return poller;
}

export async function fetchEnvironments(
  host: DebugAndEnvHost,
  opts: { mode?: 'fast' | 'full' } = {},
): Promise<void> {
  if (!host.target.root) return;
  const key = ideTargetKey(host.target);
  const stale = (): boolean => ideTargetKey(host.target) !== key;
  const isFast = opts.mode === 'fast';
  host.envLoading = true;
  host.envError = null;
  try {
    const resp = await api.get<{
      env: IdeProjectEnvironment;
      python_venvs: IdePythonVenv[];
      dotenv_files: string[];
      configs: IdeRunConfig[];
      detected_configs?: IdeRunConfig[];
      effective_env?: Record<string, string>;
      accelerators?: IdeMlAcceleratorInfo[];
    }>(`/ide/environments?${host.targetQuery(isFast ? { mode: 'fast' } : {})}`);
    // The project switched while this was in flight: its run configs belong to the old one.
    if (stale()) return;
    if (!isFast) host.envState.envFullLoaded = true;
    host.projectEnv = resp.env; host.effectiveEnv = resp.effective_env ?? {};
    if (resp.env?.additional_roots?.length) host.syncAdditionalRootsFromEnv?.(resp.env.additional_roots);
    if (!isFast || resp.python_venvs?.length) host.pythonVenvs = resp.python_venvs ?? [];
    if (!isFast || resp.accelerators?.length) host.accelerators = resp.accelerators ?? [];
    if (!isFast || resp.dotenv_files?.length) host.dotenvFiles = resp.dotenv_files ?? [];
    const backendDetected = resp.detected_configs ?? [];
    host.detectedConfigs = backendDetected.length > 0 ? backendDetected : host.detectedConfigs;
    const combined = mergeRunConfigs(resp.configs ?? [], host.detectedConfigs);
    host.runConfigs = combined;
    // "Current file" unless the person picked a configuration for this project
    // (never the first config by position: that launched the wrong file) or the
    // last gutter launch ("From the editor") is the selected target.
    host.selectedConfigId = host.selectedConfigId === GUTTER_TARGET_ID && host.envState.gutterTarget
      ? GUTTER_TARGET_ID
      : resolveLaunchSelection(loadLaunchMemory(host.target), combined, host.selectedConfigId);
  } catch (e) { if (!stale()) host.envError = loadErrorText(e); }
  finally { if (!stale()) host.envLoading = false; }
}

export async function persistEnvironment(
  host: DebugAndEnvHost,
  patch: Partial<IdeProjectEnvironment> & { env_vars?: IdeEnvVar[]; confirm_prod_targets?: boolean },
): Promise<boolean> {
  const target = host.target;
  try {
    // PUT replaces the whole environment: never merge a one-field patch onto an unloaded env
    // (that would send `env_vars: []` and wipe the stored vars, secrets and SDK homes).
    if (!host.projectEnv) await fetchEnvironments(host);
    if (target !== host.target) return false;
    if (!host.projectEnv) throw new Error(host.envError ?? 'Project environment isn’t loaded yet.');
    const { confirm_prod_targets, ...envPatch } = patch;
    const merged: IdeProjectEnvironment = { inherit_shell_env: true, ...host.projectEnv, ...envPatch };
    const resp = await api.put<{ env: IdeProjectEnvironment }>('/ide/environments', {
      target: host.targetPayload,
      ...merged,
      ...(confirm_prod_targets ? { confirm_prod_targets: true } : {}),
    });
    if (target !== host.target) return false;
    host.projectEnv = resp.env;
    toasts.success('Saved project environment');
    return true;
  } catch (e) { toastError('Couldn’t save environment', e); return false; }
}
