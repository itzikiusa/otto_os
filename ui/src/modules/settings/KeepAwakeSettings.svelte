<script lang="ts">
  // Settings → Keep awake (desktop app only): its global shortcut, which
  // turns keep awake on indefinitely, or off (keep_awake.rs). The durations
  // themselves live in the menu bar and ⌘K.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { isDesktopApp } from '../../lib/desktop';
  import { sectionLabel } from './sections';
  const host = location.hostname;
  const destination = isDesktopApp ? 'this Mac' : host && !['localhost', '127.0.0.1', '[::1]'].includes(host) ? `the Mac running Otto at ${host}` : 'the Mac running Otto';
  import SectionIntro from './SectionIntro.svelte';
  import ShortcutRow from './ShortcutRow.svelte';
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('keep-awake')} subtitle="Prevent display and system sleep" />
  <PageBody width="readable">
    <SectionIntro>Prevent idle and display sleep for a duration you choose from the menu bar or ⌘K.</SectionIntro>
    <div class="card ka-card">
      {#if isDesktopApp}
        <ShortcutRow id="keep-awake" desc="Turns keep awake on indefinitely, or off, from any app." />
      {:else}
        <span class="row-desc">Open the Otto desktop app on {destination} to choose a duration or check the current timer.</span>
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
  .ka-card {
    max-width: var(--settings-col);
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .row-desc {
    overflow-wrap: anywhere;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
