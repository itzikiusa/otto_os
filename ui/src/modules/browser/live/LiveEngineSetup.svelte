<script lang="ts">
  import { announce, announceShown } from '../../../lib/announce.svelte';
  // The one-time "Enable live browsing" step. Outside the desktop app a live
  // tab runs in a daemon-owned Chromium, downloaded once — never silently:
  // this pane says what is downloaded, how big it is and where it runs, and
  // nothing happens until someone clicks (api.md "Browser — remote live
  // view": POST /browser/live/install is Browser Admin, sha256-pinned).
  //
  //   missing     → EmptyState + the one CTA ("Download Chrome (180 MB)"),
  //                 with a "lighter engine" option underneath
  //   installing  → progress (role=progressbar): downloading → verifying →
  //                 extracting
  //   failed      → error EmptyState + Retry
  //   unsupported → honest note (this Mac can't run it) + Reader
  //   no admin    → says who can enable it
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import Icon from '../../../lib/components/Icon.svelte';
  import { formatBytes } from '../../../lib/metric-format';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { browserLive } from '../../../lib/stores/browserLive.svelte';
  import type { BrowserChromeBuild } from '../../../lib/api/types';

  interface Props {
    /** "Switch to Reader" — the escape hatch for this tab. */
    onreader?: () => void;
  }
  let { onreader }: Props = $props();

  let lighter = $state(false);
  let startError = $state('');

  const st = $derived(browserLive.status);
  const engine = $derived(browserLive.engineState);
  const build: BrowserChromeBuild = $derived(lighter ? 'chrome-headless-shell' : 'chrome');
  // The daemon says whether THIS credential may download (a paired phone
  // can't, even when its owner is an admin); older daemons: the role check.
  const canInstall = $derived(st?.install_allowed ?? (auth.can('browser', 'admin') && !phoneDevice.isPairedPhone));
  $effect(() => void phoneDevice.ensure());
  const pinned = (b: BrowserChromeBuild) => browserLive.build(b)?.sha256_pinned !== false;
  const lighterAvailable = $derived(pinned('chrome-headless-shell'));

  async function enable(b: BrowserChromeBuild = build): Promise<void> {
    startError = '';
    try {
      await browserLive.install(b);
    } catch (e) {
      startError = loadErrorText(e);
    }
  }

  const job = $derived(st?.install ?? null);
  const received = $derived(job?.received_bytes ?? 0);
  const total = $derived(job?.total_bytes ?? (job ? browserLive.downloadBytes(job.build) : 0));
  const pct = $derived(total > 0 ? Math.min(100, Math.round((received / total) * 100)) : 0);
  const phase = $derived(
    job?.state === 'verifying' ? 'Checking the download…' : job?.state === 'extracting' ? 'Unpacking…' : null,
  );
  const jobName = $derived(job?.build === 'chrome-headless-shell' ? 'the lighter Chromium engine' : 'Chrome for Testing');

  const body = $derived(
    `Live tabs run in a Chromium browser on the Mac running Otto and stream here, so they work from any device, including your phone. ` +
      `Otto downloads ${lighter ? 'the lighter Chromium engine' : 'Chrome for Testing'} once (about ${formatBytes(browserLive.downloadBytes(build))}) and checks it against a pinned checksum. ` +
      `Every request the pages make goes through Otto’s network guard.`,
  );
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  const unpinned = $derived(!pinned(build));
  $effect(() => { if (unpinned) announce('This Otto build has no checksum for that engine, so it can’t be downloaded safely.', { assertive: true }); });
  $effect(() => { if (startError) announce(`Couldn’t start the download: ${startError}`, { assertive: true }); });
</script>

<div class="setup" data-testid="live-engine-setup">
  {#if (browserLive.loadError && !st) || engine === 'unknown'}
    <LoadState
      variant="page"
      what="the live browser engine’s status"
      loading={!browserLive.loadError}
      error={browserLive.loadError && !st ? browserLive.loadError : null}
      empty
      onretry={() => void browserLive.load()}
    />
  {:else if engine === 'installing'}
    <!-- Inserted with its text, so no live region: the heading's phase is
         spoken by the action (each phase once — not every percent tick; the
         progressbar carries the number). -->
    <div class="progress-card">
      <div class="icon-tile"><Icon name="download" size={24} /></div>
      <h3 use:announceShown={phase ?? `Downloading ${jobName}…`}>{phase ?? `Downloading ${jobName}…`}</h3>
      <div
        class="bar"
        role="progressbar"
        aria-label="Download progress"
        aria-valuemin="0"
        aria-valuemax="100"
        aria-valuenow={phase ? 100 : pct}
      >
        <span style:width="{phase ? 100 : pct}%"></span>
      </div>
      <p class="meta">
        {#if phase}{formatBytes(total)} downloaded{:else}{formatBytes(received)} of {formatBytes(total)} · {pct}%{/if}
      </p>
      <p class="hint">It downloads once and stays on this Mac. You can keep using Otto meanwhile.</p>
      {#if onreader}
        <button class="btn ghost" onclick={onreader}>Use Reader view meanwhile</button>
      {/if}
    </div>
  {:else if engine === 'failed'}
    <EmptyState
      variant="page"
      tone="error"
      icon="warning"
      title="Couldn’t install the live browser engine"
      body={job?.error || 'The download stopped before it finished.'}
      actionLabel={canInstall && !browserLive.starting ? 'Retry' : undefined}
      actionIcon="refresh"
      onaction={() => void enable(job?.build ?? 'chrome')}
    >
      {#if startError}<p class="field-error">Couldn’t start the download: {startError}</p>{/if}
      {#if onreader}
        <button class="btn ghost" onclick={onreader}>Use Reader view instead</button>
      {/if}
    </EmptyState>
  {:else if engine === 'unsupported'}
    <EmptyState
      variant="page"
      icon="globe"
      title="No browser engine on the Otto host"
      body="Otto found no Chrome, Chromium, Edge or Brave on the computer running it, and has no download for that system. Install one of them there (or set OTTO_CHROME_BIN), then reload this page. Reader view works for every page meanwhile."
      actionLabel={onreader ? 'Switch to Reader' : undefined}
      onaction={onreader}
    />
  {:else if !canInstall}
    <EmptyState
      variant="page"
      icon="globe"
      title="Live browsing isn’t enabled yet"
      body={phoneDevice.isPairedPhone
        ? 'Live tabs need a one-time Chromium download on the Mac running Otto. Enable it from Otto on that Mac (Settings → Browser). Reader view works meanwhile.'
        : 'Live tabs need a one-time Chromium download on the Mac running Otto. Ask an Otto admin to enable it in Settings → Browser. Reader view works meanwhile.'}
      actionLabel={onreader ? 'Switch to Reader' : undefined}
      onaction={onreader}
    />
  {:else}
    <EmptyState
      variant="page"
      icon="globe"
      title="Enable live browsing"
      {body}
      actionLabel={browserLive.starting
        ? 'Starting the download…'
        : `${lighter ? 'Download lighter engine' : 'Download Chrome'} (${formatBytes(browserLive.downloadBytes(build))})`}
      actionIcon="download"
      onaction={pinned(build) ? () => void enable() : undefined}
    >
      {#if lighterAvailable}
        <label class="checkbox-row lighter">
          <input type="checkbox" bind:checked={lighter} />
          <span>
            Use the lighter engine instead (about {formatBytes(browserLive.downloadBytes('chrome-headless-shell'))})
            <span class="hint">Faster to download. A few sites render differently than in Chrome.</span>
          </span>
        </label>
      {/if}
      {#if !pinned(build)}
        <p class="field-error">This Otto build has no checksum for that engine, so it can’t be downloaded safely.</p>
      {/if}
      {#if startError}
        <p class="field-error">Couldn’t start the download: {startError}</p>
      {/if}
      {#if onreader}
        <button class="btn ghost" onclick={onreader}>Use Reader view instead</button>
      {/if}
    </EmptyState>
  {/if}
</div>

<style>
  .setup {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    padding: 0 16px;
  }
  .lighter {
    max-width: 420px;
    margin: 12px auto 8px;
    text-align: start;
    font-size: var(--fs-s);
  }
  .lighter .hint {
    display: block;
  }
  .field-error {
    color: var(--danger);
    font-size: var(--fs-s);
    margin: 8px 0;
  }
  .progress-card {
    max-width: 420px;
    width: 100%;
    margin: auto;
    padding: 24px 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    text-align: center;
  }
  .icon-tile {
    display: grid;
    place-items: center;
    width: 48px;
    height: 48px;
    border-radius: var(--radius-l);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .progress-card h3 {
    margin: 4px 0 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .bar {
    width: 100%;
    height: 6px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent-solid);
    /* Data-driven width: no transition (foundations §8). */
  }
  .meta {
    margin: 0;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .hint {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  @media (prefers-reduced-motion: reduce) {
    .bar span {
      transition: none;
    }
  }
</style>
