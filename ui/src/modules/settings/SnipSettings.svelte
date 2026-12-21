<script lang="ts">
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { tick } from 'svelte';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Settings → Snipping: the system-wide capture shortcut (desktop app only —
  // the chord is registered by the Rune shell via global-hotkey
  // and persisted in the app config dir, so it works while Otto runs in the
  // background). In a plain browser only the in-app triggers exist.
  import { isDesktopApp } from '../../lib/stores/ui.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { startSnip } from '../../lib/snip';
  import SectionIntro from './SectionIntro.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { shortcutConflict } from '../../lib/shortcutConflicts';
  import { chordFromKey, prettyChord as pretty } from '../../lib/chords';

  const DEFAULT_ACCEL = 'Cmd+Ctrl+Shift+2';

  let captureError = $state('');
  let capturing = $state(false);
  async function capture(): Promise<void> {
    if (capturing) return;
    capturing = true;
    captureError = '';
    try {
      await startSnip(message => {
        captureError = /screen recording|blocked by macOS/i.test(message)
          ? 'On the Mac running Otto, grant Screen Recording to ottod in System Settings → Privacy & Security.'
          : message.includes('already in progress')
            ? 'Finish or cancel the active capture on the Mac running Otto.'
            : 'Screen capture is unavailable. Check that Otto is running on the Mac and that you have capture access.';
      });
    } finally {
      capturing = false;
    }
  }

  let accel = $state('');
  let loading = $state(true);
  let recording = $state(false);
  let saveError = $state('');
  /** The chord being saved ('' = turning it off); null when idle. Every
   *  control disables meanwhile and the one that fired reads "…ing". */
  let saving = $state<string | null>(null);
  // The shell couldn't report the chord (an older app build): '' would read
  // as "disabled" and offer Reset/Disable against a value we never saw.
  let unavailable = $state(false);

  $effect(() => {
    if (!isDesktopApp) {
      loading = false;
      return;
    }
    void (async () => {
      try {
        const { invoke } = await import('#desktop/core');
        accel = await invoke<string>('snip_get_shortcut');
      } catch {
        // Older shell without the command; leave the section read-only.
        unavailable = true;
      } finally {
        loading = false;
      }
    })();
  });

  async function save(next: string): Promise<void> {
    if (loading || unavailable || saving !== null) return;
    saveError = '';
    saving = next;
    try {
      const { invoke } = await import('#desktop/core');
      await invoke('snip_set_shortcut', { accel: next });
      accel = next;
      toasts.success(next ? `Snip shortcut set to ${pretty(next)}` : 'Snip shortcut disabled');
    } catch (e) {
      saveError = loadErrorText(e);
    } finally {
      saving = null;
    }
  }

  let changeBtn = $state<HTMLButtonElement | null>(null);
  async function restoreFocus(): Promise<void> {
    await tick();
    if (document.activeElement === document.body) changeBtn?.focus();
  }

  function onRecordKey(e: KeyboardEvent): void {
    if (e.key === 'Tab' && !e.metaKey && !e.ctrlKey && !e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === 'Escape') {
      recording = false;
      void restoreFocus();
      return;
    }
    // Wait for a non-modifier key with at least one modifier (lib/chords).
    const chord = chordFromKey(e);
    if (!chord) return;
    recording = false;
    saveError = shortcutConflict(chord);
    if (saveError) { void restoreFocus(); return; }
    void save(chord).then(restoreFocus);
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('snipping')} subtitle="One-gesture screenshots: capture, annotate, paste" />
  <PageBody width="readable">
  <SectionIntro>Capture and annotate a screen region, with each edit copied to your clipboard.</SectionIntro>

  <div class="card snip-card">
    <div class="snip-row">
      <div class="row-text">
        <span class="row-title">Capture on the Mac running Otto</span>
        <span class="row-desc">{isDesktopApp ? 'Use ⌘⇧S, File → Take Snip or the command palette.' : 'Start here, then select a region on that Mac. The editor opens in this browser.'}</span>
      </div>
      <div class="row-controls">
        <button class="btn primary" disabled={capturing} onclick={() => void capture()}><Icon name="image" size={13} /> {capturing ? 'Capturing…' : captureError ? 'Try capture again' : 'Take a snip'}</button>
      </div>
    </div>
    {#if captureError}<div class="error" use:announceShown={{ text: captureError, assertive: true }}>{captureError}</div>{/if}
  </div>

  {#if isDesktopApp}
    <div class="card snip-card">
      <div class="snip-row">
        <div class="row-text">
          <span class="row-title">Global shortcut</span>
          <span class="row-desc">
            Works system-wide while Otto is running. Press it, drag a region (Space toggles
            window mode, Esc cancels), and the annotation editor opens with the capture already
            copied.
          </span>
        </div>
        <div class="row-controls">
          {#if recording}
            <input dir="auto"
              class="input recorder"
              use:focusOnMount
              readonly data-shortcut-recorder
              aria-label="Press the new shortcut"
              placeholder="Press keys… (Esc cancels)"
              onkeydown={onRecordKey}
              onblur={() => (recording = false)}
            />
          {:else if unavailable}
            <span class="row-desc">This version of the app can’t change the shortcut — update Otto.</span>
          {:else}
            <kbd class="chord" data-accel={accel} title={accel || 'No shortcut'}>{loading ? '…' : accel ? pretty(accel) : 'Off'}</kbd>
            <button bind:this={changeBtn} class="btn small" disabled={loading || saving !== null} onclick={() => (recording = true)}>
              {saving !== null && saving !== '' && saving !== DEFAULT_ACCEL ? 'Saving…' : accel ? 'Change…' : 'Set…'}
            </button>
            {#if !loading && accel !== DEFAULT_ACCEL}
              <button class="btn small ghost" disabled={loading || saving !== null} onclick={() => void save(DEFAULT_ACCEL)}>
                {saving === DEFAULT_ACCEL ? 'Resetting…' : `Reset to ${pretty(DEFAULT_ACCEL)}`}
              </button>
            {/if}
            {#if accel}
              <button class="btn small ghost" disabled={loading || saving !== null} onclick={() => void save('')}>{saving === '' ? 'Turning off…' : 'Turn off'}</button>
            {/if}
          {/if}
        </div>
      </div>
      {#if saveError}
        {@const saveErrText = `Couldn’t set the shortcut: ${saveError}. It may already belong to another app — try a different chord.`}
        <div class="error" use:announceShown={{ text: saveErrText, assertive: true }}>{saveErrText}</div>
      {/if}
    </div>
  {:else}
    <div class="card snip-card">
      <div class="row-text">
        <span class="row-title">Global shortcut</span>
        <span class="row-desc">
          Global shortcuts and File → Take Snip are available in the Mac app.
        </span>
      </div>
    </div>
  {/if}

  </PageBody>
</div>

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .snip-card {
    max-width: var(--settings-col);
    padding: 14px 16px;
    margin-bottom: 12px;
  }
  .snip-row {
    display: flex;
    align-items: center;
    gap: 16px;
    flex-wrap: wrap;
  }
  .row-text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1;
    min-width: 240px;
  }
  .row-title {
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .row-desc {
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .row-controls {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .chord {
    font-family: var(--font-ui);
    font-size: var(--fs-m);
    padding: 2px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    min-width: 56px;
    text-align: center;
  }
  .recorder {
    width: 220px;
    border-color: var(--accent);
  }
  .error {
    margin-top: 10px;
    color: var(--danger);
    font-size: var(--fs-s);
  }
</style>
