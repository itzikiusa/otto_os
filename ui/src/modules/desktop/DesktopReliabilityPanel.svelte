<script lang="ts">
  // Desktop reliability, startup profiling, updater policy, and local
  // diagnostics surface (OT-38.01 .. OT-38.28). Mounted live in TrayPage and
  // DaemonRecovery; self-hydrates from native desktop IPC + wsReliability when
  // props are omitted. Built exclusively with Otto design tokens, shared
  // Badge/btn primitives, logical RTL CSS, and accessible keyboard controls.
  import { onMount } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import type { BadgeTone } from '../../lib/status';
  import { copyWithToast } from '../../lib/clipboard';
  import { openInOtto } from '../../lib/desktop';
  import { plural } from '../../lib/plural';
  import { DesktopReliabilityState } from './desktopReliabilityState.svelte';
  import DesktopLocalDiagnosticsCard from './DesktopLocalDiagnosticsCard.svelte';
  import DesktopResourceSplitCard from './DesktopResourceSplitCard.svelte';
  import {
    lockDiagnosisDetail,
    quitBlockersDetail,
    staleSidecarDetail,
    type DaemonReport,
    type QuitBlockerReport,
    type RemoteClientVersionMismatch,
  } from './daemonState';
  import {
    buildLocalDiagnosticSummary,
    formatDiagnosticSummaryText,
    type ComponentHealthEntry,
    type CpuWorkloadSplit,
    type SessionReconnectSummary,
    type StorageTimingSplit,
    type UpgradeLatencyComparison,
    type ViewMemoryGrowth,
  } from './diagnostics';
  import {
    desktopStartup,
    type StartupSummary,
    type WindowRecoveryReport,
  } from './startupTracker';
  import {
    BANDWIDTH_CAP_PRESETS_KBPS,
    desktopUpdatePolicy,
    effectiveBandwidthCapKbps,
    filterReleaseNotesByModules,
    formatGiB,
    resolveNoteDestination,
    type ActiveWorkItem,
    type BandwidthCapConfig,
    type CheckpointManifest,
    type DiskHeadroomReport,
    type PluginCompatibilityReport,
    type ReleaseNoteItem,
    type SpaceRequirementBreakdown,
  } from './updatePolicy';
  import type { BackgroundFailureHistory, RestartDeferral } from '../../lib/updateReminder';

  interface Props {
    appVersion?: string;
    daemonReport?: DaemonReport | null;
    remoteMismatch?: RemoteClientVersionMismatch | null;
    startupSummary?: StartupSummary | null;
    quitBlockers?: QuitBlockerReport | null;
    pluginCompat?: PluginCompatibilityReport | null;
    spaceBreakdown?: SpaceRequirementBreakdown | null;
    diskHeadroom?: DiskHeadroomReport | null;
    activeWorkItems?: ActiveWorkItem[];
    restoredCheckpoint?: CheckpointManifest | null;
    bandwidthCap?: BandwidthCapConfig;
    restartDeferral?: RestartDeferral | null;
    failureHistory?: BackgroundFailureHistory | null;
    releaseNotesMarkdown?: string;
    enabledModules?: string[];
    reconnectSummary?: SessionReconnectSummary | null;
    cpuSplit?: CpuWorkloadSplit | null;
    viewMemory?: ViewMemoryGrowth[];
    upgradeLatency?: UpgradeLatencyComparison | null;
    storageSplit?: StorageTimingSplit | null;
    components?: ComponentHealthEntry[];
    diagnosticsOptIn?: boolean;
    onNavigate?: (route: string, commandId?: string | null, settingKey?: string | null) => void;
    onToggleDiagnosticsOptIn?: (enabled: boolean) => void;
    onChangeBandwidthCap?: (next: BandwidthCapConfig) => void;
    onDeferRestart?: (hours: number | null) => void;
  }

  let {
    appVersion = '',
    daemonReport = null,
    remoteMismatch = null,
    startupSummary = null,
    quitBlockers = null,
    pluginCompat = null,
    spaceBreakdown = null,
    diskHeadroom = null,
    activeWorkItems,
    restoredCheckpoint = null,
    bandwidthCap = { manual_kbps: null, active_call_kbps: 512, active_call: false },
    restartDeferral = null,
    failureHistory = null,
    releaseNotesMarkdown = '',
    enabledModules,
    reconnectSummary = null,
    cpuSplit = null,
    viewMemory = [],
    upgradeLatency = null,
    storageSplit = null,
    components = [],
    diagnosticsOptIn = false,
    onNavigate,
    onToggleDiagnosticsOptIn,
    onChangeBandwidthCap,
    onDeferRestart,
  }: Props = $props();

  const live = new DesktopReliabilityState();
  onMount(() => live.mount());

  let recoveringWindows = $state(false);
  let lastWindowRecovery = $state<WindowRecoveryReport | null>(null);
  let bundleFeedback = $state('');
  let actionBusy = $state(false);

  const effDaemonReport = $derived(daemonReport ?? live.daemonReport);
  const effAppVersion = $derived(appVersion || effDaemonReport?.app_version || 'desktop');
  const effStartupSummary = $derived(startupSummary ?? live.startupSummary);
  const effQuitBlockers = $derived(quitBlockers ?? live.quitBlockers);
  const effPluginCompat = $derived(pluginCompat ?? live.pluginCompat);
  const effSpaceBreakdown = $derived(spaceBreakdown ?? live.spaceBreakdown);
  const effDiskHeadroom = $derived(diskHeadroom ?? live.diskHeadroom);
  const effActiveWork = $derived(activeWorkItems ?? live.activeWorkItems);
  const effCheckpoint = $derived(restoredCheckpoint ?? live.restoredCheckpoint);
  const effBandwidthCap = $derived(live.bandwidthCap ?? bandwidthCap);
  const effRestartDeferral = $derived(live.restartDeferral ?? restartDeferral);
  const effFailureHistory = $derived(failureHistory ?? live.failureHistory);
  const effNotesMarkdown = $derived(releaseNotesMarkdown || live.notesMarkdown);
  const effEnabledModules = $derived(enabledModules ?? live.enabledModules);
  const effRemoteMismatch = $derived(remoteMismatch ?? live.remoteMismatch);
  const effReconnectSummary = $derived(reconnectSummary ?? live.reconnectSummary);
  const effCpuSplit = $derived(cpuSplit ?? live.cpuSplit);
  const effViewMemory = $derived(viewMemory.length > 0 ? viewMemory : live.viewMemory);
  const effUpgradeLatency = $derived(upgradeLatency ?? live.upgradeLatency);
  const effStorageSplit = $derived(storageSplit ?? live.storageSplit);
  const effOptIn = $derived(live.optIn ?? diagnosticsOptIn);

  const lockDetail = $derived(lockDiagnosisDetail(effDaemonReport));
  const sidecarDetail = $derived(staleSidecarDetail(effDaemonReport));
  const quitDetail = $derived(quitBlockersDetail(effQuitBlockers));
  const effectiveCapKbps = $derived(effectiveBandwidthCapKbps(effBandwidthCap));
  const filteredNotes = $derived<ReleaseNoteItem[]>(
    effNotesMarkdown ? filterReleaseNotesByModules(effNotesMarkdown, effEnabledModules) : [],
  );

  const effComponents = $derived.by<ComponentHealthEntry[]>(() => {
    if (components.length > 0) return components;
    const out: ComponentHealthEntry[] = [];
    if (effDaemonReport) {
      out.push({
        component: 'daemon',
        status: effDaemonReport.healthy ? 'healthy' : 'offline',
        last_successful_contact_at: live.lastDaemonContactAt,
        detail: effDaemonReport.detail || (effDaemonReport.healthy ? 'ottod reachable' : 'ottod unreachable'),
      });
    }
    if (effDiskHeadroom) {
      out.push({
        component: 'disk_headroom',
        status: effDiskHeadroom.sufficient ? 'healthy' : 'degraded',
        last_successful_contact_at: Math.floor(Date.now() / 1000),
        detail: `${Math.round(effDiskHeadroom.available_bytes / (1024 * 1024))} MiB free (reserve ${Math.round(effDiskHeadroom.reserved_bytes / (1024 * 1024))} MiB)`,
      });
    }
    if (effFailureHistory && effFailureHistory.consecutive_failures > 0) {
      out.push({
        component: 'updater',
        status: 'degraded',
        // OT-38.27: report ONLY actual last successful updater contact (or null -> unknown),
        // NEVER `last_failed_at`.
        last_successful_contact_at: effFailureHistory.last_successful_contact_at ?? null,
        detail: effFailureHistory.explanation ?? 'Background update check error',
      });
    }
    return out;
  });

  const localSummary = $derived(
    buildLocalDiagnosticSummary({
      appVersion: effAppVersion,
      daemonVersion: effDaemonReport?.daemon_version ?? null,
      components: effComponents,
    }),
  );

  async function recoverWindows(): Promise<void> {
    if (recoveringWindows) return;
    recoveringWindows = true;
    try {
      const report = await desktopStartup.recoverOffscreenWindows();
      if (report) lastWindowRecovery = report;
    } finally {
      recoveringWindows = false;
    }
  }

  async function selectCallCap(event: Event): Promise<void> {
    const val = Number((event.currentTarget as HTMLSelectElement).value);
    const nextCapKbps = Number.isFinite(val) && val > 0 ? val : 512;
    const next: BandwidthCapConfig = {
      ...effBandwidthCap,
      active_call_kbps: nextCapKbps,
    };
    live.bandwidthCap = next;
    onChangeBandwidthCap?.(next);
    // OT-38.12: send ONLY the changed user preference (`manual_kbps`, `active_call_kbps`),
    // keeping transient `active_call` room state host-owned, and hydrate the authoritative reply.
    const updated = await desktopUpdatePolicy.setBandwidthCap({
      manual_kbps: effBandwidthCap.manual_kbps,
      active_call_kbps: nextCapKbps,
    }).catch(() => null);
    if (updated?.bandwidth_cap) {
      live.bandwidthCap = updated.bandwidth_cap;
    }
  }

  async function handleDeferRestart(hours: number | null): Promise<void> {
    if (actionBusy) return;
    actionBusy = true;
    try {
      onDeferRestart?.(hours);
      const ver = hours != null ? (live.targetVersion || effAppVersion) : null;
      const updated = await desktopUpdatePolicy.deferRestart(ver, hours, hours != null ? 'for_hours' : null);
      if (updated) {
        live.restartDeferral = updated.restart_deferral ?? null;
      } else if (hours == null) {
        live.restartDeferral = null;
      }
    } finally {
      actionBusy = false;
    }
  }

  async function dismissCheckpoint(): Promise<void> {
    await desktopUpdatePolicy.resultSeen().catch(() => null);
    live.restoredCheckpoint = null;
  }

  async function toggleOptIn(event: Event): Promise<void> {
    const checked = (event.currentTarget as HTMLInputElement).checked;
    live.optIn = checked;
    bundleFeedback = '';
    onToggleDiagnosticsOptIn?.(checked);
    await desktopStartup.setDiagnosticsOptIn(checked).catch(() => null);
  }

  async function exportStartupBundle(): Promise<void> {
    bundleFeedback = '';
    try {
      const bundle = await desktopStartup.diagnosticsBundle();
      if (!bundle) {
        bundleFeedback = 'Available inside the Otto desktop app.';
        return;
      }
      await copyWithToast(JSON.stringify(bundle, null, 2), 'startup diagnostics bundle');
      bundleFeedback = 'Copied content-free startup bundle.';
    } catch (e) {
      bundleFeedback = e instanceof Error ? e.message : 'Enable startup diagnostics opt-in first.';
    }
  }

  function openReleaseNote(note: ReleaseNoteItem): void {
    const destination = resolveNoteDestination(note);
    if (onNavigate) {
      onNavigate(destination, note.command_id, note.setting_key);
      return;
    }
    void openInOtto(destination).catch(() => {});
  }

  async function copyRedactedSummary(): Promise<void> {
    await copyWithToast(formatDiagnosticSummaryText(localSummary), 'diagnostic summary');
  }

  function compatTone(status: string): BadgeTone {
    if (status === 'compatible') return 'ok';
    if (status === 'needs_update') return 'warn';
    if (status === 'incompatible') return 'bad';
    return 'neutral';
  }
</script>

<section class="dr-panel" aria-label="Desktop reliability and diagnostics">
  <div class="dr-grid">
    <!-- Startup & Launch Profiling (OT-38.04, OT-38.05, OT-38.06, OT-38.07, OT-38.20) -->
    <article class="dr-card">
      <header class="dr-head">
        <h3 class="dr-title">Startup &amp; Windows</h3>
        {#if effStartupSummary?.indexing_state}
          <Badge
            tone={effStartupSummary.indexing_state === 'released' ? 'ok' : 'info'}
            label={`Indexing: ${effStartupSummary.indexing_state.replaceAll('_', ' ')}`}
          />
        {/if}
      </header>

      {#if effStartupSummary}
        <dl class="dr-kv">
          <div class="dr-kv-row">
            <dt>Cold launch</dt>
            <dd class="dr-mono">{effStartupSummary.cold_launch_ms != null ? `${effStartupSummary.cold_launch_ms} ms` : 'Pending'}</dd>
          </div>
          <div class="dr-kv-row">
            <dt>Window reopens</dt>
            <dd class="dr-mono">
              {plural(effStartupSummary.reopen_count, 'reopen')}{effStartupSummary.last_reopen_ms != null ? ` · last ${effStartupSummary.last_reopen_ms} ms` : ''}
            </dd>
          </div>
          {#if effStartupSummary.delayed_reason}
            <div class="dr-kv-row">
              <dt>Slowest phase</dt>
              <dd class="dr-warn-text">{effStartupSummary.delayed_reason}</dd>
            </div>
          {/if}
        </dl>
      {:else}
        <p class="dr-muted">Startup phase metrics appear after launch completes.</p>
      {/if}

      <div class="dr-actions">
        <button class="btn small" onclick={() => void recoverWindows()} disabled={recoveringWindows}>
          {recoveringWindows ? 'Recovering…' : 'Recover off-screen windows'}
        </button>
        {#if lastWindowRecovery}
          <span class="dr-muted">
            Recovered {plural(lastWindowRecovery.recovered.length, 'window')} across {plural(lastWindowRecovery.display_count, 'display')}.
          </span>
        {/if}
      </div>
    </article>

    <!-- Daemon, Lock, Sidecar, Remote Version, Headroom & Quit Blockers (OT-38.01, OT-38.03, OT-38.08..10, OT-38.19) -->
    <article class="dr-card">
      <header class="dr-head">
        <h3 class="dr-title">Daemon &amp; Lifecycle Health</h3>
        <Badge
          tone={effDaemonReport?.healthy ? 'ok' : 'warn'}
          label={effDaemonReport?.healthy ? 'Daemon healthy' : 'Attention needed'}
          dot
        />
      </header>

      <div class="dr-stack">
        {#if lockDetail}
          <p class="dr-warn-text">{lockDetail}</p>
        {/if}
        {#if sidecarDetail}
          <p class="dr-warn-text">{sidecarDetail}</p>
        {/if}
        {#if effRemoteMismatch}
          <p class={effRemoteMismatch.severity === 'breaking' ? 'dr-danger-text' : 'dr-warn-text'}>
            {effRemoteMismatch.detail} {effRemoteMismatch.action}
          </p>
        {/if}
        {#if effDiskHeadroom}
          <div class="dr-subbox">
            <div class="dr-subhead">
              <span>Draft &amp; WAL Disk Reserve</span>
              <Badge
                tone={effDiskHeadroom.sufficient ? 'ok' : 'bad'}
                label={effDiskHeadroom.sufficient ? 'Protected' : 'Low headroom'}
              />
            </div>
            <p class="dr-muted">
              {formatGiB(effDiskHeadroom.available_bytes)} free · {formatGiB(effDiskHeadroom.reserved_bytes)} reserved for drafts and local state.
            </p>
            {#if effActiveWork.length > 0}
              <ul class="dr-list" aria-label="Live unsaved work">
                {#each effActiveWork as item (item.id)}
                  <li class="dr-list-row">
                    <span>{item.label}</span>
                    <Badge
                      tone={item.checkpointed ? 'ok' : 'warn'}
                      label={item.checkpointed ? 'saved' : 'unsaved'}
                    />
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {:else if effActiveWork.length > 0}
          <div class="dr-subbox">
            <div class="dr-subhead">
              <span>Live Unsaved Work</span>
              <Badge tone="warn" label={plural(effActiveWork.length, 'active item')} />
            </div>
            <ul class="dr-list" aria-label="Live unsaved work">
              {#each effActiveWork as item (item.id)}
                <li class="dr-list-row">
                  <span>{item.label}</span>
                  <Badge tone={item.checkpointed ? 'ok' : 'warn'} label={item.checkpointed ? 'saved' : 'unsaved'} />
                </li>
              {/each}
            </ul>
          </div>
        {/if}
        {#if effCheckpoint}
          <div class="dr-subbox">
            <div class="dr-subhead">
              <span>Restored Pre-Update Tasks ({effCheckpoint.from_version} → {effCheckpoint.to_version})</span>
              <button class="btn small ghost" onclick={() => void dismissCheckpoint()}>Dismiss</button>
            </div>
            <ul class="dr-list">
              {#each effCheckpoint.items as item (item.id)}
                <li class="dr-list-row">
                  <span>{item.label}</span>
                  <Badge tone={item.checkpointed ? 'ok' : 'info'} label={item.checkpointed ? 'checkpointed' : item.disposition} />
                </li>
              {/each}
            </ul>
          </div>
        {/if}
        {#if quitDetail}
          <p class="dr-warn-text">Quit blocked: {quitDetail}</p>
        {:else}
          <p class="dr-muted">No background work is blocking normal quit.</p>
        {/if}
      </div>
    </article>

    <!-- Updater Readiness: Plugins, Bandwidth Cap, Space Breakdown, Deferrals, Failures (OT-38.11..17) -->
    <article class="dr-card dr-span-2">
      <header class="dr-head">
        <h3 class="dr-title">Update Reliability &amp; Policy</h3>
        {#if effectiveCapKbps != null}
          <Badge tone="info" label={`Cap: ${effectiveCapKbps} KiB/s`} />
        {:else}
          <Badge tone="neutral" label="Uncapped" />
        {/if}
      </header>

      <div class="dr-controls">
        <label class="dr-field">
          <span>Active-call download cap</span>
          <select class="dr-select" value={effBandwidthCap.active_call_kbps} onchange={selectCallCap}>
            {#each BANDWIDTH_CAP_PRESETS_KBPS as preset (preset)}
              <option value={preset}>{preset} KiB/s</option>
            {/each}
          </select>
        </label>

        {#if effRestartDeferral}
          <div class="dr-inline">
            <span class="dr-muted">Restart deferred for v{effRestartDeferral.version}.</span>
            <button class="btn small" onclick={() => void handleDeferRestart(null)} disabled={actionBusy}>
              Clear deferral
            </button>
          </div>
        {:else}
          <button class="btn small" onclick={() => void handleDeferRestart(4)} disabled={actionBusy}>
            Defer restart 4 h
          </button>
        {/if}
      </div>

      {#if effSpaceBreakdown}
        <div class="dr-subbox">
          <div class="dr-subhead">
            <span>Staging &amp; Rollback Disk Space</span>
            {#if !effSpaceBreakdown.capacity_known}
              <Badge tone="warn" label="Unknown capacity" />
            {:else}
              <Badge
                tone={effSpaceBreakdown.sufficient ? 'ok' : 'bad'}
                label={effSpaceBreakdown.sufficient ? 'Sufficient' : `Short ${formatGiB(effSpaceBreakdown.shortfall_bytes)}`}
              />
            {/if}
          </div>
          <p class="dr-muted">{effSpaceBreakdown.summary}</p>
        </div>
      {/if}

      {#if effFailureHistory && effFailureHistory.consecutive_failures > 0 && effFailureHistory.explanation}
        <div class="dr-subbox dr-subbox-warn">
          <p class="dr-warn-text">{effFailureHistory.explanation}</p>
          {#if effFailureHistory.remediation}
            <p class="dr-muted">{effFailureHistory.remediation}</p>
          {/if}
        </div>
      {/if}

      {#if effPluginCompat && effPluginCompat.plugins.length > 0}
        <div class="dr-subbox">
          <div class="dr-subhead">
            <span>Installed Plugin Compatibility (Otto {effPluginCompat.target_version})</span>
            <Badge
              tone={effPluginCompat.safe_to_update ? 'ok' : 'bad'}
              label={effPluginCompat.safe_to_update ? 'Ready' : `${plural(effPluginCompat.incompatible_count, 'conflict')}`}
            />
          </div>
          <ul class="dr-list">
            {#each effPluginCompat.plugins as p (p.id)}
              <li class="dr-list-row">
                <span>{p.name} <span class="dr-mono">v{p.version}</span></span>
                <Badge tone={compatTone(p.status)} label={p.status.replaceAll('_', ' ')} />
              </li>
            {/each}
          </ul>
        </div>
      {/if}

      {#if filteredNotes.length > 0}
        <div class="dr-subbox">
          <div class="dr-subhead">
            <span>Relevant Release Notes</span>
            <span class="dr-muted">{plural(filteredNotes.length, 'change')}</span>
          </div>
          <ul class="dr-list">
            {#each filteredNotes as note (note.module + ':' + note.title)}
              <li class="dr-list-row">
                <div class="dr-note-text">
                  <strong>{note.title}</strong>
                  <span class="dr-muted">{note.summary}</span>
                </div>
                <button class="btn small" onclick={() => openReleaseNote(note)}>
                  Open {note.module}
                </button>
              </li>
            {/each}
          </ul>
        </div>
      {/if}
    </article>

    <!-- Resource Attribution, Reconnects, Memory Growth, Upgrade Latency & Storage Split (OT-38.21..24, OT-38.28) -->
    <DesktopResourceSplitCard
      cpuSplit={effCpuSplit}
      reconnectSummary={effReconnectSummary}
      storageSplit={effStorageSplit}
      upgradeLatency={effUpgradeLatency}
      viewMemory={effViewMemory}
    />

    <!-- Local Diagnostic Summary & Redaction Preview (OT-38.18, OT-38.27) -->
    <DesktopLocalDiagnosticsCard
      {localSummary}
      optIn={effOptIn}
      {bundleFeedback}
      onToggleOptIn={(e) => void toggleOptIn(e)}
      onCopyRedactedSummary={() => void copyRedactedSummary()}
      onExportStartupBundle={() => void exportStartupBundle()}
    />
  </div>
</section>

<style>
  .dr-panel {
    display: flex;
    flex-direction: column;
    gap: 12px;
    color: var(--text);
  }
  .dr-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: 12px;
  }
  .dr-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-block: 12px;
    padding-inline: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .dr-span-2 {
    grid-column: 1 / -1;
  }
  .dr-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .dr-title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .dr-kv {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-kv-row {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .dr-kv-row dt {
    color: var(--text-dim);
  }
  .dr-kv-row dd {
    margin: 0;
    text-align: end;
  }
  .dr-stack {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .dr-field {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dr-select {
    padding-block: 4px;
    padding-inline: 8px;
    font-size: var(--fs-s);
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .dr-inline {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .dr-subbox {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 8px;
    padding-inline: 10px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .dr-subbox-warn {
    border-inline-start: 2px solid var(--warning);
  }
  .dr-subhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .dr-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-list-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .dr-note-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .dr-note-text strong {
    font-weight: 600;
  }
  .dr-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .dr-muted {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dr-warn-text {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .dr-danger-text {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .dr-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
</style>
