import { wsReliability, type LiveDiagnosticsSnapshot } from '../../lib/wsReliability';
import {
  daemonSupervisor,
  type DaemonReport,
  type QuitBlockerReport,
  type RemoteClientVersionMismatch,
} from './daemonState';
import type {
  CpuWorkloadSplit,
  SessionReconnectSummary,
  StorageTimingSplit,
  UpgradeLatencyComparison,
  ViewMemoryGrowth,
} from './diagnostics';
import { desktopStartup, type StartupSummary } from './startupTracker';
import {
  desktopUpdatePolicy,
  resolveEnabledSidebarModules,
  type ActiveWorkItem,
  type BandwidthCapConfig,
  type CheckpointManifest,
  type DiskHeadroomReport,
  type PluginCompatibilityReport,
  type SpaceRequirementBreakdown,
} from './updatePolicy';
import type { BackgroundFailureHistory, RestartDeferral } from '../../lib/updateReminder';

/** One instance per mounted panel. The panel keeps explicit props as overrides. */
export class DesktopReliabilityState {
  // Live self-hydrated desktop state (used whenever a caller omits a prop).
  daemonReport = $state.raw<DaemonReport | null>(null);
  startupSummary = $state.raw<StartupSummary | null>(null);
  quitBlockers = $state.raw<QuitBlockerReport | null>(null);
  pluginCompat = $state.raw<PluginCompatibilityReport | null>(null);
  spaceBreakdown = $state.raw<SpaceRequirementBreakdown | null>(null);
  diskHeadroom = $state.raw<DiskHeadroomReport | null>(null);
  activeWorkItems = $state.raw<ActiveWorkItem[]>([]);
  restoredCheckpoint = $state.raw<CheckpointManifest | null>(null);
  bandwidthCap = $state.raw<BandwidthCapConfig | null>(null);
  restartDeferral = $state.raw<RestartDeferral | null>(null);
  failureHistory = $state.raw<BackgroundFailureHistory | null>(null);
  notesMarkdown = $state('');
  enabledModules = $state.raw<string[]>(resolveEnabledSidebarModules());
  targetVersion = $state<string | null>(null);
  remoteMismatch = $state.raw<RemoteClientVersionMismatch | null>(wsReliability.getMismatch());
  reconnectSummary = $state.raw<SessionReconnectSummary | null>(wsReliability.getReconnectSummary());
  cpuSplit = $state.raw<CpuWorkloadSplit | null>(wsReliability.getDiagnosticsSnapshot()?.cpu_split ?? null);
  viewMemory = $state.raw<ViewMemoryGrowth[]>(wsReliability.getDiagnosticsSnapshot()?.view_memory ?? []);
  upgradeLatency = $state.raw<UpgradeLatencyComparison | null>(wsReliability.getDiagnosticsSnapshot()?.upgrade_latency ?? null);
  storageSplit = $state.raw<StorageTimingSplit | null>(wsReliability.getDiagnosticsSnapshot()?.storage_split ?? null);
  optIn = $state<boolean | null>(null);
  lastDaemonContactAt = $state<number | null>(null);

  private applyDiagnosticsSnapshot(snap: LiveDiagnosticsSnapshot): void {
    if (snap.cpu_split !== undefined) this.cpuSplit = snap.cpu_split;
    if (Array.isArray(snap.view_memory)) this.viewMemory = snap.view_memory;
    if (snap.upgrade_latency !== undefined) this.upgradeLatency = snap.upgrade_latency;
    if (snap.storage_split !== undefined) this.storageSplit = snap.storage_split;
  }

  private collectLocalWorkItems(): ActiveWorkItem[] {
    if (typeof window === 'undefined') return [];
    const bridge = (window as { __OTTO_WORK__?: { list?: () => ActiveWorkItem[] } }).__OTTO_WORK__;
    if (typeof bridge?.list === 'function') {
      try {
        return bridge.list();
      } catch { /* ignore */ }
    }
    return [];
  }

  private async hydrateLive(): Promise<void> {
    this.enabledModules = resolveEnabledSidebarModules();
    const [dReport, sSummary, qBlockers, uState, sSpace, sOptIn, dHeadroom, readiness] = await Promise.all([
      daemonSupervisor.status().catch(() => null),
      desktopStartup.summary().catch(() => null),
      daemonSupervisor.quitBlockers().catch(() => null),
      desktopUpdatePolicy.updateState().catch(() => null),
      desktopUpdatePolicy.spaceRequirements().catch(() => null),
      desktopStartup.getDiagnosticsOptIn().catch(() => null),
      desktopUpdatePolicy.diskHeadroom().catch(() => null),
      desktopUpdatePolicy.readiness().catch(() => null),
    ]);
    if (dReport) {
      this.daemonReport = dReport;
      if (dReport.healthy) this.lastDaemonContactAt = Math.floor(Date.now() / 1000);
    }
    if (sSummary) this.startupSummary = sSummary;
    if (qBlockers) this.quitBlockers = qBlockers;
    if (sSpace) this.spaceBreakdown = sSpace;
    if (sOptIn) this.optIn = sOptIn.enabled;
    if (dHeadroom) this.diskHeadroom = dHeadroom;
    const hostItems = readiness?.items ?? [];
    const localItems = this.collectLocalWorkItems();
    if (hostItems.length > 0 || localItems.length > 0) {
      const merged = new Map<string, ActiveWorkItem>();
      for (const item of hostItems) merged.set(item.id, item);
      for (const item of localItems) merged.set(item.id, item);
      this.activeWorkItems = [...merged.values()];
    }
    if (uState) {
      this.targetVersion = uState.version ?? uState.current ?? null;
      if (uState.bandwidth_cap) this.bandwidthCap = uState.bandwidth_cap;
      if (uState.restart_deferral !== undefined) this.restartDeferral = uState.restart_deferral ?? null;
      if (uState.failure_history) this.failureHistory = uState.failure_history;
      if (uState.plugin_compatibility) this.pluginCompat = uState.plugin_compatibility;
      if (uState.restored_checkpoint) this.restoredCheckpoint = uState.restored_checkpoint;
      if (uState.disk_headroom && !this.diskHeadroom) this.diskHeadroom = uState.disk_headroom;
      if (uState.notes) this.notesMarkdown = uState.notes;
      if (!uState.plugin_compatibility && this.targetVersion) {
        const compat = await desktopUpdatePolicy.pluginCompatibility(this.targetVersion).catch(() => null);
        if (compat) this.pluginCompat = compat;
      }
    }
  }

  mount(): () => void {
    void this.hydrateLive();
    const offMismatch = wsReliability.onMismatch((m) => (this.remoteMismatch = m));
    const offReconnect = wsReliability.onReconnectSummary((s) => (this.reconnectSummary = s));
    const offDiagnostics = wsReliability.onDiagnosticsSnapshot((d) => this.applyDiagnosticsSnapshot(d));
    const onStorage = (ev: StorageEvent): void => {
      if (ev.key === 'otto.wsReliability.reconnectSummary') {
        this.reconnectSummary = wsReliability.getReconnectSummary();
      } else if (!ev.key || ev.key.startsWith('otto.builtin.')) {
        this.enabledModules = resolveEnabledSidebarModules();
      }
    };
    const onWorkChanged = (): void => {
      const localItems = this.collectLocalWorkItems();
      this.activeWorkItems = localItems;
    };
    if (typeof window !== 'undefined') {
      window.addEventListener('storage', onStorage);
      window.addEventListener('otto:work-changed', onWorkChanged);
    }
    let unlistenDaemon: (() => void) | null = null;
    let disposed = false;
    void daemonSupervisor
      .onState((report) => {
        if (disposed) return;
        this.daemonReport = report;
        if (report.healthy) this.lastDaemonContactAt = Math.floor(Date.now() / 1000);
      })
      .then((fn) => (disposed ? fn() : (unlistenDaemon = fn)))
      .catch(() => {});
    return () => {
      disposed = true;
      offMismatch();
      offReconnect();
      offDiagnostics();
      if (typeof window !== 'undefined') {
        window.removeEventListener('storage', onStorage);
        window.removeEventListener('otto:work-changed', onWorkChanged);
      }
      unlistenDaemon?.();
    };
  }
}
