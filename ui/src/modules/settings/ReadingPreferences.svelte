<script lang="ts">
  import { reading, setReading, setCodeZoom } from '../../lib/reading.svelte';
  import SettingToggle from './SettingToggle.svelte';
</script>

<div class="section-title">Reading and motion</div>
<div class="reading-choices">
  <label>Code text
    <select class="input" value={String(reading.code)} onchange={e => setCodeZoom(e.currentTarget.value)}>
      {#each [100, 110, 125, 150, 175, 200] as amount}
        <option value={String(amount)}>{amount}%</option>
      {/each}
    </select>
  </label>
  <SettingToggle label="Reduce motion" checked={reading.reduced}
    hint="Skip transitions and animations. Otto also follows your system setting."
    onchange={value => setReading('reduced', value)} />
  <SettingToggle label="Pause automatic scrolling" checked={reading.pause}
    hint="Keep your place while new replies arrive."
    onchange={value => setReading('pause', value)} />
  <SettingToggle label="Quiet screen sharing" checked={reading.presenting}
    hint="Temporarily stop animations in this window until you turn this off or reload."
    onchange={value => { reading.presenting = value; }} />
</div>

<style>
  .reading-choices { max-inline-size: var(--settings-col); }
  label { display: flex; align-items: center; flex-wrap: wrap; justify-content: space-between; gap: 8px; padding-block: 6px; font-size: var(--fs-m); }
  select { inline-size: auto; max-inline-size: 100%; }
</style>
