<script module lang="ts">
  import { getDateTimeFormat } from '../lib/intlCache';
  const UPD_DATE_FMT = getDateTimeFormat(undefined, { dateStyle: 'medium' });
  const fmtUpdDate = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? '' : UPD_DATE_FMT.format(d); };
</script>

<script lang="ts">
  // The Update dialog — opened by the sidebar row, Otto ▸ Check for Updates…
  // and Settings ▸ Updates. One primary button that follows the state
  // (Download and install → Downloading… → Restart to finish); the rarely used
  // choices sit under ⋯. The restart step lists what keeps running and what
  // ends (the daemon's count) and asks once more only when something ends.
  // Release notes are untrusted: rendered through the sanitising markdown
  // renderer; their links open in the browser (the shell's link handler).
  import Modal from '../lib/components/Modal.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { renderMarkdownGfm } from '../lib/md';
  import { formatBytes } from '../lib/metric-format';
  import { openExternal } from '../lib/external';
  import { announceShown } from '../lib/announce.svelte';
  import { updates, dialogView, restartPlan } from '../lib/stores/updates.svelte';

  const s = $derived(updates.state);
  const view = $derived(dialogView(s, updates.failed, updates.checkError));
  const plan = $derived(restartPlan(updates.impact));
  // Notes come from an unsigned manifest: no remote images (a tracking pixel).
  const notes = $derived(s?.notes ? renderMarkdownGfm(s.notes).replace(/<img\b[^>]*>/gi, '') : '');
  const newerNotes = $derived(s?.newer?.notes ? renderMarkdownGfm(s.newer.notes).replace(/<img\b[^>]*>/gi, '') : '');
  const meta = $derived(
    [s?.date ? fmtUpdDate(s.date) : '', s?.size ? formatBytes(s.size) : '']
      .filter(Boolean)
      .join(' · '),
  );
  const newerMeta = $derived(
    [
      s?.newer?.date ? fmtUpdDate(s.newer.date) : '',
      s?.newer?.size ? formatBytes(s.newer.size) : '',
    ]
      .filter(Boolean)
      .join(' · '),
  );
  let showNewerNotes = $state(false);
  let rechecking = $state(false);
  const title = $derived(
    {
      checking: 'Checking for updates…',
      uptodate: 'You’re up to date',
      source: 'Updates',
      failed: 'Update failed and was undone',
      error: s?.version && !updates.checkError ? `Otto ${s.version}` : 'Check for updates',
    }[view.kind as string] ?? `Otto ${s?.version ?? ''}`,
  );
  const busy = $derived(updates.restarting || rechecking || view.kind === 'restarting');

  // Entering the staged step (a download finishing while the dialog is open)
  // counts what a restart would end.
  $effect(() => {
    if (view.kind === 'staged' && !updates.impact && !updates.impactError) void updates.loadImpact();
  });

  // Collapse the newer-version notes when the superseding version changes.
  $effect(() => {
    void s?.newer?.version;
    showNewerNotes = false;
  });

  async function confirmAndRestart(expectedVersion?: string): Promise<void> {
    if (rechecking || updates.restarting) return;
    // Snapshot what was already shown in the dialog, then re-check active work
    // right before restarting so newly started sessions/runs are surfaced in
    // the confirmation prompt instead of restarting blindly on a stale count.
    const prevHadImpact = updates.impact !== null;
    const prevKeeps = plan.keeps.join('|');
    const prevEnds = plan.ends.join('|');
    rechecking = true;
    try {
      await updates.loadImpact();
    } finally {
      rechecking = false;
    }
    const fresh = restartPlan(updates.impact);
    const changed =
      !prevHadImpact ||
      updates.impact === null ||
      fresh.endCount > 0 ||
      fresh.ends.join('|') !== prevEnds ||
      fresh.keeps.join('|') !== prevKeeps;
    await updates.restart(!changed, expectedVersion);
  }

  function primary(): void {
    const a = view.primary.action;
    if (a === 'download') void updates.download();
    else if (a === 'download_newer') void updates.downloadNewer();
    else if (a === 'restart') void confirmAndRestart(s?.version ?? undefined);
    else if (view.kind === 'failed') updates.dismissFailed();
    else updates.close();
  }

  function more(e: MouseEvent): void {
    const stagedNewer = view.kind === 'staged' ? s?.newer ?? null : null;
    const skipTarget = stagedNewer ? stagedNewer.version : s?.version ?? null;
    const skipItem = stagedNewer
      ? s?.skipped === stagedNewer.version
        ? { label: `Unskip ${stagedNewer.version}`, icon: 'undo' as const, action: () => void updates.skip(null) }
        : { label: `Skip ${stagedNewer.version}`, icon: 'x' as const, action: () => void updates.skip(stagedNewer.version) }
      : view.kind === 'staged' && s?.skipped
        ? { label: `Unskip ${s.skipped}`, icon: 'undo' as const, action: () => void updates.skip(null) }
        : skipTarget && s?.skipped === skipTarget
          ? { label: 'Unskip this version', icon: 'undo' as const, action: () => void updates.skip(null) }
          : { label: 'Skip this version', icon: 'x' as const, disabled: !skipTarget || view.kind === 'staged', action: () => void updates.skip(skipTarget) };
    ctxMenu.showAt(e.currentTarget as Element, [
      skipItem,
      { label: 'View release on GitHub', icon: 'external', disabled: !s?.release_url, action: () => void openExternal(s?.release_url) },
      { separator: true },
      { label: 'Install updates automatically', checked: !!s?.auto_install, title: 'Downloads in the background; you choose when to restart', action: () => void updates.setAuto(!s?.auto_install) },
    ]);
  }
</script>

<Modal {title} width={520} onclose={() => updates.close()} dismissable={!busy}>
  <div class="upd" data-testid="update-dialog" data-kind={view.kind}>
    {#if view.kind === 'checking'}
      <p class="dim" use:announceShown={'Checking for a newer Otto'}>Checking for a newer Otto…</p>
    {:else if view.kind === 'uptodate'}
      <p>Otto {s?.current} is the newest version.</p>
    {:else if view.kind === 'source'}
      <p>This is a source build — updates come from git.</p>
      <p class="dim">Pull the latest changes and run <code>packaging/deploy.sh</code>. Release builds update themselves.</p>
    {:else if view.kind === 'failed'}
      <p>Otto {updates.failed?.from} is running again{updates.failed?.skip ? `; ${updates.failed.to} was skipped so it isn’t tried again` : ''}.</p>
      {#if updates.failed?.reason}<p class="dim">{updates.failed.reason}</p>{/if}
      {#if updates.failed?.log}<button class="btn small" onclick={() => void updates.showLog()}><Icon name="file" size={12} /> Show the update log</button>{/if}
    {:else if view.kind === 'error' && (updates.checkError || !s?.version)}
      <LoadState what="updates" errorTitle="Couldn’t check for updates" error={updates.checkError ?? s?.error ?? 'Unknown cause'} empty onretry={() => void updates.check()} />
    {:else}
      <div class="head">
        <span>You have {s?.current}</span>
        {#if meta}<span class="dim">{meta}</span>{/if}
      </div>
      {#if s?.blocked}<p class="warn">{s.blocked}</p>{:else if view.kind === 'error' && s?.error}<p class="err" use:announceShown={{ text: s.error, assertive: true }}>{s.error}</p>{/if}
      {#if view.kind === 'downloading'}
        <progress max={s?.size ?? undefined} value={s?.size ? s.received : undefined} aria-label="Download progress"></progress>
      {/if}
      {#if view.kind === 'staged'}
        {#if s?.checking_newer}
          <p class="dim checking-newer" data-testid="checking-newer">Checking for a newer version…</p>
        {/if}
        {#if s?.newer}
          <div class="newer" data-testid="update-newer">
            <div class="newer-head">
              <span class="newer-title">Otto {s.newer.version} is now available</span>
              {#if newerMeta}<span class="dim newer-meta">{newerMeta}</span>{/if}
            </div>
            <p class="dim">
              Otto {s.version} is downloaded and ready, or download {s.newer.version} instead without installing {s.version} first.
            </p>
            {#if s.error}
              <p class="err" use:announceShown={{ text: s.error, assertive: true }}>{s.error}</p>
            {/if}
            {#if newerNotes || s.newer.release_url}
              <div class="newer-links">
                {#if newerNotes}
                  <button
                    type="button"
                    class="upd-link"
                    aria-expanded={showNewerNotes}
                    onclick={() => (showNewerNotes = !showNewerNotes)}
                    data-testid="toggle-newer-notes"
                  >
                    {showNewerNotes ? 'Hide release notes' : `What’s new in ${s.newer.version}`}
                  </button>
                {/if}
                {#if s.newer.release_url}
                  <button
                    type="button"
                    class="upd-link"
                    onclick={() => void openExternal(s.newer?.release_url)}
                  >
                    View on GitHub
                  </button>
                {/if}
              </div>
            {/if}
            {#if showNewerNotes && newerNotes}
              <!-- renderMarkdownGfm output goes through the allowlist sanitizer. -->
              <div class="md-body newer-notes" data-testid="update-newer-notes">{@html newerNotes}</div>
            {/if}
          </div>
        {/if}
        <div class="impact" data-testid="restart-impact">
          {#if updates.impactError}
            <LoadState
              what="restart impact"
              variant="compact"
              errorTitle="Couldn’t count what a restart ends"
              error={updates.impactError}
              loading={rechecking}
              empty
              onretry={() => void updates.loadImpact()}
            />
          {:else if !updates.impact}
            <p class="dim">Counting what keeps running…</p>
          {:else}
            {#if plan.keeps.length}<p><strong>Keeps running:</strong> {plan.keeps.join(', ')}.</p>{/if}
            {#if plan.ends.length}<p class="ends"><strong>Ends:</strong> {plan.ends.join(', ')}.</p>{:else}<p>Nothing ends — Otto restarts and picks up where it was.</p>{/if}
          {/if}
        </div>
      {/if}
      {#if notes}
        <!-- renderMarkdownGfm output goes through the allowlist sanitizer. -->
        <div class="md-body notes" data-testid="update-notes">{@html notes}</div>
      {/if}
    {/if}
    {#if updates.actionError}<p class="err" use:announceShown={{ text: updates.actionError, assertive: true }}>{updates.actionError}</p>{/if}
  </div>
  {#snippet footer()}
    {#if s?.version && s.channel === 'release' && view.kind !== 'failed'}
      <button class="icon-btn" onclick={more} title="More update options" aria-label="More update options" aria-haspopup="menu" data-testid="update-more"><Icon name="more" size={16} /></button>
    {/if}
    <span class="grow"></span>
    {#if view.primary.action !== 'close'}<button class="btn" onclick={() => updates.close()} disabled={busy}>Later</button>{/if}
    {#if view.kind === 'staged' && s?.newer && !s.blocked && s.version}
      <button
        class="btn"
        onclick={() => void confirmAndRestart(s.version ?? undefined)}
        disabled={busy}
        data-testid="update-install-staged"
      >
        Install {s.version} now
      </button>
    {/if}
    <button class="btn primary" onclick={primary} disabled={(!view.primary.action && view.kind !== 'failed') || busy} data-testid="update-primary">
      {rechecking ? 'Checking active work…' : updates.restarting || view.kind === 'restarting' ? 'Restarting…' : view.kind === 'staged' && view.primary.action === 'restart' && updates.impact ? plan.label : view.primary.label}
    </button>
  {/snippet}
</Modal>

<style>
  .upd {
    display: flex;
    flex-direction: column;
    gap: 10px;
    font-size: var(--fs-m);
  }
  .upd p {
    margin: 0;
  }
  .dim {
    color: var(--text-dim);
  }
  .head {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .err {
    color: var(--danger);
  }
  .ends,
  .warn {
    color: var(--warning);
  }
  progress {
    width: 100%;
    accent-color: var(--accent-solid);
  }
  .impact {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    background: var(--hover);
  }
  .checking-newer {
    font-size: var(--fs-s);
  }
  .newer {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    background: var(--accent-soft);
    border: 1px solid var(--border);
  }
  .newer-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
  }
  .newer-title {
    font-weight: 600;
    color: var(--text);
  }
  .newer-meta {
    font-size: var(--fs-s);
  }
  .newer-links {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }
  .upd-link {
    padding: 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .upd-link:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .newer-notes {
    max-height: min(220px, 32vh);
    overflow-y: auto;
    border-block-start: 1px solid var(--separator);
    padding-block-start: 8px;
  }
  .notes {
    max-height: min(320px, 45vh);
    overflow-y: auto;
    border-top: 1px solid var(--separator);
    padding-top: 10px;
  }
  .grow {
    flex: 1;
  }
</style>
