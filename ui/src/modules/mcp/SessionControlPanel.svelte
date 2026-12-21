<script lang="ts">
  // Session & client governance panel:
  // - Control-plane settings reload scope matrix (OT-24.12)
  // - Sessions still using a previous configuration revision (OT-24.14)
  // - Recent tool health by client transport (OT-24.20)
  // - Helper exit vs lost daemon reachability diagnosis (OT-24.21)
  // - Paired computer certificate rotation impact preview (OT-24.22)
  // - External client manual update inventory (OT-24.23)
  import { auth } from '../../lib/stores/auth.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import { transportLabel } from './clientVerification';
  import {
    CONTROL_PLANE_SETTINGS_MATRIX,
    probeAndDiagnoseConnectivity,
    reloadScopeBadge,
    transportHealthBadge,
    type CertRotationImpactPreview,
    type ConnectivityDiagnosis,
    type ControlPlaneSettingSpec,
    type ExternalClientEntry,
    type ObservedHelperStatus,
    type StaleSessionReport,
    type TransportHealthBucket,
  } from './sessionControl';

  interface Props {
    refreshKey?: number;
  }
  let { refreshKey = 0 }: Props = $props();

  let open = $state(false);
  let settingsMatrix = $state.raw<ControlPlaneSettingSpec[]>(CONTROL_PLANE_SETTINGS_MATRIX);
  let staleReport = $state.raw<StaleSessionReport | null>(null);
  let transportHealth = $state.raw<TransportHealthBucket[]>([]);
  let observedHelpers = $state.raw<ObservedHelperStatus[]>([]);
  let selectedHelperLeaseId = $state('');
  let externalClients = $state.raw<ExternalClientEntry[]>([]);
  let pairedTargets = $state.raw<string[]>([]);
  let selectedPeer = $state('all');
  let currentFingerprint = $state('');
  let nextFingerprint = $state('');
  let certPreview = $state.raw<CertRotationImpactPreview | null>(null);
  let connectivityDiag = $state.raw<ConnectivityDiagnosis | null>(null);
  let diagTransport = $state<'local_stdio' | 'direct_http' | 'paired_remote'>('local_stdio');
  const matchingHelpers = $derived(
    observedHelpers.filter((h) => h.owner_id === auth.me?.id && h.transport === diagTransport),
  );

  function resetHelperSelection() {
    selectedHelperLeaseId = '';
    diagHelperExitCode = '';
    connectivityDiag = null;
  }

  let diagToolName = $state('otto.list_workspaces');
  let diagHelperExitCode = $state('');
  let graceSecs = $state(300);
  let busy = $state(false);

  async function load(owner: string | undefined): Promise<void> {
    if (!open) return;
    try {
      const [settingsRes, staleRes, healthRes, invRes, verRes] = await Promise.all([
        mcpCpExtraApi.settingsSessionImpact().catch(() => null),
        mcpCpExtraApi.staleSessions().catch(() => null),
        mcpCpExtraApi.transportHealth().catch(() => null),
        mcpCpExtraApi.externalClientInventory().catch(() => null),
        mcpCpExtraApi.clientVerifications().catch(() => null),
      ]);
      if (owner !== auth.me?.id) return;
      if (settingsRes?.settings?.length) settingsMatrix = settingsRes.settings;
      if (staleRes) staleReport = staleRes;
      if (healthRes) transportHealth = healthRes.transports;
      observedHelpers = Array.isArray(healthRes?.helpers) ? healthRes.helpers : [];
      if (invRes) externalClients = invRes.clients;
      const peers = new Set<string>();
      for (const c of verRes?.clients ?? []) {
        if (c.transport === 'paired_remote') peers.add(c.peer_label ?? c.client_name);
      }
      for (const e of invRes?.clients ?? []) {
        if (e.transport === 'paired_remote') peers.add(e.config_path || e.client_name);
      }
      pairedTargets = [...peers].sort();
      // If all daemon endpoints failed, run local connectivity diagnosis immediately (OT-24.21).
      if (!settingsRes && !staleRes && !healthRes && !invRes) {
        connectivityDiag = await probeAndDiagnoseConnectivity({
          transport: diagTransport,
          toolName: diagToolName || 'mcp_control_plane',
          checkDaemonHealth: () => mcpCpExtraApi.daemonHealthOk(),
        });
      }
    } catch {
      connectivityDiag = await probeAndDiagnoseConnectivity({
        transport: diagTransport,
        toolName: diagToolName || 'mcp_control_plane',
        checkDaemonHealth: () => mcpCpExtraApi.daemonHealthOk(),
      });
    }
  }

  $effect(() => {
    void auth.me?.id;
    observedHelpers = [];
    resetHelperSelection();
  });

  $effect(() => {
    void refreshKey;
    void open;
    void load(auth.me?.id);
  });

  async function runConnectivityDiagnosis(): Promise<void> {
    busy = true;
    try {
      const parsedExit = diagHelperExitCode.trim() ? Number.parseInt(diagHelperExitCode.trim(), 10) : null;
      const owner = auth.me?.id;
      const result = await probeAndDiagnoseConnectivity({
        transport: diagTransport,
        toolName: diagToolName.trim() || 'otto.list_workspaces',
        helperLeaseId: selectedHelperLeaseId || null,
        helperExitCode: Number.isFinite(parsedExit) ? parsedExit : null,
        errorMessage: Number.isFinite(parsedExit) ? `helper process exited with code ${parsedExit}` : null,
        checkDaemonHealth: () => mcpCpExtraApi.daemonHealthOk(),
        remoteDiagnose: (sig) => mcpCpExtraApi.diagnoseConnectivity(sig),
      });
      if (owner === auth.me?.id) connectivityDiag = result;
    } finally {
      busy = false;
    }
  }

  async function runCertPreview(): Promise<void> {
    busy = true;
    try {
      certPreview = await mcpCpExtraApi.previewCertRotation({
        target_peer: selectedPeer === 'all' ? null : selectedPeer,
        current_fingerprint: currentFingerprint.trim(),
        next_fingerprint: nextFingerprint.trim(),
        grace_window_secs: Math.max(0, Math.round(graceSecs)),
        confirmed: false,
      });
    } catch (e) {
      toastError('Couldn’t preview certificate rotation', e);
    } finally {
      busy = false;
    }
  }

  async function ackExternal(clientId: string): Promise<void> {
    busy = true;
    try {
      const updated = await mcpCpExtraApi.ackExternalClient(clientId);
      externalClients = externalClients.map((c) => (c.client_id === updated.client_id ? updated : c));
      toasts.success('Marked client updated', updated.client_name);
    } catch (e) {
      toastError('Couldn’t update client inventory', e);
    } finally {
      busy = false;
    }
  }

  const pendingManualCount = $derived(externalClients.filter((c) => c.needs_manual_update).length);
</script>

<details bind:open class="sc-panel" data-testid="mcp-session-control">
  <summary class="sc-summary">
    <span>Session reload rules, transport health, certificate rotation &amp; external clients</span>
    <span class="sc-badges">
      {#if staleReport && staleReport.stale_count > 0}
        <Badge tone="warn" label={`${staleReport.stale_count} stale session(s)`} />
      {/if}
      {#if pendingManualCount > 0}
        <Badge tone="warn" label={`${pendingManualCount} manual update(s)`} />
      {/if}
    </span>
  </summary>

  <div class="sc-body">
    <div class="sc-section" data-testid="mcp-transport-health">
      <h5 class="sc-heading">Recent tool health by client transport</h5>
      {#if transportHealth.length === 0}
        <p class="sc-dim">No recent client transport samples yet.</p>
      {:else}
        <div class="sc-grid">
          {#each transportHealth as bucket (bucket.transport)}
            {@const badge = transportHealthBadge(bucket.health_status)}
            <div class="sc-card">
              <div class="sc-card-head">
                <strong>{transportLabel(bucket.transport)}</strong>
                <Badge tone={badge.tone} label={badge.label} dot />
              </div>
              <p class="sc-metric">
                {bucket.executed_calls} executed · {bucket.success_rate_pct}% ok · p95 {bucket.p95_latency_ms}ms · {bucket.refused_calls} refused
              </p>
              {#if bucket.recent_errors.length > 0}
                <p class="sc-err">{bucket.recent_errors[0]}</p>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>

    <div class="sc-section" data-testid="mcp-stale-sessions">
      <div class="sc-head-row">
        <h5 class="sc-heading">Sessions on previous configuration revision</h5>
        {#if staleReport}
          <Badge tone="neutral" label={`Current rev ${staleReport.current_revision}`} />
        {/if}
      </div>
      {#if !staleReport || staleReport.tracking_status === 'unavailable'}
        <p class="sc-dim">Session revision tracking is currently unavailable (daemon unreachable or not loaded).</p>
      {:else if staleReport.active_sessions_total === 0}
        <p class="sc-dim">No active MCP client sessions observed yet on revision {staleReport.current_revision}.</p>
      {:else if staleReport.stale_sessions.length === 0}
        <p class="sc-dim">All {staleReport.active_sessions_total} active client session(s) are on revision {staleReport.current_revision}.</p>
      {:else}
        <ul class="sc-list">
          {#each staleReport.stale_sessions as entry (entry.session.session_id)}
            <li class="sc-row">
              <code>{entry.session.client_name}</code>
              <Badge tone="warn" label={`rev ${entry.session.config_revision} (−${entry.revisions_behind})`} />
              <span class="sc-dim">
                {entry.requires_restart ? 'New session needed for updated surface' : 'Policy rules still live'}
              </span>
            </li>
          {/each}
        </ul>
      {/if}
    </div>

    <div class="sc-section" data-testid="mcp-settings-reload-scope">
      <h5 class="sc-heading">Which control-plane settings need a new client session</h5>
      <ul class="sc-list">
        {#each settingsMatrix as spec (spec.key)}
          {@const sb = reloadScopeBadge(spec.scope)}
          <li class="sc-row">
            <Badge tone={sb.tone} label={sb.label} />
            <strong>{spec.label}</strong>
            <span class="sc-dim">{spec.summary}</span>
          </li>
        {/each}
      </ul>
    </div>

    <div class="sc-section" data-testid="mcp-connectivity-diagnosis">
      <h5 class="sc-heading">Helper vs daemon connectivity diagnosis</h5>
      <div class="sc-inline">
        <label class="sc-field">
          <span>Client transport</span>
          <select class="input" bind:value={diagTransport} disabled={busy} onchange={resetHelperSelection} aria-label="Connectivity diagnosis transport">
            <option value="local_stdio">Local stdio helper</option>
            <option value="paired_remote">Paired remote Mac</option>
            <option value="direct_http">Direct HTTP</option>
          </select>
        </label>
        {#if matchingHelpers.length || selectedHelperLeaseId}
          <label class="sc-field">
            <span>Helper process</span>
            <select
              class="input"
              bind:value={selectedHelperLeaseId}
              aria-label="Helper process lease"
              disabled={busy}
              onchange={() => { diagHelperExitCode = ''; connectivityDiag = null; }}
            >
              <option value="">Automatic (one process only)</option>
              {#if selectedHelperLeaseId && !matchingHelpers.some((h) => h.helper_lease_id === selectedHelperLeaseId)}
                <option value={selectedHelperLeaseId}>Selected process unavailable</option>
              {/if}
              {#each matchingHelpers as h (h.helper_lease_id)}
                <option value={h.helper_lease_id}>{h.client_name} · {h.helper_lease_id.slice(-8)}</option>
              {/each}
            </select>
          </label>
        {/if}
        <label class="sc-field">
          <span>Observed helper exit code (optional)</span>
          <input
            class="input"
            type="text"
            dir="ltr"
            bind:value={diagHelperExitCode}
            disabled={busy}
            placeholder="e.g. 137"
            aria-label="Observed helper exit code"
          />
        </label>
        <button type="button" class="btn small" disabled={busy} onclick={() => void runConnectivityDiagnosis()}>
          Diagnose connectivity
        </button>
      </div>
      {#if connectivityDiag}
        <div class="sc-card" data-testid="mcp-connectivity-diagnosis-result">
          <div class="sc-card-head">
            <Badge
              tone={
                connectivityDiag.cause === 'healthy'
                  ? 'ok'
                  : connectivityDiag.cause === 'policy_refused' ||
                      connectivityDiag.cause === 'helper_state_unknown'
                    ? 'warn'
                    : 'bad'
              }
              label={connectivityDiag.cause}
              dot
            />
            <strong>{connectivityDiag.title}</strong>
          </div>
          <p class="sc-dim">{connectivityDiag.explanation}</p>
          {#if connectivityDiag.next_steps.length > 0}
            <ul class="sc-list">
              {#each connectivityDiag.next_steps as step (step)}
                <li class="sc-dim">{step}</li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>

    <div class="sc-section" data-testid="mcp-cert-rotation-preview">
      <h5 class="sc-heading">Paired computer certificate rotation preview</h5>
      <div class="sc-inline">
        <label class="sc-field">
          <span>Target paired computer</span>
          <select class="input" bind:value={selectedPeer} aria-label="Target paired computer">
            <option value="all">All stored paired computers ({pairedTargets.length})</option>
            {#each pairedTargets as peer (peer)}
              <option value={peer}>{peer}</option>
            {/each}
          </select>
        </label>
        <label class="sc-field">
          <span>Current SHA-256 fingerprint (blank = host cert)</span>
          <input
            class="input"
            type="text"
            dir="ltr"
            bind:value={currentFingerprint}
            placeholder="sha256:..."
            aria-label="Current host certificate fingerprint"
          />
        </label>
        <label class="sc-field">
          <span>Proposed SHA-256 fingerprint</span>
          <input
            class="input"
            type="text"
            dir="ltr"
            bind:value={nextFingerprint}
            placeholder="sha256:..."
            aria-label="Proposed new certificate fingerprint"
          />
        </label>
        <label class="sc-field">
          <span>Grace window (seconds)</span>
          <input
            class="input"
            type="number"
            min="0"
            step="30"
            bind:value={graceSecs}
            aria-label="Certificate rotation grace window seconds"
          />
        </label>
        <button type="button" class="btn small" disabled={busy} onclick={() => void runCertPreview()}>
          Preview rotation impact
        </button>
      </div>
      {#if certPreview}
        <div class="sc-card">
          <div class="sc-card-head">
            <Badge
              tone={certPreview.decision === 'preview' ? 'info' : 'bad'}
              label={certPreview.decision === 'refused_unconfirmed'
                ? 'Refused without confirmation'
                : certPreview.decision === 'unknown_target'
                  ? 'Unknown paired target'
                  : certPreview.decision === 'unknown_fingerprint'
                    ? 'Fingerprint required'
                    : 'Dry-run preview'}
            />
            <span class="sc-dim">{certPreview.summary}</span>
          </div>
          {#if certPreview.clients.length > 0}
            <ul class="sc-list">
              {#each certPreview.clients as item (item.client_id)}
                <li class="sc-row">
                  <Badge
                    tone={item.impact === 'will_disconnect' || item.impact === 'offline_will_fail_reconnect'
                      ? 'bad'
                      : item.impact === 'grace_overlap'
                        ? 'warn'
                        : 'ok'}
                    label={item.impact}
                  />
                  <strong>{item.client_name}</strong>
                  {#if item.peer_online === false && item.transport === 'paired_remote'}
                    <Badge tone="warn" label="Offline peer" />
                  {/if}
                  <span class="sc-dim">{item.action_required}</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>

    <div class="sc-section" data-testid="mcp-external-inventory">
      <h5 class="sc-heading">Externally configured clients needing manual updates</h5>
      {#if externalClients.length === 0}
        <p class="sc-dim">No externally managed client configs recorded yet.</p>
      {:else}
        <ul class="sc-list">
          {#each externalClients as c (c.client_id)}
            <li class="sc-row">
              <Badge tone={c.needs_manual_update ? 'warn' : 'ok'} label={c.needs_manual_update ? 'Manual update needed' : 'Up to date'} dot />
              <strong>{c.client_name}</strong>
              <code class="sc-path">{c.config_path}</code>
              {#if c.needs_manual_update}
                <button type="button" class="btn small" disabled={busy} onclick={() => void ackExternal(c.client_id)}>
                  Mark updated
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  </div>
</details>

<style>
  .sc-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-2) var(--sp-3);
  }
  .sc-summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    cursor: pointer;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
    padding-block: var(--sp-1);
  }
  .sc-badges {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-1);
  }
  .sc-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding-block-start: var(--sp-3);
  }
  .sc-section {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .sc-head-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .sc-heading {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .sc-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
    gap: var(--sp-2);
  }
  .sc-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-xs);
  }
  .sc-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .sc-card-head strong,
  .sc-row strong {
    font-weight: 600;
    color: var(--text);
  }
  .sc-metric {
    margin: 0;
    font-variant-numeric: tabular-nums;
    color: var(--text);
  }
  .sc-err {
    margin: 0;
    color: var(--danger);
  }
  .sc-dim {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sc-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .sc-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    padding-block: 2px;
  }
  .sc-inline {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--sp-2);
  }
  .sc-field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sc-path,
  code {
    font-family: var(--font-mono);
  }
</style>
