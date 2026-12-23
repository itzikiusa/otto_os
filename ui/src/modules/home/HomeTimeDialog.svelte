<script lang="ts">
  // ⋯ → Time zone and quiet hours: one setting for Catch up and Timeline.
  import TimezoneList from '../../lib/pick/TimezoneList.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { isValidClock, isValidTimezone } from './briefing/prefs';
  import { homeTime } from './homeTime.svelte';

  let { onclose }: { onclose: () => void } = $props();

  let timezone = $state(homeTime.timezone);
  let quiet = $state(homeTime.quietHours.enabled);
  let start = $state(homeTime.quietHours.start);
  let end = $state(homeTime.quietHours.end);
  let error = $state('');

  function save(e: Event): void {
    e.preventDefault();
    const tz = timezone.trim();
    if (!isValidTimezone(tz)) { error = 'Enter a valid IANA timezone (for example, UTC or America/New_York).'; return; }
    if (quiet && (!isValidClock(start) || !isValidClock(end))) { error = 'Quiet hours must use 24-hour HH:MM times.'; return; }
    // Hours left half-typed while the box is off are not worth an error.
    const hours = { enabled: quiet, start: isValidClock(start) ? start : '22:00', end: isValidClock(end) ? end : '08:00' };
    if (!homeTime.save({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' }, tz, hours)) {
      error = 'Couldn’t save these preferences on this device.';
      return;
    }
    toasts.success('Time preferences saved', 'Catch up and Timeline use them on this device.');
    onclose();
  }
</script>

<Modal title="Time zone and quiet hours" width={440} {onclose}>
  <form id="home-time-form" onsubmit={save}>
    <p>For Catch up and Timeline, in this workspace on this device. Quiet hours only mark a time: Otto sends nothing on its own.</p>
    <label class="field">
      <span>Timezone (IANA)</span>
      <input type="text" class="input" dir="ltr" bind:value={timezone} placeholder="UTC" list="home-tz-list" />
    </label>
    <TimezoneList id="home-tz-list" />
    <label class="check"><input type="checkbox" bind:checked={quiet} /><span>Mark quiet hours</span></label>
    {#if quiet}
      <div class="hours">
        <label class="field"><span>Quiet start (HH:MM)</span><input type="text" class="input" dir="ltr" bind:value={start} placeholder="22:00" /></label>
        <label class="field"><span>Quiet end (HH:MM)</span><input type="text" class="input" dir="ltr" bind:value={end} placeholder="08:00" /></label>
      </div>
    {/if}
    {#if error}<p class="failure" use:announceShown={error}>{error}</p>{/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="submit" class="btn primary" form="home-time-form">Save preferences</button>
  {/snippet}
</Modal>

<style>
  form { display: flex; flex-direction: column; gap: var(--sp-5); }
  p { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .failure { color: var(--danger); overflow-wrap: anywhere; }
  .field { display: flex; flex: 1 1 140px; flex-direction: column; gap: var(--sp-2); min-inline-size: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .check { display: inline-flex; align-items: center; gap: var(--sp-4); min-block-size: 32px; font-size: var(--fs-m); color: var(--text); }
  .hours { display: flex; flex-wrap: wrap; gap: var(--sp-5); }
  @media (max-width: 640px), (pointer: coarse) {
    .check, .field input { min-block-size: 44px; }
  }
</style>
