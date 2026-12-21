<script lang="ts">
  import { getCollator } from '../../lib/intlCache';
  const DAEMON_COLLATOR = getCollator();
  import { announce, announceShown } from '../../lib/announce.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { sectionLabel } from './sections';
  import { settingsSaveErrorText } from './ownerOnly';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Daemon settings (root): network listener toggle + port, log path display.
  import { api } from '../../lib/api/client';
  import { settingsUi } from './settingsUiState.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { confirmer } from '../../lib/confirm.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { DEFAULT_MANUAL_GRACE_SECS, formatGrace, policyFromSettings } from '../../lib/idleSuspend';
  import { idleSuspend } from '../../lib/stores/idleSuspend.svelte';
  import {
    exemptCandidates,
    readExempt,
    sameExempt,
    sandboxBody,
    type ProcessSandbox,
  } from './sandboxExempt';
  import { archiveDaysFrom, archiveDaysError } from './sessionArchive';
  import MachineResources from './MachineResources.svelte';
  import { machineStatus } from './machineStatus.svelte';
  import { machineBody, machineFormErrors, machineFormFrom, sameMachineForm } from './machineSettings';
  import ListenerIdentity from './ListenerIdentity.svelte';
  import { daemonStatus } from './daemonStatus.svelte';
  import { canRestartDaemon, restartDaemonNow } from './daemonRestart';
  import { copyWithToast } from '../../lib/clipboard';
  import { isForeground } from '../../lib/stores/sessionBuckets';
  import { termSessionP5 } from '../../lib/components/termSessionP5Registry';
  import type { Session } from '../../lib/api/types';
  import type { IdlePolicySpec, IdlePolicyTabCandidate } from '../../lib/idlePolicyPreview';
  import IdlePolicyPreviewModal from '../../lib/components/IdlePolicyPreviewModal.svelte';

  interface NetworkListener {
    enabled: boolean;
    port: number;
  }

  let loading = $state(true);
  // A failed load shows inline with Retry — never the form with its defaults
  // (listener off, sandbox off) dressed up as the real settings, one Save away
  // from writing them back.
  let loadError = $state('');
  let saving = $state(false);
  let enabled = $state(false);
  let port = $state(7701);
  let sandboxEnabled = $state(false);
  let sandboxNetwork = $state<'full' | 'loopback' | 'none'>('full');
  // Providers that run unconfined while the sandbox is on (`exempt_providers`).
  let sandboxExempt = $state.raw<string[]>([]);
  const sandboxExemptSet = $derived(new Set(sandboxExempt));
  // Last-saved values: the ONE Save (in the header) sends only the groups
  // that differ from these, and is disabled while nothing does.
  let savedListener = $state<NetworkListener>({ enabled: false, port: 7701 });
  // The stored value: keys this form doesn't edit (the legacy `providers`
  // list) survive a save.
  let sandboxStored: Partial<ProcessSandbox> = {};
  let savedSandbox = $state({ enabled: false, network: 'full', exempt: [] as string[] });
  const listenerDirty = $derived(enabled !== savedListener.enabled || port !== savedListener.port);
  const sandboxDirty = $derived(
    sandboxEnabled !== savedSandbox.enabled ||
      sandboxNetwork !== savedSandbox.network ||
      !sameExempt(sandboxExempt, savedSandbox.exempt),
  );
  // Session lifetime: `session_persistence` (sessions you start survive a
  // daemon restart, default on) and `manual_idle_suspend_secs` (quiet time
  // before a session you started is suspended; 0 = never, default 24 h).
  let persistEnabled = $state(true);
  let manualGrace = $state(DEFAULT_MANUAL_GRACE_SECS);
  // `session_auto_archive_days`: archive agent sessions idle this many days
  // (0 = never, the daemon default). Read by the daemon's hourly archiver.
  let archiveDays = $state(0);
  let savedSessions = $state({ persist: true, manualGrace: DEFAULT_MANUAL_GRACE_SECS, archiveDays: 0 });
  const sessionsDirty = $derived(
    persistEnabled !== savedSessions.persist ||
      manualGrace !== savedSessions.manualGrace ||
      archiveDays !== savedSessions.archiveDays,
  );
  const archiveError = $derived(archiveDaysError(archiveDays));
  // Machine resources (admission gate, build budget, background priority,
  // background auto-archive, low-disk warning): one form, the same Save.
  let machine = $state(machineFormFrom({}));
  let savedMachine = $state(machineFormFrom({}));
  const machineDirty = $derived(!sameMachineForm(machine, savedMachine));
  const machineErrors = $derived(machineFormErrors(machine));
  // The saved listener setting isn't what the running daemon has bound: it
  // is bound once, at start (`/security-posture` knows; this page is root).
  const restartPending = $derived(!!daemonStatus.posture?.network_listener_restart_required);
  /** Presets for the manual idle grace (seconds; 0 = never). A value set
   *  elsewhere (the API) that matches none is offered as-is. */
  const GRACE_PRESETS = [900, 1800, 3600, 4 * 3600, 8 * 3600, 86_400, 3 * 86_400, 7 * 86_400, 0];
  // Latest full settings object (the PUT response). Saves send ONLY the keys
  // they change: PUT /settings upserts exactly the keys in the body, so
  // spreading this page-load snapshot reverted keys written since (auto-update
  // last-run, MCP/PR-review settings, another window) and wrote false
  // skip-permissions / network-listener audit entries on every save.
  let allSettings: Record<string, unknown> = $state.raw({});
  let idlePreviewLoading = $state(false);
  let idlePreviewError = $state('');
  let idlePreviewOpen = $state(false);
  let idlePreviewTabs = $state.raw<IdlePolicyTabCandidate[]>([]);
  let idlePreviewCommitAfter = $state(false);
  const currentIdlePolicy = $derived<IdlePolicySpec>({
    manualGraceSecs: savedSessions.manualGrace,
    engineGraceSecs: policyFromSettings(allSettings).engineGraceSecs,
  });
  const nextIdlePolicy = $derived<IdlePolicySpec>({
    manualGraceSecs: manualGrace,
    engineGraceSecs: policyFromSettings(allSettings).engineGraceSecs,
  });
  function toTabCandidate(s: Session): IdlePolicyTabCandidate {
    const meta = (s.meta ?? {}) as Record<string, unknown>;
    const hold = termSessionP5.stayAwake(s.id);
    const origin = (meta.work as { origin?: unknown } | undefined)?.origin;
    const userStarted = isForeground(s) && (typeof origin !== 'string' || origin === 'manual');
    return {
      sessionId: s.id,
      name: s.title,
      status: s.status,
      watching: (s.viewers ?? 0) > 0,
      userStarted,
      lastActiveAtMs: Date.parse(s.last_active_at || s.created_at) || Date.now(),
      stayAwakeMode: meta.keep_alive === true ? 'pinned' : hold.mode,
    };
  }
  async function openIdlePolicyPreview(commitOnApply: boolean): Promise<void> {
    if (idlePreviewLoading || idlePreviewOpen || saving || confirming || destroyed) return;
    idlePreviewLoading = true;
    idlePreviewCommitAfter = commitOnApply;
    idlePreviewError = '';
    try {
      // The policy applies across workspaces. Shells and stopped PTYs cannot suspend.
      const sessions = await api.get<Session[]>('/sessions?archived=false');
      if (destroyed) return;
      idlePreviewTabs = sessions
        .filter((s) => s.kind === 'agent' && !s.archived && s.live !== false)
        .map(toTabCandidate);
      idlePreviewOpen = true;
    } catch (error) {
      if (!destroyed) idlePreviewError = loadErrorText(error);
    } finally {
      idlePreviewLoading = false;
    }
  }
  async function confirmIdlePolicyPreview(confirmed: IdlePolicySpec): Promise<void> {
    if (!idlePreviewOpen || destroyed) return;
    manualGrace = confirmed.manualGraceSecs;
    const shouldSave = idlePreviewCommitAfter;
    idlePreviewOpen = false;
    idlePreviewCommitAfter = false;
    if (shouldSave) {
      await commitSave();
    }
  }
  const graceOptions = $derived(
    GRACE_PRESETS.includes(manualGrace) ? GRACE_PRESETS : [...GRACE_PRESETS.slice(0, -1), manualGrace, 0],
  );
  function graceLabel(secs: number): string {
    if (secs === 0) return 'Never';
    return secs === DEFAULT_MANUAL_GRACE_SECS ? `${formatGrace(secs)} (default)` : formatGrace(secs);
  }
  const dirty = $derived(listenerDirty || sandboxDirty || sessionsDirty || machineDirty);
  // The inputs' min/max are advisory only; an out-of-range or empty port would
  // be saved as-is (and an empty one silently falls back to the loopback port).
  const portValid = $derived(Number.isInteger(port) && port >= 1024 && port <= 65535);
  const portError = $derived(enabled && !portValid ? 'Enter a whole number from 1024 to 65535.' : '');
  /** Where the installed ottod writes its daily files (ottod config.rs; a dev
   *  daemon with OTTO_DATA_DIR logs elsewhere — Settings ▸ Logs shows that). */
  function openLogs(button: HTMLButtonElement): void {
    const pane = button.closest('.page-body');
    settingsUi.daemonLogOrigin = { top: pane?.scrollTop ?? 0, advanced: !!pane?.querySelector('details.advanced[open]') };
    router.go('settings/logs');
  }
  function restoreLogs(button: HTMLButtonElement): void {
    const from = settingsUi.daemonLogOrigin;
    if (!from) return;
    settingsUi.daemonLogOrigin = null;
    const pane = button.closest('.page-body');
    const details = pane?.querySelector<HTMLDetailsElement>('details.advanced');
    if (details) details.open = from.advanced;
    if (pane) pane.scrollTop = from.top;
    button.focus({ preventScroll: true });
    button.scrollIntoView({ block: 'nearest' });
  }
  const LOG_DIR = '~/Library/Logs/Otto/';
  const formError = $derived(portError || archiveError || Object.values(machineErrors)[0] || '');
  const exemptOptions = $derived(
    exemptCandidates(auth.meta?.providers ?? [], allSettings['providers'], sandboxExempt),
  );
  function setExempt(provider: string, unconfined: boolean): void {
    sandboxExempt = unconfined
      ? [...new Set([...sandboxExempt, provider])].sort((a, b) => DAEMON_COLLATOR.compare(a, b))
      : sandboxExempt.filter((p) => p !== provider);
  }

  $effect(() => {
    void load();
  });
  // An un-Saved listener/sandbox change would be dropped silently on leave.
  $effect(() => guardUnsaved(() => dirty, { what: 'the daemon settings' }));

  let loadSeq = 0;
  let confirming = $state(false);
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    loadSeq++;
  });

  async function load(): Promise<void> {
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof loadSeq === 'number' && seq !== loadSeq);
    loading = true;
    loadError = '';
    try {
      const next = await api.get<Record<string, unknown>>('/settings');
      if (stale()) return;
      allSettings = next;
      const nl = allSettings['network_listener'] as NetworkListener | undefined;
      if (nl) {
        enabled = nl.enabled;
        port = nl.port;
      }
      savedListener = { enabled, port };
      const sb = allSettings['process_sandbox'] as ProcessSandbox | undefined;
      sandboxStored = sb ? { ...sb } : {};
      if (sb) {
        sandboxEnabled = sb.enabled;
        sandboxNetwork = sb.network ?? 'full';
      }
      sandboxExempt = readExempt(sb);
      savedSandbox = { enabled: sandboxEnabled, network: sandboxNetwork, exempt: sandboxExempt };
      // Unset = the daemon default (on); only an explicit `false` turns it off.
      persistEnabled = allSettings['session_persistence'] !== false;
      manualGrace = policyFromSettings(allSettings).manualGraceSecs;
      archiveDays = archiveDaysFrom(allSettings);
      savedSessions = { persist: persistEnabled, manualGrace, archiveDays };
      machine = machineFormFrom(allSettings);
      savedMachine = machineFormFrom(allSettings);
      daemonStatus.refreshPosture(true);
    } catch (e) {
      if (!stale()) loadError = loadErrorText(e);
    } finally {
      if (!stale()) loading = false;
    }
  }

  async function save(): Promise<void> {
    if (idlePreviewLoading || idlePreviewOpen || saving || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || !dirty || formError) return;
    // OT-05.16: Always preview affected open tabs before persisting a changed
    // idle suspension grace window; cancellation skips the PUT completely.
    if (sessionsDirty && manualGrace !== savedSessions.manualGrace) {
      await openIdlePolicyPreview(true);
      return;
    }
    await commitSave();
  }

  async function commitSave(): Promise<void> {
    if (saving || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || !dirty || formError) return;
    // Exposing the daemon beyond this Mac is outward-facing: say where it
    // goes and who can reach it before writing it.
    if (listenerDirty && enabled && !savedListener.enabled) {
      if (typeof confirming === 'boolean') confirming = true;
      let ok = false;
      try {
        ok = await confirmer.ask(
          `After the daemon restarts, Otto's login page is served on https://0.0.0.0:${port} — anyone on your network can reach it. Only do this on a trusted network.`,
          { title: 'Expose Otto on your network?', confirmLabel: 'Enable listener', danger: true },
        );
      } finally {
        if (typeof confirming === 'boolean') confirming = false;
      }
      if (!ok || saving || (typeof destroyed === 'boolean' && destroyed) || !dirty || formError) return;
    }
    // Only the changed groups: an unchanged network_listener in the body would
    // still write a network-listener audit entry.
    const body: Record<string, unknown> = {};
    if (listenerDirty) body.network_listener = { enabled, port };
    const sandboxValue = sandboxBody(sandboxStored, sandboxEnabled, sandboxNetwork, sandboxExempt);
    if (sandboxDirty) body.process_sandbox = sandboxValue;
    if (sessionsDirty) {
      if (persistEnabled !== savedSessions.persist) body.session_persistence = persistEnabled;
      if (manualGrace !== savedSessions.manualGrace) body.manual_idle_suspend_secs = manualGrace;
      if (archiveDays !== savedSessions.archiveDays) body.session_auto_archive_days = archiveDays;
    }
    if (machineDirty) Object.assign(body, machineBody(machine, savedMachine));
    const saveListener = listenerDirty;
    const saveSandbox = sandboxDirty;
    const saveSessions = sessionsDirty;
    const savedArchiveBefore = savedSessions.archiveDays;
    const submittedListener = { enabled, port };
    const submittedSandbox = { enabled: sandboxEnabled, network: sandboxNetwork, exempt: [...sandboxExempt] };
    const submittedSessions = { persist: persistEnabled, manualGrace, archiveDays };
    const saveMachine = machineDirty;
    const submittedMachine = { ...machine };
    saving = true;
    try {
      const next = await api.put<Record<string, unknown>>('/settings', body);
      if (typeof loadSeq === 'number') loadSeq++;
      if (typeof loading === 'boolean') loading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      allSettings = next;
      const notes: string[] = [];
      if (saveListener) {
        savedListener = submittedListener;
        // Never set `auth.meta.network_listener` here: the status bar would
        // say "network" while only loopback is bound. Re-read /meta (the
        // saved value) and the posture (what is bound) instead — the bar then
        // shows "(after restart)" until a restart is observed.
        void auth.refreshMeta();
        daemonStatus.refreshPosture(true);
        // The listener is bound once at daemon start — say so rather than
        // claim a socket that isn't open yet.
        notes.push(
          submittedListener.enabled
            ? `https://0.0.0.0:${submittedListener.port} after the daemon restarts`
            : 'Loopback only after the daemon restarts',
        );
      }
      if (saveSandbox) {
        savedSandbox = submittedSandbox;
        sandboxStored = sandboxValue;
        const unconfined = submittedSandbox.exempt.length;
        notes.push(
          submittedSandbox.enabled
            ? `New sessions confined (network: ${submittedSandbox.network})` +
                (unconfined ? `, except ${submittedSandbox.exempt.join(', ')}` : '')
            : 'Sandbox off for new sessions',
        );
      }
      if (saveSessions) {
        savedSessions = submittedSessions;
        // The Agents panes' "suspends in …" hint reads this policy.
        idleSuspend.policy = policyFromSettings(allSettings);
        notes.push(
          submittedSessions.persist
            ? 'New sessions you start keep running across daemon restarts'
            : 'New sessions stop when the daemon restarts',
        );
        if (submittedSessions.archiveDays !== savedArchiveBefore) {
          notes.push(
            submittedSessions.archiveDays > 0
              ? `Agent sessions idle ${submittedSessions.archiveDays} ${submittedSessions.archiveDays === 1 ? 'day' : 'days'} are archived`
              : 'Sessions are never archived automatically',
          );
        }
      }
      if (saveMachine) {
        savedMachine = submittedMachine;
        machineStatus.refresh();
        notes.push('Machine resource limits apply to the next background agent');
      }
      // A listener change only applies on restart: offer it right here.
      if (saveListener && canRestartDaemon) {
        toasts.push('success', 'Daemon settings saved', notes.join(' · '), 10_000, {
          action: { label: 'Restart daemon now', run: () => void restartDaemonNow() },
        });
      } else {
        toasts.success('Daemon settings saved', notes.join(' · '));
      }
    } catch (e) {
      toasts.error('Couldn’t save daemon settings', settingsSaveErrorText(e, loadErrorText));
    } finally {
      saving = false;
    }
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => { if (dirty) announce('Unsaved changes — Save to apply them.'); });
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('daemon')} subtitle={`ottod ${auth.meta?.version ?? ''} · API v${auth.meta?.api_version ?? 1}`}>
    {#snippet actions()}
      {#if canRestartDaemon}
        <button class="btn small" data-icon="refresh" onclick={() => void restartDaemonNow()} title="Restart the daemon so saved listener settings take effect">
          Restart daemon…
        </button>
      {/if}
      {#if !loading && !loadError}
        <button
          class="btn small primary"
          disabled={!dirty || saving || confirming || idlePreviewLoading || !!formError}
          title={formError || (dirty ? 'Save the daemon settings' : 'No changes to save')}
          onclick={() => void save()}
        >
          {saving ? 'Saving…' : 'Save'}
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable">

  {#if loading}
    <Skeleton rows={3} height={40} />
  {:else if loadError}
    <LoadState what="daemon settings" error={loadError} empty onretry={() => void load()} />
  {:else}
    {#if dirty}<p class="unsaved">Unsaved changes — Save to apply them.</p>{/if}
    <SettingsGroup title="Network">
      <div class="setting-with-hints">
        <SettingToggle label="Enable network listener (binds 0.0.0.0)" checked={enabled} onchange={(v) => { enabled = v; }}>
          Served over HTTPS with a self-signed certificate. Takes effect the next time the daemon
          starts — restart it here, or quit and reopen Otto.
        </SettingToggle>
        {#if restartPending && !listenerDirty}
          <div class="pending-note" data-testid="listener-restart-pending" use:announceShown={'Saved, not applied until the daemon restarts.'}>
            <Icon name="warning" size={12} />
            <span>
              Saved, not applied: the daemon still serves
              {daemonStatus.posture?.network_listener ? 'on your network' : 'loopback only'} until it restarts.
              {#if !canRestartDaemon}Quit and reopen Otto on the Mac to apply it.{/if}
            </span>
          </div>
        {/if}
        {#if enabled}
          <p class="warn-note"><Icon name="warning" size={12} /> <span>Anyone on your network can reach the login page. Only enable on trusted networks.</span></p>
        {/if}
      </div>
      {#if daemonStatus.posture?.network_listener && daemonStatus.posture.network_certificate_sha256}
        <ListenerIdentity
          fingerprint={daemonStatus.posture.network_certificate_sha256}
          certificate={daemonStatus.posture.network_certificate_pem}
          origins={daemonStatus.posture.network_origins ?? []}
        />
      {/if}
      <div class="field port">
        <label for="dm-port">Port</label>
        <input
          id="dm-port"
          class="input mono"
          type="number"
          min="1024"
          max="65535"
          bind:value={port}
          disabled={!enabled}
          title={enabled ? undefined : 'Enable the network listener to change its port'}
          aria-invalid={!!portError}
          aria-describedby={portError ? 'dm-port-err' : undefined}
        />
        {#if portError}<span class="hint port-error" id="dm-port-err" use:announceShown={{ text: portError, assertive: true }}>{portError}</span>{/if}
      </div>
    </SettingsGroup>

    <SettingsGroup title="Process sandbox">
      <SettingToggle label="Confine agent sessions with the OS sandbox (macOS Seatbelt)" checked={sandboxEnabled} testid="sandbox-enabled" onchange={(v) => { sandboxEnabled = v; }}>
        When on, spawned agent CLIs — custom providers included — can only write to the
        workspace, its git dir, the CLIs' own caches and temp — never the rest of your disk.
        Reads are unaffected. macOS only. Applies to sessions started from now on; running ones
        keep the confinement they started with. Not yet confined: connection terminals and
        background agent runs (workflow steps, scheduled tasks, swarms).
      </SettingToggle>
      <div class="field">
        <label for="dm-sandbox-net">Network</label>
        <select
          id="dm-sandbox-net"
          class="input"
          bind:value={sandboxNetwork}
          disabled={!sandboxEnabled}
          title={sandboxEnabled ? undefined : 'Turn on the sandbox to choose its network access'}
          data-testid="sandbox-network"
        >
          <option value="full">Full (agents reach their model API)</option>
          <option value="loopback">Loopback only</option>
          <option value="none">No network</option>
        </select>
        {#if sandboxEnabled && sandboxNetwork !== 'full'}
          <p class="warn-note"><Icon name="warning" size={12} /> <span>Without full network access, agent CLIs can’t reach their model API. Use this only for offline shells.</span></p>
        {/if}
      </div>
      {#if exemptOptions.length > 0}
        <div>
          <fieldset class="exempt" data-testid="sandbox-exempt">
            <legend>Run unconfined</legend>
            <p class="hint-line">
              Providers switched on here keep full disk access even with the sandbox enabled.
              Custom providers added before the sandbox covered them start with full access.
            </p>
            {#each exemptOptions as p (p)}
              <SettingToggle
                label={p}
                checked={sandboxExemptSet.has(p)}
                disabled={!sandboxEnabled}
                title={sandboxEnabled ? undefined : 'Turn on the sandbox to choose which providers it skips'}
                testid={`sandbox-exempt-${p}`}
                onchange={(v) => setExempt(p, v)}
              />
            {/each}
          </fieldset>
        </div>
      {/if}
    </SettingsGroup>

    <SettingsGroup title="Sessions">
      <SettingToggle
        label="Keep sessions running when the daemon restarts"
        checked={persistEnabled}
        testid="session-persistence"
        onchange={(v) => { persistEnabled = v; }}
      >
        Agents and shells you start from the Agents page run in a small helper process, so a
        daemon restart (an update, a crash, reopening Otto) leaves them running and they
        reconnect with their screen and scrollback. When off, they stop with the daemon: agents
        resume their conversation when reopened, shells start fresh. Applies to sessions started
        from now on. Background sessions (workflows, reviews, channels) always restart with the
        daemon.
      </SettingToggle>
      <div class="field">
        <label for="dm-manual-grace">Suspend idle sessions you started after</label>
        <div class="grace-row">
          <select
            id="dm-manual-grace"
            class="input"
            bind:value={manualGrace}
            aria-describedby="dm-manual-grace-hint"
            data-testid="manual-idle-grace"
          >
            {#each graceOptions as secs (secs)}
              <option value={secs}>{graceLabel(secs)}</option>
            {/each}
          </select>
          <button
            type="button"
            class="btn small ghost"
            disabled={saving || confirming || idlePreviewLoading}
            onclick={() => void openIdlePolicyPreview(false)}
            data-testid="preview-idle-policy-btn"
          >Preview affected tabs…</button>
        </div>
        {#if idlePreviewLoading || idlePreviewError}
          <LoadState what="idle suspension preview" variant="compact" empty
            loading={idlePreviewLoading} error={idlePreviewError}
            onretry={() => openIdlePolicyPreview(idlePreviewCommitAfter)} />
        {/if}
        <p class="hint-line" id="dm-manual-grace-hint">
          Counted from the last output, and only while nobody is watching, no turn is open and
          nothing is running in the session. A suspended agent resumes its conversation when you
          reopen it; shells are never suspended.
        </p>
      </div>
      <div class="field">
        <label for="dm-archive-days">Archive sessions that have been idle for (days)</label>
        <input
          id="dm-archive-days"
          class="input"
          type="number"
          min="0"
          step="1"
          bind:value={archiveDays}
          aria-invalid={!!archiveError}
          aria-describedby="dm-archive-hint{archiveError ? ' dm-archive-err' : ''}"
          data-testid="session-auto-archive-days"
        />
        {#if archiveError}<span class="hint port-error" id="dm-archive-err" use:announceShown={archiveError}>{archiveError}</span>{/if}
        <p class="hint-line" id="dm-archive-hint">
          0 = never. Checked hourly; agent sessions with a live terminal, an open viewer or “keep
          alive” are skipped. Archived sessions keep their history and stay resumable — unarchive one
          from the sidebar’s Archived section. Nothing is deleted.
        </p>
      </div>
    </SettingsGroup>

    <MachineResources bind:form={machine} errors={machineErrors} />

    <SettingsGroup title="Logs">
      <div class="log-line">
        <span class="dim">Default folder</span>
        <span class="mono path" dir="ltr" title={LOG_DIR}>{LOG_DIR}</span>
      </div>
      <div>
        <div class="log-line">
          <span class="dim">Files</span>
          <span class="mono path" dir="ltr">ottod.log.YYYY-MM-DD</span>
        </div>
        <p class="hint-line">Otto keeps a file for each day. Open the log viewer to copy the folder this daemon uses.</p>
      </div>
      <div class="log-actions">
        <button class="btn small" use:restoreLogs onclick={(e) => openLogs(e.currentTarget)}>Open log viewer</button>
        <button class="btn small" onclick={() => void copyWithToast(LOG_DIR, 'the default log folder path')}>
          <Icon name="copy" size={12} /> Copy default path
        </button>
      </div>
    </SettingsGroup>
  {/if}
  </PageBody>
  {#if idlePreviewOpen}
    <IdlePolicyPreviewModal
      tabs={idlePreviewTabs}
      currentPolicy={currentIdlePolicy}
      initialNextPolicy={nextIdlePolicy}
      onapply={confirmIdlePolicyPreview}
      onclose={() => { idlePreviewOpen = false; idlePreviewCommitAfter = false; }}
    />
  {/if}
</div>

<style>
  .grace-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .unsaved {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .setting-with-hints {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field {
    margin-block: 0;
  }
  .field > :is(input, select) {
    max-inline-size: 320px;
  }
  .port > input {
    max-inline-size: 160px;
  }
  .pending-note {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 8px;
    margin: 0;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .pending-note span {
    flex: 1 1 220px;
    min-width: 0;
  }
  .log-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .exempt {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 0;
    border: 0;
    min-inline-size: 0;
  }
  .exempt legend {
    padding: 0;
    margin-block-end: 2px;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .warn-note {
    display: flex;
    align-items: baseline;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--warning);
    margin: 0;
  }
  .warn-note :global(svg) {
    flex-shrink: 0;
  }
  .hint-line {
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
    margin: 0;
  }
  .port-error {
    color: var(--danger);
  }
  .log-line {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
  }
  .log-line .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dim {
    color: var(--text-dim);
  }
</style>
