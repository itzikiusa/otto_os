<script lang="ts">
  // Settings → Browser: how live tabs render, and the daemon's Chromium
  // (api.md "Browser — remote live view"). Engine choices are daemon-wide and
  // Browser Admin; the renderer choice is per device (desktop app only).
  //
  // The Chromium download is never silent: choosing a build that isn't
  // installed only offers a Download button that says how big it is.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { browserLive } from '../../lib/stores/browserLive.svelte';
  import { isEmbedded } from '../../lib/desktop';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { formatBytes } from '../../lib/metric-format';
  import { plural } from '../../lib/plural';
  import { cueSource } from '../../lib/liveCues';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { BrowserChromeBuild, BrowserLiveSettings } from '../../lib/api/types';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';

  // A failed load stays failed until Retry (LoadState below): without the
  // `loadError` term the effect re-fired on every settle and hammered the
  // daemon in a tight loop (a 403, a 5xx, a restarting daemon).
  $effect(() => {
    if (!browserLive.status && !browserLive.loading && !browserLive.loadError && browserLive.supported !== false) void browserLive.load();
  });

  // Settings saved, an engine installed or a live session opened or closed in
  // another window or by an agent.
  useResourceSync({
    kinds: ['browser_settings'],
    source: cueSource({ browser_live_session_updated: 'browser_settings' }),
    refetch: () => (saving ? undefined : browserLive.sync()),
  });

  const st = $derived(browserLive.status);
  const hasBuildChoices = $derived(!!st && (st.platform_supported || st.ready));
  const isAdmin = $derived(auth.can('browser', 'admin'));
  const canInstall = $derived(st?.install_allowed ?? (isAdmin && !phoneDevice.isPairedPhone));
  $effect(() => void phoneDevice.ensure());
  let saving = $state(false);
  let saveError = $state('');
  let installError = $state('');

  const BUILDS: { build: BrowserChromeBuild; name: string; blurb: string }[] = [
    { build: 'chrome', name: 'Chrome for Testing', blurb: 'The full browser in new headless mode. Best fidelity; the default.' },
    { build: 'chrome-headless-shell', name: 'Lighter engine', blurb: 'chrome-headless-shell. Smaller and faster to start; a few sites render differently.' },
  ];

  async function save(patch: Partial<BrowserLiveSettings>): Promise<void> {
    saving = true;
    saveError = '';
    try {
      await browserLive.updateSettings(patch);
      toasts.success('Browser engine settings saved', 'Used the next time the live browser starts.');
    } catch (e) {
      saveError = loadErrorText(e);
    } finally {
      saving = false;
    }
  }

  async function install(build: BrowserChromeBuild): Promise<void> {
    installError = '';
    try {
      await browserLive.install(build);
      toasts.info('Download started', 'Otto is downloading the live browser engine. It keeps going if you leave this page.');
    } catch (e) {
      installError = loadErrorText(e);
    }
  }

  const job = $derived(st?.install ?? null);
  const running = $derived(browserLive.engineState === 'installing');
  const pct = $derived(
    job && job.total_bytes ? Math.min(100, Math.round((job.received_bytes / job.total_bytes) * 100)) : 0,
  );
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('browser')} subtitle="Live tabs and the browser engine that runs them" />
  <PageBody width="readable">
    <SectionIntro>
      <span role="status">
        Panel on this device · {ui.browserPanelVersion === 'v2' ? 'Browser module' : 'Classic session browser'}.
        {#if browserLive.renderer === 'native'}Live tabs use this Mac’s web view.
        {:else if browserLive.loadError || browserLive.supported === false || !browserLive.ready}
          Use Reader in Browser while streamed live tabs are unavailable.
        {:else}Reader and streamed live tabs are available in Browser.{/if}
        Remote engine · {browserLive.supported === false ? 'unavailable' : browserLive.loadError ? 'status unknown' : browserLive.engineState}{st?.sessions ? `, ${plural(st.sessions, 'live session')} open` : ''}.
      </span>
    </SectionIntro>

    <SettingsGroup title="Browser beside a session" role="radiogroup" aria-label="Browser beside a session">
      <label class="choice">
        <input
          type="radio"
          name="panel-browser"
          checked={ui.browserPanelVersion === 'v2'}
          onchange={() => ui.setBrowserPanelVersion('v2')}
        />
        <span>
          <span class="choice-title">The Browser module</span>
          <span class="row-desc">Reader and live tabs, saved marks, and an ask bar aimed at the session beside it. The default.</span>
        </span>
      </label>
      <label class="choice">
        <input
          type="radio"
          name="panel-browser"
          disabled={!nativeBrowserAvailable || isEmbedded}
          checked={ui.browserPanelVersion === 'v1'}
          onchange={() => ui.setBrowserPanelVersion('v1')}
        />
        <span>
          <span class="choice-title">Classic session browser</span>
          <span class="row-desc">Native tabs and the take-over picker. Available only in the Mac app’s main window.</span>
        </span>
      </label>
      {#snippet footer()}
        <p class="row-desc">Choose what the Browser tab of the Side panel (⌘J) shows on this device.</p>
      {/snippet}
    </SettingsGroup>

    {#if nativeBrowserAvailable}
      <SettingsGroup title="Live tabs on this device" role="radiogroup" aria-label="Live tabs on this device">
        <label class="choice">
          <input
            type="radio"
            name="renderer"
            checked={browserLive.pref === 'native'}
            onchange={() => browserLive.setPref('native')}
          />
          <span>
            <span class="choice-title">This Mac’s web view</span>
            <span class="row-desc">Fastest. Only in the desktop app; agents can’t drive it.</span>
          </span>
        </label>
        <label class="choice">
          <input
            type="radio"
            name="renderer"
            checked={browserLive.pref === 'remote'}
            onchange={() => browserLive.setPref('remote')}
          />
          <span>
            <span class="choice-title">Otto’s Chromium</span>
            <span class="row-desc">Streams to any device and uses Otto’s network guard. Required when an agent drives a page.</span>
          </span>
        </label>
      </SettingsGroup>
    {/if}

    <SettingsGroup title="Browser engine" role={hasBuildChoices ? 'radiogroup' : undefined} aria-label={hasBuildChoices ? 'Browser engine' : undefined}>
      {#if browserLive.supported === false}
        <p class="row-desc">This Otto daemon doesn’t include the live browser engine. Update Otto to use it.</p>
      {:else if browserLive.loadError && !st}
        <LoadState variant="compact" what="the browser engine settings" error={browserLive.loadError} empty onretry={() => void browserLive.load()} />
      {:else if !st}
        <Skeleton rows={2} height={28} label="browser engine settings" />
      {:else if !hasBuildChoices}
        <p class="row-desc">No Chrome, Chromium, Edge or Brave was found on the Otto host, and managed downloads aren’t supported for this platform yet.</p>
      {:else}
        {#each BUILDS as b (b.build)}
          {@const info = browserLive.build(b.build)}
          <div class="choice">
            <input
              id={`bs-build-${b.build}`}
              type="radio"
              name="build"
              checked={st.settings.build === b.build}
              disabled={!isAdmin || saving || (b.build === 'chrome-headless-shell' && st.settings.headed)}
              title={b.build === 'chrome-headless-shell' && st.settings.headed
                ? 'Turn off “Show the window on this Mac” first — the lighter engine has no window'
                : undefined}
              onchange={() => void save({ build: b.build })}
            />
            <label for={`bs-build-${b.build}`} class="choice-text">
              <span class="choice-title">
                {b.name}
                {#if info?.installed}<Badge tone="ok" label={info.version ? `Installed · ${info.version}` : 'Installed'} />{/if}
              </span>
              <!-- The size is on the Download button when there is one; saying it twice read as clutter. -->
              <span class="row-desc">{b.blurb}{#if !(canInstall && info && !info.installed && info.sha256_pinned)}{' '}About {formatBytes(browserLive.downloadBytes(b.build))}.{/if}</span>
              {#if info && !info.sha256_pinned}
                <span class="row-desc">This Otto build has no checksum for it, so it can’t be downloaded.</span>
              {/if}
            </label>
            {#if canInstall && info && !info.installed && info.sha256_pinned}
              <button
                class="btn small"
                disabled={running || browserLive.starting}
                onclick={() => void install(b.build)}
              >
                Download ({formatBytes(browserLive.downloadBytes(b.build))})
              </button>
            {/if}
          </div>
        {/each}
        {#if running && job}
          <div class="progress" use:announceShown={job.state === 'downloading' ? 'Downloading the browser engine…' : job.state === 'verifying' ? 'Checking the download…' : 'Unpacking the browser engine…'}>
            <div class="bar" role="progressbar" aria-label="Engine download" aria-valuemin="0" aria-valuemax="100" aria-valuenow={pct}>
              <span style:width="{job.state === 'downloading' ? pct : 100}%"></span>
            </div>
            <span class="row-desc">
              {#if job.state === 'downloading'}
                Downloading… {formatBytes(job.received_bytes)}{job.total_bytes ? ` of ${formatBytes(job.total_bytes)}` : ''}
              {:else if job.state === 'verifying'}
                Checking the download…
              {:else}
                Unpacking…
              {/if}
            </span>
          </div>
        {:else if job?.state === 'failed'}
          {@const downloadFailText = `The last download failed: ${job.error || 'the download ended without a reason. Try again, or check Settings › Logs.'}`}
          <p class="error" use:announceShown={{ text: downloadFailText, assertive: true }}>{downloadFailText}</p>
        {/if}
        {#if installError}<p class="error" use:announceShown={{ text: `Couldn’t start the download: ${installError}`, assertive: true }}>Couldn’t start the download: {installError}</p>{/if}
      {/if}
      {#snippet footer()}
        {#if hasBuildChoices}
          <p class="row-desc">Otto downloads builds on request and verifies them against a pinned checksum.</p>
        {/if}
      {/snippet}
    </SettingsGroup>

    {#if browserLive.supported !== false && st}
      <SettingsGroup title="Live browsing">
        <SettingToggle
          label="Show the window on this Mac"
          hint="Opens the live browser as a visible Chrome window on the Mac running Otto, as well as streaming it. Needs Chrome for Testing. Off by default."
          checked={st.settings.headed}
          disabled={!isAdmin || saving || st.settings.build !== 'chrome'}
          title={!isAdmin ? 'Only a Browser admin can change this' : st.settings.build !== 'chrome' ? 'Needs Chrome for Testing' : undefined}
          onchange={(v) => save({ headed: v })}
        />
        <SettingToggle
          label="Allow localhost and LAN dev servers"
          hint="Lets remote live tabs reach localhost and private-network dev servers running on or near the Otto host. Cloud metadata and Otto’s own port stay blocked."
          checked={st.settings.allow_local !== false}
          disabled={!isAdmin || saving}
          title={!isAdmin ? 'Only a Browser admin can change this' : undefined}
          onchange={(v) => save({ allow_local: v })}
        />
        <div class="bs-row">
          <div class="row-text">
            <label for="bs-downloads">Downloads from web pages</label>
            <span class="row-desc">Keep them in a quarantine folder on the Mac running Otto (never opened), or block them.</span>
          </div>
          <div class="row-controls">
            <select
              id="bs-downloads"
              class="input"
              value={st.settings.downloads}
              disabled={!isAdmin || saving}
              onchange={(e) => void save({ downloads: (e.currentTarget as HTMLSelectElement).value as 'block' | 'quarantine' })}
            >
              <option value="quarantine">Keep in quarantine</option>
              <option value="block">Block</option>
            </select>
          </div>
        </div>
        {#snippet footer()}
          <p class="row-desc">
            Engine, window and download changes apply the next time the live browser starts.
            A running browser closes about a minute after its last tab closes.
          </p>
          {#if !isAdmin}
            <p class="row-desc">Only a Browser admin can change the engine settings.</p>
          {/if}
        {/snippet}
      </SettingsGroup>
      {#if saveError}<p class="error" use:announceShown={{ text: `Couldn’t save: ${saveError}`, assertive: true }}>Couldn’t save: {saveError}</p>{/if}
    {/if}
  </PageBody>
</div>

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .bs-row {
    display: flex;
    align-items: center;
    gap: 16px;
    flex-wrap: wrap;
  }
  .row-text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1 1 240px;
    min-inline-size: 0;
  }
  .row-desc {
    display: block;
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.45;
  }
  .row-controls {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .choice {
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }
  .choice input {
    margin-block-start: 2px;
  }
  .choice:has(button) {
    flex-wrap: wrap;
  }
  .choice-text {
    flex: 1 1 160px;
    min-inline-size: 0;
  }
  .choice-title {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    font-weight: 500;
  }
  .progress {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .error {
    margin: 8px 0 0;
    color: var(--danger);
    font-size: var(--fs-s);
  }
</style>
