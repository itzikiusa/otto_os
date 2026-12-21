// Desktop updater reliability policies (OT-38.11, OT-38.12, OT-38.13,
// OT-38.14, OT-38.15, OT-38.16, OT-38.17).
//
// Pure TypeScript policies mirroring
// `apps/desktop/src-tauri/src/updater/{policy,stage,fetch,mod}.rs`.

import type { BackgroundFailureHistory, DeferralReason, RestartDeferral } from '../../lib/updateReminder.ts';

export type PluginCompatStatus = 'compatible' | 'needs_update' | 'incompatible' | 'unknown';

export interface PluginManifestEntry {
  id: string;
  name: string;
  version: string;
  min_otto_version?: string | null;
  max_otto_version?: string | null;
  api_version?: number | null;
}

export interface PluginCompatEntry {
  id: string;
  name: string;
  version: string;
  status: PluginCompatStatus;
  detail: string;
}

export interface PluginCompatibilityReport {
  target_version: string;
  target_api_version: number;
  compatible_count: number;
  needs_update_count: number;
  incompatible_count: number;
  unknown_count: number;
  safe_to_update: boolean;
  plugins: PluginCompatEntry[];
}

function parseSemverTuple(raw: string): [number, number, number] | null {
  const clean = raw.trim().replace(/^v/, '').split('-')[0] ?? '';
  const parts = clean.split('.');
  if (parts.length !== 3) return null;
  const nums = parts.map((p) => Number(p));
  if (nums.some((n) => !Number.isInteger(n) || n < 0)) return null;
  return [nums[0], nums[1], nums[2]];
}

function cmpSemver(a: [number, number, number], b: [number, number, number]): number {
  if (a[0] !== b[0]) return a[0] - b[0];
  if (a[1] !== b[1]) return a[1] - b[1];
  return a[2] - b[2];
}

/** Preview compatibility of installed plugins against a target Otto release
 *  version and API contract version (OT-38.11). */
export function previewPluginCompatibility(
  manifests: PluginManifestEntry[],
  targetVersion: string,
  targetApiVersion = 1,
): PluginCompatibilityReport {
  const targetTuple = parseSemverTuple(targetVersion);
  let compatible_count = 0;
  let needs_update_count = 0;
  let incompatible_count = 0;
  let unknown_count = 0;
  const plugins: PluginCompatEntry[] = [];

  for (const m of manifests) {
    let status: PluginCompatStatus = 'compatible';
    let detail = `Compatible with Otto ${targetVersion}.`;

    if (m.api_version != null && m.api_version !== targetApiVersion) {
      status = 'incompatible';
      detail = `Requires plugin API v${m.api_version}, but Otto ${targetVersion} uses API v${targetApiVersion}.`;
    } else if (!targetTuple) {
      status = 'unknown';
      detail = `Couldn’t parse target Otto version ${targetVersion}.`;
    } else {
      const minT = m.min_otto_version ? parseSemverTuple(m.min_otto_version) : null;
      const maxT = m.max_otto_version ? parseSemverTuple(m.max_otto_version) : null;
      if (minT && cmpSemver(targetTuple, minT) < 0) {
        status = 'incompatible';
        detail = `Requires Otto >= ${m.min_otto_version} (target is ${targetVersion}).`;
      } else if (maxT && cmpSemver(targetTuple, maxT) > 0) {
        status = 'needs_update';
        detail = `Tested up to Otto ${m.max_otto_version}; check for a plugin update before restarting.`;
      } else if (m.min_otto_version == null && m.max_otto_version == null && m.api_version == null) {
        status = 'unknown';
        detail = 'Plugin manifest doesn’t declare Otto compatibility bounds.';
      }
    }

    if (status === 'compatible') compatible_count += 1;
    else if (status === 'needs_update') needs_update_count += 1;
    else if (status === 'incompatible') incompatible_count += 1;
    else unknown_count += 1;

    plugins.push({
      id: m.id,
      name: m.name,
      version: m.version,
      status,
      detail,
    });
  }

  return {
    target_version: targetVersion,
    target_api_version: targetApiVersion,
    compatible_count,
    needs_update_count,
    incompatible_count,
    unknown_count,
    safe_to_update: incompatible_count === 0,
    plugins,
  };
}

// ============================================================================
// OT-38.12: Download bandwidth cap during active calls
// ============================================================================

export const DEFAULT_ACTIVE_CALL_CAP_KBPS = 512;
export const BANDWIDTH_CAP_PRESETS_KBPS = [256, 512, 1024, 2048] as const;

export interface BandwidthCapConfig {
  manual_kbps: number | null;
  active_call_kbps: number;
  active_call: boolean;
}

/** Resolve the effective download cap in KiB/s (`null` = unthrottled).
 *  During an active call, applies the stricter of `active_call_kbps` and any
 *  manual cap (OT-38.12). */
export function effectiveBandwidthCapKbps(cfg: BandwidthCapConfig): number | null {
  const callCap = Math.max(32, Math.round(cfg.active_call_kbps || DEFAULT_ACTIVE_CALL_CAP_KBPS));
  const manual = cfg.manual_kbps != null && cfg.manual_kbps > 0 ? Math.round(cfg.manual_kbps) : null;
  if (cfg.active_call) {
    return manual != null ? Math.min(manual, callCap) : callCap;
  }
  return manual;
}

// ============================================================================
// OT-38.13: Resume partial downloads only after validating release identity
// ============================================================================

export interface PartialDownloadIdentity {
  version: string;
  url: string;
  signature_sha256: string;
  etag?: string | null;
  expected_size?: number | null;
  received_bytes: number;
}

export type PartialResumeDecision =
  | { decision: 'resume'; offset_bytes: number }
  | { decision: 'restart_fresh'; reason: string };

/** Validate that a partial download on disk matches the exact candidate
 *  release (version, URL, signature hash, ETag, and exact file length) before
 *  allowing HTTP Range resumption (OT-38.13). */
export function validatePartialDownloadResume(
  saved: PartialDownloadIdentity,
  actualFileLen: number,
  candidate: {
    version: string;
    url: string;
    signature_sha256: string;
    etag?: string | null;
  },
): PartialResumeDecision {
  if (actualFileLen <= 0 || saved.received_bytes <= 0) {
    return { decision: 'restart_fresh', reason: 'Partial file is empty.' };
  }
  if (saved.version !== candidate.version) {
    return {
      decision: 'restart_fresh',
      reason: `Partial file belongs to release ${saved.version} instead of ${candidate.version}.`,
    };
  }
  if (saved.url !== candidate.url) {
    return {
      decision: 'restart_fresh',
      reason: 'Partial file URL doesn’t match candidate release URL.',
    };
  }
  if (saved.signature_sha256 !== candidate.signature_sha256) {
    return {
      decision: 'restart_fresh',
      reason: 'Partial file signature identity doesn’t match candidate release.',
    };
  }
  if (saved.etag && candidate.etag && saved.etag !== candidate.etag) {
    return {
      decision: 'restart_fresh',
      reason: 'Remote artifact ETag changed since partial download started.',
    };
  }
  if (actualFileLen !== saved.received_bytes) {
    return {
      decision: 'restart_fresh',
      reason: `Partial file size on disk (${actualFileLen} bytes) doesn’t match recorded offset (${saved.received_bytes} bytes).`,
    };
  }
  if (saved.expected_size != null && actualFileLen > saved.expected_size) {
    return {
      decision: 'restart_fresh',
      reason: 'Partial file exceeds expected release archive size.',
    };
  }
  return { decision: 'resume', offset_bytes: actualFileLen };
}

// ============================================================================
// OT-38.14: Free-space requirements for staging and rollback together
// ============================================================================

export const DEFAULT_CRITICAL_RESERVE_BYTES = 512 * 1024 * 1024;

export interface SpaceRequirementBreakdown {
  archive_bytes: number;
  staged_unpacked_bytes: number;
  daemon_install_bytes: number;
  rollback_copy_bytes: number;
  critical_reserve_bytes: number;
  total_required_bytes: number;
  available_bytes: number | null;
  capacity_known: boolean;
  shortfall_bytes: number;
  sufficient: boolean;
  summary: string;
}

export function formatGiB(bytes: number): string {
  return `${(bytes / 1e9).toFixed(2)} GB`;
}

/** Calculate combined disk requirements for staging, daemon install, rollback
 *  preservation, and the critical draft/WAL reserve (OT-38.14).
 *  Distinguishes unknown disk availability (`capacity_known: false`,
 *  `sufficient: false`) from verified sufficient space. */
export function computeSpaceRequirements(opts: {
  bundleBytes: number;
  archiveBytes?: number;
  availableBytes: number | null;
  criticalReserveBytes?: number;
}): SpaceRequirementBreakdown {
  const bundle = Math.max(opts.bundleBytes, 400 * 1024 * 1024);
  const archive_bytes = opts.archiveBytes ?? 140 * 1024 * 1024;
  const staged_unpacked_bytes = bundle;
  const daemon_install_bytes = Math.floor((bundle * 94) / 100);
  const rollback_copy_bytes = bundle;
  const critical_reserve_bytes = opts.criticalReserveBytes ?? DEFAULT_CRITICAL_RESERVE_BYTES;
  const total_required_bytes =
    archive_bytes +
    staged_unpacked_bytes +
    daemon_install_bytes +
    rollback_copy_bytes +
    critical_reserve_bytes;

  const stagingTotal = archive_bytes + staged_unpacked_bytes + daemon_install_bytes;
  const capacity_known = opts.availableBytes != null;
  const shortfall_bytes =
    opts.availableBytes == null ? 0 : Math.max(0, total_required_bytes - opts.availableBytes);
  const sufficient = opts.availableBytes != null && opts.availableBytes >= total_required_bytes;

  const summary =
    opts.availableBytes == null
      ? `Free space unavailable — requires ${formatGiB(total_required_bytes)} total for staging (${formatGiB(stagingTotal)}), rollback (${formatGiB(rollback_copy_bytes)}), and local state reserve (${formatGiB(critical_reserve_bytes)}).`
      : sufficient
        ? `${formatGiB(opts.availableBytes)} free covers ${formatGiB(total_required_bytes)} total (staging ${formatGiB(stagingTotal)} + rollback ${formatGiB(rollback_copy_bytes)} + reserve ${formatGiB(critical_reserve_bytes)}).`
        : `Need ${formatGiB(shortfall_bytes)} more free space (${formatGiB(opts.availableBytes)} free; ${formatGiB(total_required_bytes)} required for staging + rollback + reserve).`;

  return {
    archive_bytes,
    staged_unpacked_bytes,
    daemon_install_bytes,
    rollback_copy_bytes,
    critical_reserve_bytes,
    total_required_bytes,
    available_bytes: opts.availableBytes,
    capacity_known,
    shortfall_bytes,
    sufficient,
    summary,
  };
}

// ============================================================================
// OT-38.17: Filter release notes by enabled modules + deep-link each change
// ============================================================================

import type { ReleaseNoteItem } from './releaseNotesFilter.ts';
export {
  filterReleaseNotesByModules,
  resolveEnabledSidebarModules,
  resolveNoteDestination,
  type ReleaseNoteItem,
} from './releaseNotesFilter.ts';

export interface DiskHeadroomReport {
  available_bytes: number;
  reserved_bytes: number;
  required_write_bytes: number;
  headroom_after_write_bytes: number;
  sufficient: boolean;
}

export interface ActiveWorkItem {
  id: string;
  kind: string;
  label: string;
  disposition: string;
  checkpointed: boolean;
  detail?: string | null;
}

export interface ReadinessInventory {
  items: ActiveWorkItem[];
  detached_panes: string[];
  blocking_count: number;
  safe_to_restart: boolean;
  captured_at: number;
}

export interface CheckpointManifest {
  from_version: string;
  to_version: string;
  captured_at: number;
  forced: boolean;
  items: ActiveWorkItem[];
  detached_panes: string[];
  windows_flushed: boolean;
}

export interface DesktopUpdateSnapshot {
  phase: string;
  current: string;
  version?: string | null;
  notes?: string | null;
  disk_headroom?: DiskHeadroomReport | null;
  restored_checkpoint?: CheckpointManifest | null;
  bandwidth_cap?: BandwidthCapConfig;
  space_breakdown?: SpaceRequirementBreakdown | null;
  restart_deferral?: RestartDeferral | null;
  restart_prompt_suppressed?: boolean;
  failure_history?: BackgroundFailureHistory | null;
  plugin_compatibility?: PluginCompatibilityReport | null;
}

const inDesktop = (): boolean =>
  typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

async function invokeUpdater<T>(cmd: string, args?: Record<string, unknown>): Promise<T | null> {
  if (!inDesktop()) return null;
  const { invoke } = await import('#desktop/core');
  return invoke<T>(cmd, args);
}

export const desktopUpdatePolicy = {
  updateState: (): Promise<DesktopUpdateSnapshot | null> =>
    invokeUpdater<DesktopUpdateSnapshot>('update_state'),
  readiness: (): Promise<ReadinessInventory | null> =>
    invokeUpdater<ReadinessInventory>('update_readiness'),
  diskHeadroom: (): Promise<DiskHeadroomReport | null> =>
    invokeUpdater<DiskHeadroomReport>('update_disk_headroom'),
  resultSeen: (): Promise<DesktopUpdateSnapshot | null> =>
    invokeUpdater<DesktopUpdateSnapshot>('update_result_seen'),
  pluginCompatibility: (targetVersion?: string): Promise<PluginCompatibilityReport | null> =>
    invokeUpdater<PluginCompatibilityReport>('update_plugin_compatibility', {
      targetVersion: targetVersion ?? null,
    }),
  /** Update ONLY user-configured bandwidth preferences (manual_kbps, active_call_kbps).
   *  Transient `active_call` room state stays strictly host-owned (OT-38.12). */
  setBandwidthCap: (cfg: Pick<Partial<BandwidthCapConfig>, 'manual_kbps' | 'active_call_kbps'>): Promise<DesktopUpdateSnapshot | null> =>
    invokeUpdater<DesktopUpdateSnapshot>('update_set_bandwidth_cap', {
      manualKbps: cfg.manual_kbps ?? null,
      activeCallKbps: cfg.active_call_kbps ?? null,
      activeCall: null,
    }),
  spaceRequirements: (): Promise<SpaceRequirementBreakdown | null> =>
    invokeUpdater<SpaceRequirementBreakdown>('update_space_requirements'),
  deferRestart: (
    version: string | null,
    hours: number | null,
    reason: DeferralReason | null = 'for_hours',
  ): Promise<DesktopUpdateSnapshot | null> =>
    invokeUpdater<DesktopUpdateSnapshot>('update_defer_restart', { version, hours, reason }),
  filteredNotes: (
    enabledModules: string[],
    notes?: string | null,
  ): Promise<ReleaseNoteItem[] | null> =>
    invokeUpdater<ReleaseNoteItem[]>('update_filtered_notes', {
      enabledModules,
      notes: notes ?? null,
    }),
};
