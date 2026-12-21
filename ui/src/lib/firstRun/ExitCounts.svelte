<script lang="ts">
  import { lsGet, lsSet, lsRemove } from '../storage';
  import { LEARNING_KEY, readCounts, STEP_NAMES } from './starter';
  let counts = $state(readCounts(lsGet(LEARNING_KEY)));
  let error = $state(false);
  function change(enabled: boolean) {
    if (enabled) lsSet(LEARNING_KEY, STEP_NAMES.map(() => 0).join(','));
    else lsRemove(LEARNING_KEY);
    counts = readCounts(lsGet(LEARNING_KEY));
    error = !!counts !== enabled;
  }
</script>

<details>
  <summary>Setup privacy</summary>
  <p>Optionally count the step where setup closes or reloads before Finish. These five totals stay in this browser profile until cleared. They include no names, paths, prompts or timestamps. Turning this off clears them.</p>
  <label><input type="checkbox" checked={!!counts} onchange={(e) => change(e.currentTarget.checked)} /> Count unfinished setup visits</label>
  {#if counts}<p>{STEP_NAMES.map((name, i) => name + ' ' + counts?.[i]).join(' · ')}</p>{/if}
  <span role="status">{error ? 'Couldn’t change the preference. Check local storage permissions.' : ''}</span>
</details>

<style>
  details { margin-block: 12px; line-height: 1.5; font-size: var(--fs-s); }
  summary { cursor: pointer; color: var(--text-dim); }
</style>
