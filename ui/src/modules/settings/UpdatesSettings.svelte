<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { getDateTimeFormat } from '../../lib/intlCache';
  const UPD_TIME_FMT = getDateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  // Settings ▸ Updates (desktop app, root): the running version, the last
  // check, automatic download, release candidates, and the skipped version. The shell's updater
  // owns all of it (lib/stores/updates.svelte.ts); a source build only says
  // where its updates come from.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { updates } from '../../lib/stores/updates.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import SettingToggle from './SettingToggle.svelte';

  const s = $derived(updates.state);
  const history = $derived(s?.failure_history);
  const source = $derived(s?.channel === 'source');
  const busy = $derived(updates.restarting || updates.checkingBeforeRestart || s?.phase === 'restarting');
  const lastCheck = $derived.by(() => {
    if (!s?.last_check || !Number.isFinite(s.last_check)) return 'Not yet';
    const d = new Date(s.last_check * 1000);
    return Number.isNaN(d.getTime()) ? 'Not yet' : UPD_TIME_FMT.format(d);
  });
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('updates')} subtitle="Keep this Otto up to date" />
  <PageBody width="readable">
    <SectionIntro>Otto checks for updates every 30 minutes and installs them when you choose to restart.</SectionIntro>
    <div class="card upd-card" data-testid="updates-settings">
      <div class="upd-row">
        <div class="grow">
          <div class="row-title">Otto {s?.current ?? ''}</div>
          <div class="row-desc">{source ? 'Source build — updates come from git: pull and run packaging/deploy.sh.' : `Release build · last checked: ${lastCheck}`}</div>
        </div>
        <button class="btn" onclick={() => updates.openDialog(true)}>Check for updates</button>
      </div>
      {#if !source && s?.phase === 'staged' && s.version}
        <div class="upd-row upd-staged" data-testid="updates-staged-row">
          <div class="grow">
            {#if s.newer && !s.blocked}
              <div class="row-title">Otto {s.newer.version} is available</div>
              <div class="row-desc">
                Otto {s.version} is downloaded and ready, or download {s.newer.version} instead without installing {s.version} first.
              </div>
              {#if s.error}<div class="upd-error">{s.error}</div>{/if}
            {:else}
              <div class="row-title">Otto {s.version} is ready to install</div>
              <div class="row-desc">
                {s.checking_newer ? 'Checking for a newer version…' : 'Restart Otto to finish installing.'}
              </div>
            {/if}
          </div>
          <div class="upd-actions">
            {#if s.newer && !s.blocked}
              <button class="btn" onclick={() => void updates.restartNow()} disabled={busy}>
                Restart to update to {s.version}
              </button>
              <button class="btn primary" onclick={() => void updates.downloadNewer()} disabled={busy}>
                Download {s.newer.version}
              </button>
            {:else}
              <button class="btn primary" onclick={() => void updates.restartNow()} disabled={busy}>
                Restart to update to {s.version}
              </button>
            {/if}
          </div>
        </div>
      {/if}
      {#if s?.blocked}<div class="upd-blocked">{s.blocked}</div>{/if}
      {#if !source}
        {#if history && history.consecutive_failures > 0}
          {@const explanation = history.explanation || 'Otto couldn’t check for updates in the background.'}
          <div class="upd-failure" data-testid="updates-background-failure"
            use:announceShown={[explanation, history.remediation].filter(Boolean).join(' ')}>
            <div class="row-title">{explanation}</div>
            {#if history.remediation}<div class="row-desc">{history.remediation}</div>{/if}
          </div>
        {/if}
        <SettingToggle
          label="Install updates automatically"
          hint="Downloads and prepares a new version in the background. Otto never restarts on its own."
          checked={!!s?.auto_install}
          onchange={(v) => updates.setAuto(v)}
          testid="updates-auto"
        />
        <SettingToggle
          label="Include release candidates"
          hint="Also offers early builds of the next version, for trying it before it is final."
          checked={!!s?.prereleases}
          onchange={(v) => updates.setPrereleases(v)}
          testid="updates-prereleases"
        />
        {#if s?.skipped}
          <div class="upd-row">
            <div class="grow">
              <div class="row-title">Skipped version</div>
              <div class="row-desc">Otto {s.skipped} isn’t offered in the sidebar.</div>
            </div>
            <button class="btn" onclick={() => void updates.skip(null)}>Unskip</button>
          </div>
        {/if}
      {/if}
    </div>
  </PageBody>
</div>

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .upd-card {
    max-width: var(--settings-col);
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .upd-row {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .upd-staged {
    padding: 10px 12px;
    border-radius: var(--radius-m);
    background: var(--accent-soft);
    border: 1px solid var(--border);
  }
  .upd-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .upd-error {
    color: var(--danger);
    font-size: var(--fs-s);
    margin-block-start: 4px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .row-title {
    font-weight: 500;
  }
  .upd-failure {
    overflow-wrap: anywhere;
  }
  .upd-blocked {
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .row-desc {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
