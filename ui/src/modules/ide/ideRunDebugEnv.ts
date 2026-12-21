// Pure Run & Environment diagnostics engine for Otto IDE (Pass 5):
// - Shared RunConfigSessionGuard (identifies config per run + preserves prior session on unavailable toolchain)
// - OT-17.04: Inherited environment overrides without displaying secret values
// - OT-17.05: Field-by-field run configuration comparison
// - OT-17.06: Stale port assignment detection before debug launch
// - Re-exports OT-17.07, OT-17.17, OT-17.18, OT-17.19, OT-17.24, OT-17.25 from ./run/ideRunOutcomes.ts

export * from './run/ideRunOutcomes.ts';

export const MASKED_SECRET_DISPLAY = '•••••••• (secret)';

export interface DetectedSdkLike {
  ecosystem: string;
  name: string;
  version: string;
  path: string;
  home_path?: string;
  bin_path?: string;
  valid: boolean;
}

export interface RunConfigLike {
  id: string;
  name: string;
  runner: string;
  command?: string | null;
  args?: string[];
  build_flags?: string[];
  cwd?: string | null;
  env_overrides?: Record<string, string>;
  env_file?: string | null;
  inherit_shell_env?: boolean;
  sdk_path?: string | null;
  toolchain_id?: string | null;
  before_launch?: string | null;
  target_path?: string | null;
  test_filter?: string | null;
  compound_configs?: string[];
  maven_profiles?: string[];
  spring_profiles?: string[];
  skip_tests?: boolean;
  offline?: boolean;
  coverage?: boolean;
}

export interface EnvVarEntryLike {
  key: string;
  value?: string | null;
  secret: boolean;
  has_secret?: boolean;
}

export interface TestCaseResultLike {
  name: string;
  suite?: string | null;
  status: 'passed' | 'failed' | 'skipped' | 'running';
  duration_ms?: number | null;
  file?: string | null;
  line?: number | null;
  message?: string | null;
}

// ---------------------------------------------------------------------------
// Shared Configuration Identity & Prior-Session Preservation Guard
// ---------------------------------------------------------------------------

export interface ActiveSessionRef {
  sessionId: string;
  configId: string;
  configName: string;
  toolchainId: string | null;
  state: 'running' | 'paused' | 'idle';
  payload?: Record<string, unknown>;
}

export type LaunchGuardDecision =
  | {
      accepted: true;
      session: ActiveSessionRef;
    }
  | {
      accepted: false;
      failedConfigId: string;
      failedConfigName: string;
      missingToolchain: string;
      reason: string;
      preservedSession: ActiveSessionRef | null;
    };

export function findUnavailableToolchain(
  config: RunConfigLike,
  availableSdks: readonly DetectedSdkLike[],
): string | null {
  const tcId = (config.toolchain_id ?? '').trim();
  if (tcId) {
    const ok = availableSdks.some((sdk) => {
      if (!sdk.valid) return false;
      const eco = sdk.ecosystem.toLowerCase();
      const exact = `${eco}:${sdk.version}`;
      const lowerTc = tcId.toLowerCase();
      return (
        lowerTc === exact.toLowerCase() ||
        lowerTc === sdk.version.toLowerCase() ||
        lowerTc === sdk.name.toLowerCase() ||
        (lowerTc.startsWith(`${eco}:`) && sdk.version.startsWith(lowerTc.slice(eco.length + 1)))
      );
    });
    if (!ok) return tcId;
  }
  const sdkPath = (config.sdk_path ?? '').trim();
  if (sdkPath) {
    const ok = availableSdks.some(
      (sdk) => sdk.valid && (sdk.path === sdkPath || sdk.home_path === sdkPath || sdk.bin_path === sdkPath),
    );
    if (!ok) return sdkPath;
  }
  return null;
}

export class RunConfigSessionGuard {
  #active: ActiveSessionRef | null;

  constructor(initial: ActiveSessionRef | null = null) {
    this.#active = initial ? { ...initial } : null;
  }

  get active(): ActiveSessionRef | null {
    return this.#active;
  }

  tryLaunch(
    config: RunConfigLike,
    availableSdks: readonly DetectedSdkLike[],
    nextSessionId: string,
    payload?: Record<string, unknown>,
  ): LaunchGuardDecision {
    const configId = config.id.trim() || config.name;
    const missing = findUnavailableToolchain(config, availableSdks);
    if (missing) {
      return {
        accepted: false,
        failedConfigId: configId,
        failedConfigName: config.name,
        missingToolchain: missing,
        reason: `Configuration “${config.name}” requires unavailable toolchain “${missing}”; prior session preserved.`,
        preservedSession: this.#active,
      };
    }
    const next: ActiveSessionRef = {
      sessionId: nextSessionId,
      configId,
      configName: config.name,
      toolchainId: config.toolchain_id ?? null,
      state: 'running',
      payload,
    };
    this.#active = next;
    return { accepted: true, session: next };
  }
}

// ---------------------------------------------------------------------------
// Secret & Sanitization Helpers
// ---------------------------------------------------------------------------

const SECRET_KEY_PARTS = [
  'SECRET',
  'TOKEN',
  'PASSWORD',
  'PASSWD',
  'API_KEY',
  'APIKEY',
  'PRIVATE_KEY',
  'ACCESS_KEY',
  'AUTH',
  'CREDENTIAL',
  'SIGNING_KEY',
  'CLIENT_KEY',
];

export function looksLikeSecretKey(key: string): boolean {
  const upper = key.toUpperCase();
  return SECRET_KEY_PARTS.some((part) => upper.includes(part));
}

export function hasEmbeddedCredentials(value: string): boolean {
  const idx = value.indexOf('://');
  if (idx < 0) return false;
  const rest = value.slice(idx + 3);
  const slash = rest.indexOf('/');
  const authority = slash >= 0 ? rest.slice(0, slash) : rest;
  return authority.includes('@') && authority.includes(':');
}

const DANGEROUS_ENV_KEYS = new Set([
  'LD_PRELOAD',
  'LD_LIBRARY_PATH',
  'DYLD_INSERT_LIBRARIES',
  'DYLD_LIBRARY_PATH',
  'NODE_OPTIONS',
  'PYTHONSTARTUP',
]);

// ---------------------------------------------------------------------------
// OT-17.04: Show inherited environment overrides without displaying secret values
// ---------------------------------------------------------------------------

export type EnvLayerName = 'shell' | 'dotenv' | 'project_env' | 'run_config' | 'launch_override';

export interface InheritedEnvRow {
  key: string;
  effectiveLayer: EnvLayerName;
  overriddenLayers: EnvLayerName[];
  isSecret: boolean;
  displayValue: string;
  valuePreview: string | null;
  blockedDangerous: boolean;
}

export interface InheritedEnvSummary {
  configId: string;
  configName: string;
  inheritShellEnv: boolean;
  totalKeys: number;
  overriddenCount: number;
  secretCount: number;
  rows: InheritedEnvRow[];
}

export function resolveInheritedEnvOverrides(
  config: RunConfigLike,
  projectEnvVars: readonly EnvVarEntryLike[],
  shellEnv: Readonly<Record<string, string>>,
  dotenvVars: Readonly<Record<string, string>> = {},
  launchOverrides: Readonly<Record<string, string>> = {},
): InheritedEnvSummary {
  const secretKeys = new Set<string>();
  for (const entry of projectEnvVars) {
    if (entry.secret || looksLikeSecretKey(entry.key)) secretKeys.add(entry.key);
  }

  const history = new Map<string, Array<{ layer: EnvLayerName; value: string | null; secret: boolean }>>();
  const push = (layer: EnvLayerName, key: string, value: string | null, explicitSecret = false): void => {
    const isSec =
      explicitSecret ||
      secretKeys.has(key) ||
      looksLikeSecretKey(key) ||
      (value != null && hasEmbeddedCredentials(value));
    const list = history.get(key) ?? [];
    list.push({ layer, value: isSec ? null : value, secret: isSec });
    history.set(key, list);
  };

  const inheritShell = config.inherit_shell_env ?? true;
  if (inheritShell) {
    for (const [k, v] of Object.entries(shellEnv)) push('shell', k, v);
  }
  for (const [k, v] of Object.entries(dotenvVars)) push('dotenv', k, v);
  for (const entry of projectEnvVars) push('project_env', entry.key, entry.secret ? null : (entry.value ?? null), entry.secret);
  for (const [k, v] of Object.entries(config.env_overrides ?? {})) push('run_config', k, v);
  for (const [k, v] of Object.entries(launchOverrides)) push('launch_override', k, v);

  const rows: InheritedEnvRow[] = [];
  let overriddenCount = 0;
  let secretCount = 0;

  for (const key of [...history.keys()].sort()) {
    const entries = history.get(key) ?? [];
    if (entries.length === 0) continue;
    const isSecret = entries.some((e) => e.secret) || secretKeys.has(key);
    const last = entries[entries.length - 1];
    const overriddenLayers = entries.slice(0, -1).map((e) => e.layer);
    if (overriddenLayers.length > 0) overriddenCount++;
    if (isSecret) secretCount++;
    rows.push({
      key,
      effectiveLayer: last.layer,
      overriddenLayers,
      isSecret,
      displayValue: isSecret ? MASKED_SECRET_DISPLAY : (last.value ?? ''),
      valuePreview: isSecret ? null : (last.value ?? ''),
      blockedDangerous: DANGEROUS_ENV_KEYS.has(key.toUpperCase()),
    });
  }

  return {
    configId: config.id,
    configName: config.name,
    inheritShellEnv: inheritShell,
    totalKeys: rows.length,
    overriddenCount,
    secretCount,
    rows,
  };
}

// ---------------------------------------------------------------------------
// OT-17.05: Compare two run configurations field by field
// ---------------------------------------------------------------------------

export interface RunConfigFieldDiff {
  field: string;
  leftValue: string;
  rightValue: string;
}

export interface RunConfigEnvDiff {
  key: string;
  kind: 'added' | 'removed' | 'changed' | 'unchanged';
  isSecret: boolean;
  leftDisplay: string | null;
  rightDisplay: string | null;
}

export interface RunConfigComparison {
  leftId: string;
  leftName: string;
  rightId: string;
  rightName: string;
  identical: boolean;
  changedFields: RunConfigFieldDiff[];
  unchangedFields: string[];
  envDiffs: RunConfigEnvDiff[];
}

function arraysEqual(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function formatListValue(items: readonly string[]): string {
  if (items.length === 0) return '';
  return JSON.stringify(items);
}

export function compareRunConfigs(
  left: RunConfigLike,
  right: RunConfigLike,
  knownSecretKeys: ReadonlySet<string> = new Set(),
): RunConfigComparison {
  const scalarFields: Array<[string, string, string]> = [
    ['name', left.name, right.name],
    ['runner', left.runner, right.runner],
    ['command', left.command ?? '', right.command ?? ''],
    ['cwd', left.cwd ?? '', right.cwd ?? ''],
    ['env_file', left.env_file ?? '', right.env_file ?? ''],
    ['inherit_shell_env', String(left.inherit_shell_env ?? true), String(right.inherit_shell_env ?? true)],
    ['sdk_path', left.sdk_path ?? '', right.sdk_path ?? ''],
    ['toolchain_id', left.toolchain_id ?? '', right.toolchain_id ?? ''],
    ['before_launch', left.before_launch ?? '', right.before_launch ?? ''],
    ['target_path', left.target_path ?? '', right.target_path ?? ''],
    ['test_filter', left.test_filter ?? '', right.test_filter ?? ''],
    ['skip_tests', String(Boolean(left.skip_tests)), String(Boolean(right.skip_tests))],
    ['offline', String(Boolean(left.offline)), String(Boolean(right.offline))],
    ['coverage', String(Boolean(left.coverage)), String(Boolean(right.coverage))],
  ];

  const listFields: Array<[string, readonly string[], readonly string[]]> = [
    ['args', left.args ?? [], right.args ?? []],
    ['build_flags', left.build_flags ?? [], right.build_flags ?? []],
    ['compound_configs', left.compound_configs ?? [], right.compound_configs ?? []],
    ['maven_profiles', left.maven_profiles ?? [], right.maven_profiles ?? []],
    ['spring_profiles', left.spring_profiles ?? [], right.spring_profiles ?? []],
  ];

  const changedFields: RunConfigFieldDiff[] = [];
  const unchangedFields: string[] = [];
  for (const [field, l, r] of scalarFields) {
    if (l === r) unchangedFields.push(field);
    else changedFields.push({ field, leftValue: l, rightValue: r });
  }
  for (const [field, l, r] of listFields) {
    if (arraysEqual(l, r)) unchangedFields.push(field);
    else changedFields.push({ field, leftValue: formatListValue(l), rightValue: formatListValue(r) });
  }

  const leftEnv = left.env_overrides ?? {};
  const rightEnv = right.env_overrides ?? {};
  const allKeys = [...new Set([...Object.keys(leftEnv), ...Object.keys(rightEnv)])].sort();
  const envDiffs: RunConfigEnvDiff[] = [];
  let envChanged = false;

  for (const key of allKeys) {
    const hasL = Object.prototype.hasOwnProperty.call(leftEnv, key);
    const hasR = Object.prototype.hasOwnProperty.call(rightEnv, key);
    const lv = hasL ? leftEnv[key] : null;
    const rv = hasR ? rightEnv[key] : null;
    const isSecret =
      knownSecretKeys.has(key) ||
      looksLikeSecretKey(key) ||
      (lv != null && hasEmbeddedCredentials(lv)) ||
      (rv != null && hasEmbeddedCredentials(rv));

    let kind: RunConfigEnvDiff['kind'] = 'unchanged';
    if (!hasL && hasR) kind = 'added';
    else if (hasL && !hasR) kind = 'removed';
    else if (lv !== rv) kind = 'changed';
    if (kind !== 'unchanged') envChanged = true;

    envDiffs.push({
      key,
      kind,
      isSecret,
      leftDisplay: lv == null ? null : isSecret ? MASKED_SECRET_DISPLAY : lv,
      rightDisplay: rv == null ? null : isSecret ? MASKED_SECRET_DISPLAY : rv,
    });
  }

  return {
    leftId: left.id,
    leftName: left.name,
    rightId: right.id,
    rightName: right.name,
    identical: changedFields.length === 0 && !envChanged,
    changedFields,
    unchangedFields,
    envDiffs,
  };
}

// ---------------------------------------------------------------------------
// OT-17.06: Detect a stale port assignment before a debug launch
// ---------------------------------------------------------------------------

export interface PortOccupant {
  port: number;
  pid?: number | null;
  processName: string;
  configId?: string | null;
  fromPriorSession: boolean;
  /** True when the occupant is the intended target process for an attach launch. */
  intendedAttachTarget?: boolean;
}

export interface StalePortDiagnosis {
  configId: string;
  port: number;
  status: 'available' | 'intended_attach_listener' | 'occupied_stale_session' | 'occupied_external';
  blocksLaunch: boolean;
  occupant: PortOccupant | null;
  suggestedFreePort: number | null;
  remediation: string;
}

export function detectStalePortBeforeLaunch(
  configId: string,
  launch: { attach_port?: number | null; args?: readonly string[]; mode?: 'launch' | 'attach' },
  occupants: readonly PortOccupant[],
): StalePortDiagnosis | null {
  const port = launch.attach_port ?? extractPortFromArgs(launch.args ?? []);
  if (port == null || !Number.isInteger(port) || port <= 0) return null;

  const busy = new Set(occupants.map((o) => o.port));
  const occ = occupants.find((o) => o.port === port) ?? null;
  if (!occ) {
    return {
      configId,
      port,
      status: 'available',
      blocksLaunch: false,
      occupant: null,
      suggestedFreePort: null,
      remediation: `Port ${port} is free for debug launch.`,
    };
  }

  // Distinguish an intended attach listener from a stale prior session or port collision.
  if (launch.mode === 'attach' && !occ.fromPriorSession && occ.intendedAttachTarget !== false) {
    return {
      configId,
      port,
      status: 'intended_attach_listener',
      blocksLaunch: false,
      occupant: occ,
      suggestedFreePort: null,
      remediation: `Port ${port} is listening on attach target “${occ.processName}”${occ.pid ? ` (PID ${occ.pid})` : ''}.`,
    };
  }

  let suggested: number | null = null;
  for (let offset = 1; offset <= 32; offset++) {
    const candidate = port + offset;
    if (candidate <= 65535 && !busy.has(candidate)) {
      suggested = candidate;
      break;
    }
  }

  const status = occ.fromPriorSession ? 'occupied_stale_session' : 'occupied_external';
  const remediation = occ.fromPriorSession
    ? `Port ${port} is still held by stale debug process “${occ.processName}”${occ.pid ? ` (PID ${occ.pid})` : ''}. Terminate it or switch to port ${suggested ?? 'another free port'}.`
    : `Port ${port} is held by “${occ.processName}”. Reassign the debug port to ${suggested ?? 'another free port'}.`;

  return {
    configId,
    port,
    status,
    blocksLaunch: true,
    occupant: occ,
    suggestedFreePort: suggested,
    remediation,
  };
}

/** Determine explicit debug attach intent from run config and launch spec (OT-17.06).
 *  An attach configuration may still carry a default `program` path, so `attach_port`,
 *  `attach_pid`, `attach_process_name`, or `unity_attach` establishes attach intent explicitly. */
export function isExplicitDebugAttachIntent(
  cfg: { runner?: string | null } | null | undefined,
  launch: {
    attach_port?: number | null;
    attach_pid?: number | null;
    attach_process_name?: string | null;
  } | null | undefined,
): boolean {
  if (!launch && !cfg) return false;
  if (cfg?.runner === 'unity_attach') return true;
  if (!launch) return false;
  return Boolean(
    launch.attach_pid != null ||
      (launch.attach_process_name && launch.attach_process_name.trim().length > 0) ||
      launch.attach_port != null,
  );
}

/** Collect port occupants from existing IDE debug sessions (live or lingering) and optional probed processes. */
export function collectPortOccupantsFromSessions(
  sessions: readonly {
    id: string;
    state: string;
    adapter?: string;
    config_id?: string | null;
    pid?: number | null;
    launch?: { attach_port?: number | null; args?: readonly string[] } | null;
  }[],
  probedProcesses: readonly { pid: number; name: string; command?: string }[] = [],
): PortOccupant[] {
  const byPort = new Map<number, PortOccupant>();
  const knownSessionPids = new Set<number>();
  for (const s of sessions) {
    if (s.pid != null && s.state !== 'terminated') knownSessionPids.add(s.pid);
    const port = s.launch?.attach_port ?? extractPortFromArgs(s.launch?.args ?? []);
    if (port == null) continue;
    const isLiveOrStale = s.state !== 'terminated';
    if (!isLiveOrStale) continue;
    byPort.set(port, {
      port,
      pid: s.pid ?? null,
      processName: s.adapter || s.id,
      configId: s.config_id ?? s.id,
      fromPriorSession: true,
      intendedAttachTarget: false,
    });
  }
  for (const proc of probedProcesses) {
    if (!proc.command) continue;
    const tokens = proc.command.split(/\s+/);
    const port = extractPortFromArgs(tokens);
    if (port == null || byPort.has(port)) continue;
    // Only mark an external probed process as a prior IDE session when its PID is
    // observed in a prior session or it is a standalone DAP adapter daemon — NEVER
    // classify a user's `node --inspect=9229` app process as a stale prior session (OT-17.06).
    const isStandaloneAdapter = /\b(dlv|debugpy|lldb-dap|gdb|js-debug)\b/i.test(proc.name || proc.command);
    const fromPriorSession = knownSessionPids.has(proc.pid) || isStandaloneAdapter;
    byPort.set(port, {
      port,
      pid: proc.pid,
      processName: proc.name || 'process',
      configId: null,
      fromPriorSession,
      intendedAttachTarget: !fromPriorSession,
    });
  }
  return [...byPort.values()];
}

export function extractDebugPortFromArgs(args: readonly string[]): number | null {
  return extractPortFromArgs(args);
}

function extractPortFromArgs(args: readonly string[]): number | null {
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    for (const prefix of ['--inspect=', '--inspect-brk=', '--port=', '-p=']) {
      if (arg.startsWith(prefix)) {
        const tail = arg.slice(prefix.length).split(':').pop() ?? '';
        const n = Number(tail);
        if (Number.isInteger(n) && n > 0 && n <= 65535) return n;
      }
    }
    if ((arg === '--port' || arg === '-p' || arg === '--listen') && i + 1 < args.length) {
      const tail = args[i + 1].split(':').pop() ?? '';
      const n = Number(tail);
      if (Number.isInteger(n) && n > 0 && n <= 65535) return n;
    }
  }
  return null;
}
