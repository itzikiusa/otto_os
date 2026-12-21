<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import { scheduledTasksApi } from '../../lib/api/scheduledTasks';
  import { loadErrorText } from '../../lib/loadError';
  import { savedDestWhere } from '../../lib/confirmOutward';
  import { addresses, type Address, type Target } from './recovery';
  let { targets = $bindable(), start = $bindable(), end = $bindable(), age = $bindable(), heartbeat = $bindable(), tz, destination }: {
    targets: Target[]; start: string; end: string; age: number | undefined; heartbeat: number | undefined; tz: string; destination: Address;
  } = $props();
  let sample = $state('');
  let error = $state('');
  let loading = $state(false);
  let result = $state<{sample: string; text: string} | null>(null);
  async function preview() {
    loading = true;
    error = '';
    const sent = sample;
    try { result = { sample: sent, ...(await scheduledTasksApi.redactions(sent)) }; }
    catch (e) { error = loadErrorText(e); }
    finally { loading = false; }
  }
</script>
<details open={!!(targets.length || start || age || heartbeat)}>
  <summary>Recipients, quiet hours and redaction preview</summary>
  {#each targets as target, i (i)}
    <div class="options">
      <label class="field">Also send to
        <select class="input" bind:value={target.kind} onchange={() => (target.address = '')}>
          <option value="slack">Slack</option><option value="telegram">Telegram</option>
          <option value="email">Email</option><option value="webhook">Webhook</option>
        </select>
      </label>
      <label class="field">{target.kind === 'email' ? 'Email address' : target.kind === 'webhook' ? 'Webhook URL' : 'Channel or chat ID'}
        <input class="input" dir="ltr" bind:value={target.address} required />
      </label>
      <button class="btn small" type="button" onclick={() => targets.splice(i, 1)}>Remove</button>
    </div>
  {/each}
  {#if targets.length < 7}
    <button type="button" class="btn small" onclick={() => targets.push({kind:'email',address:''})}>Add recipient</button>
  {/if}
  <p>Tasks still run during quiet hours. Delivery waits until the window ends in {tz}.</p>
  <div class="options">
    <label class="field">Quiet from<input class="input" type="time" bind:value={start}/></label>
    <label class="field">Until<input class="input" type="time" bind:value={end}/></label>
    <label class="field">Expire after (min)<input class="input" type="number" min="1" max="43200" placeholder="No limit" bind:value={age}/></label>
  </div>
  <label class="field">Empty runs per heartbeat
    <input class="input" type="number" min="2" max="100" placeholder="Off" bind:value={heartbeat} />
  </label>
  <p>Counts successful silent shell commands and agent reports containing only <code>NO_FINDINGS</code>. Include that instruction in your prompt.</p>
  <label class="field">Sample report
    <textarea class="input" rows="2" dir="auto" maxlength="8192" bind:value={sample} placeholder="Use example data. Preview stays in Otto."></textarea>
  </label>
  <button type="button" class="btn small" disabled={loading || !sample.trim()} onclick={() => void preview()}>{loading ? 'Checking…' : 'Preview redactions'}</button>
  {#if error}<LoadState what="redaction preview" variant="compact" {error} empty onretry={() => void preview()} />{/if}
  {#if result && result.sample === sample}
    {#each addresses(destination) as d, index (index)}
      <strong>{savedDestWhere(d)}</strong>
      <pre>{result.text}</pre>
    {/each}
    <p>All recipients use the same filter. Review sensitive information before enabling delivery.</p>
  {/if}
</details>
<style>
  details { min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  summary { cursor: pointer; padding-block: var(--sp-2); }
  .options { display: flex; flex-wrap: wrap; gap: var(--sp-2); align-items: end; }
  .options label { flex: 1 1 140px; min-inline-size: 0; }
  .options label { margin-block: 0; }
  pre { white-space: pre-wrap; max-block-size: 25vh; overflow: auto; }
  strong { display: block; margin-block-start: var(--sp-2); }
</style>
