<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const BR_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtBrTime = (ts: string): string => { const d = new Date(ts); return Number.isNaN(d.getTime()) ? ts : BR_TIME_FMT.format(d); };
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { toastError } from '../../lib/toastError';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Settings export/import and state backup/restore (C3).
  // Routes used:
  //   GET  /api/v1/settings/export  — download scrubbed settings JSON
  //   POST /api/v1/settings/import  — upload settings JSON to merge
  //   GET  /api/v1/state/backup     — download settings plus workspace manifest
  //   POST /api/v1/state/restore    — restore non-secret settings from snapshot
  import ConnectionsExport from './ConnectionsExport.svelte';
  import GitBackup from './GitBackup.svelte';
  import FullBackup from './FullBackup.svelte';
  import DatabaseCompact from './DatabaseCompact.svelte';
  import DesignStorage from './DesignStorage.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { api } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { downloadJson } from '../../lib/components/exporters';
  import SectionIntro from './SectionIntro.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  // ---- Module-local types (mirrors the Rust response structs) ---------------

  interface SettingsExportResp {
    settings: Record<string, unknown>;
    excluded_keys: string[];
    export_format: number;
  }

  interface StateManifest {
    workspace_names: string[];
    workspace_count: number;
    migration_level: string;
    daemon_version: string;
    snapshot_at: string;
  }

  interface StateBackupResp {
    settings: Record<string, unknown>;
    excluded_keys: string[];
    manifest: StateManifest;
    backup_format: number;
  }

  // ---- Settings export/import -----------------------------------------------

  let exporting = $state(false);
  let importing = $state(false);
  let lastExport: SettingsExportResp | null = $state(null);
  // Real buttons drive hidden file inputs (a <label> around a display:none
  // input can't be reached with Tab).
  let importEl: HTMLInputElement | null = $state(null);
  let restoreEl: HTMLInputElement | null = $state(null);

  async function exportSettings(): Promise<void> {
    exporting = true;
    lastExport = null;
    try {
      const resp = await api.get<SettingsExportResp>('/settings/export');
      if (!(await downloadJson(resp, `otto-settings-${dateSlug()}.json`))) return;
      lastExport = resp;
      const excCount = resp.excluded_keys.length;
      toasts.success(
        'Settings exported',
        excCount > 0
          ? `${plural(excCount, 'secret key')} excluded`
          : 'No secrets in export',
      );
    } catch (e) {
      toastError('Couldn’t export settings', e);
    } finally {
      exporting = false;
    }
  }

  let alive = true;
  let readingSettings = false;
  onDestroy(() => { alive = false; });

  function importSettings(e: Event): Promise<void> {
    return applySettingsFile(e, false);
  }

  // ---- State backup/restore -------------------------------------------------

  let backingUp = $state(false);
  let restoring = $state(false);

  async function downloadBackup(): Promise<void> {
    backingUp = true;
    try {
      const resp = await api.get<StateBackupResp>('/state/backup');
      if (!(await downloadJson(resp, `otto-state-backup-${dateSlug()}.json`))) return;
      toasts.success('Settings backup downloaded', `${plural(resp.manifest.workspace_count, 'workspace')} in manifest.`);
    } catch (e) {
      toastError('Couldn’t download the settings backup', e);
    } finally {
      backingUp = false;
    }
  }

  function restoreState(e: Event): Promise<void> {
    return applySettingsFile(e, true);
  }

  // Both actions overwrite daemon settings. Keep the trigger focusable until
  // confirmation so cancelling the file dialog returns to the same button.
  async function applySettingsFile(e: Event, restore: boolean): Promise<void> {
    const input = e.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || !alive || readingSettings) return;
    readingSettings = true;
    const failure = restore ? 'Couldn’t restore settings' : 'Couldn’t import settings';
    try {
      const parsedFile = safeJsonParseResult<Partial<StateBackupResp>>(await file.text());
      if (!parsedFile.ok) {
        if (alive) toasts.error(failure, `“${file.name}” isn’t valid JSON.`);
        return;
      }
      const data = parsedFile.value;
      if (!alive) return;
      const manifest = data?.manifest;
      if (!data?.settings || typeof data.settings !== 'object' || Array.isArray(data.settings) ||
          (restore && (data.backup_format !== 1 || !manifest || !Array.isArray(data.excluded_keys) ||
            !data.excluded_keys.every(k => typeof k === 'string') || !Array.isArray(manifest.workspace_names) ||
            !manifest.workspace_names.every(n => typeof n === 'string') || !Number.isInteger(manifest.workspace_count) ||
            manifest.workspace_count < 0 || typeof manifest.migration_level !== 'string' ||
            typeof manifest.daemon_version !== 'string' || typeof manifest.snapshot_at !== 'string'))) {
        toasts.error(failure, `Choose an Otto settings ${restore ? 'backup with a manifest' : 'export'}.`);
        return;
      }
      const count = plural(Object.keys(data.settings).length, 'setting');
      const snap = restore && manifest?.snapshot_at
        ? (typeof fmtBrTime === 'function' ? fmtBrTime(manifest.snapshot_at) : manifest.snapshot_at)
        : 'an unknown date';
      const ok = restore
        ? await confirmer.ask(
            `Overwrite ${count} with the values in “${file.name}” (taken ${snap}, daemon ${manifest?.daemon_version})? Workspaces, sessions and credentials stay unchanged.`,
            { title: 'Restore settings', confirmLabel: 'Restore', danger: true })
        : await confirmer.ask(
            `Merge ${count} from “${file.name}” into this Otto? Matching settings are overwritten and secret-keyed entries are skipped.`,
            { title: 'Import settings', confirmLabel: 'Import', danger: false });
      if (!alive || !ok) return;

      restoring = restore;
      importing = !restore;
      if (restore) await api.post('/state/restore', { backup: data, confirm: true });
      else await api.post('/settings/import', { settings: data.settings });
      const refreshed = await auth.refreshMeta();
      toasts.success(restore ? 'Settings restored' : 'Settings imported', refreshed
        ? 'Otto skipped any secret-keyed entries.'
        : 'Reload Otto to refresh the available providers.');
    } catch (err) {
      toastError(failure, err);
    } finally {
      readingSettings = importing = restoring = false;
    }
  }

  // ---- helpers ---------------------------------------------------------------

  function dateSlug(): string {
    return new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('backup')} subtitle="Archives, Git sync and exports" />
  <PageBody width="readable">
  <SectionIntro>Choose the data you want to recover. Review any archive or snapshot before applying it.</SectionIntro>
  <details class="compare">
    <summary>Compare backup and restore options</summary>
    <dl>
      <dt>Move Otto data</dt><dd>Download a private archive. Restore preserves existing records and files. Credentials, live processes and repository working trees stay out.</dd>
      <dt>Keep version history</dt><dd>Write configuration and documents to a local Git repository. Review before pushing. Credentials and runtime history stay out.</dd>
      <dt>Transfer connections</dt><dd>Export selected profiles to files for another tool. Including credentials makes passwords readable. This export does not restore Otto data.</dd>
      <dt>Recover settings</dt><dd>Download a settings file. Restoring replaces included settings while keeping sessions, workspaces and credentials.</dd>
    </dl>
  </details>

  <FullBackup />
  <GitBackup />
  <ConnectionsExport />
  {#if auth.isRoot}<DatabaseCompact /><DesignStorage />{/if}

  <!-- Settings only: export/import + backup/restore with a manifest -->
  <section class="card br-pad" aria-label="Settings file">
    <h2 class="card-title">Settings only</h2>
    <p class="hint">
      Daemon settings as a JSON file — for moving your configuration to another Mac. Secrets (tokens,
      passwords, Keychain refs) are filtered out automatically; review the file before sharing it.
    </p>
    <div class="row-actions">
      <button class="btn" disabled={exporting} onclick={exportSettings}>
        <Icon name="download" size={13} /> {exporting ? 'Exporting…' : 'Export settings'}
      </button>
      <button class="btn" disabled={importing || restoring} title="Merge settings from a previously exported JSON file" onclick={() => importEl?.click()}>
        {importing ? 'Importing…' : 'Import settings…'}
      </button>
      <input
        type="file"
        accept=".json,application/json"
        class="file-input"
        disabled={importing || restoring}
        onchange={importSettings}
        bind:this={importEl}
        tabindex="-1"
        aria-hidden="true"
      />
    </div>
    {#if lastExport}
      <div class="hint-line">
        Last export: {lastExport.excluded_keys.length > 0
          ? `${plural(lastExport.excluded_keys.length, 'secret key')} excluded`
          : 'no secrets present'}
      </div>
    {/if}

    <h3 class="sub-title">Settings backup with manifest</h3>
    <p class="hint">
      The scrubbed settings plus a manifest (workspace names, migration level, daemon version). It does
      <em>not</em> include session data, terminal output, secrets or database rows. Restoring overwrites
      matching settings only — the database, workspaces, sessions and credentials are untouched, and the
      restore is audited.
    </p>
    <div class="row-actions">
      <button class="btn" disabled={backingUp} onclick={downloadBackup}>
        <Icon name="download" size={13} /> {backingUp ? 'Downloading…' : 'Download settings backup'}
      </button>
      <button class="btn danger" disabled={importing || restoring} title="Choose a settings backup file to restore from" onclick={() => restoreEl?.click()}>
        {restoring ? 'Restoring…' : 'Restore from backup…'}
      </button>
      <input
        type="file"
        accept=".json,application/json"
        class="file-input"
        disabled={importing || restoring}
        onchange={restoreState}
        bind:this={restoreEl}
        tabindex="-1"
        aria-hidden="true"
      />
    </div>
  </section>
  </PageBody>
</div>

<style>
  .compare { max-inline-size: var(--settings-col); margin-block-end: 16px; }
  .compare summary { cursor: pointer; color: var(--accent-text); }
  .compare dt { font-weight: 600; }
  .compare dd { margin: 4px 0 12px; color: var(--text-dim); }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .br-pad {
    padding: 16px 18px;
    max-width: var(--settings-col);
    margin-bottom: 16px;
  }
  .card-title {
    margin: 0 0 6px;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .sub-title {
    margin: 20px 0 6px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin: 0 0 12px;
    line-height: 1.5;
  }
  .hint-line {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-top: 8px;
  }
  .row-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
  }
  .file-input {
    display: none;
  }
</style>
