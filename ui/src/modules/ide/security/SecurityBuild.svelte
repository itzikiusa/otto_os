<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { onMount } from 'svelte';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsBuildSummary, JenkinsController } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { ws } from '../../../lib/stores/workspace.svelte';

  import type { ReviewTrail } from './reviewTrail';

  let { onadd }: { onadd: (line: string, build: NonNullable<ReviewTrail['build']>) => void } = $props();
  let controllers = $state.raw<JenkinsController[]>([]);
  let controller = $state('');
  let job = $state('');
  let builds = $state.raw<JenkinsBuildSummary[]>([]);
  let loading = $state(true);
  let error = $state('');
  let lookedUp = $state(false);
  const name = $derived(controllers.find(c => c.id === controller)?.name);
  onMount(() => { void load(); });

  async function load() {
    error = '';
    loading = true;
    try {
      if (!controller) {
        controllers = (await jenkinsApi.listControllers()).filter(c => !c.workspace_id || c.workspace_id === ws.currentId);
        controller = controllers[0]?.id ?? '';
      } else {
        builds = (await jenkinsApi.job(controller, job.trim())).builds;
        lookedUp = true;
      }
    } catch (e) { error = loadErrorText(e); }
    finally { loading = false; }
  }

  function clear() { lookedUp = false; error = ''; builds = []; }
</script>

{#if controllers.length}
  <label>Jenkins controller
    <select class="input" disabled={loading} bind:value={controller} onchange={clear}>
      {#each controllers as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
    </select>
  </label>
  <label>Job path
    <input dir="ltr" class="input" placeholder="team/service/main" disabled={loading} bind:value={job} oninput={clear} />
  </label>
  <button type="button" class="btn" disabled={loading || !job.trim()} onclick={load}>Look up builds</button>
{/if}
{#if error}
  <LoadState variant="compact" what="Jenkins" {error} empty onretry={load} />
{:else if loading}
  <LoadState variant="compact" what="Jenkins" loading empty />
{:else if !controllers.length}
  <span>Connect Jenkins in CI to add a build reference.</span>
{:else if lookedUp && !builds.length}
  <span>No recent builds for this job.</span>
{:else if builds.length}
  <span>Add a build reference to your draft. No logs or artifacts are included.</span>
  <div class="builds">
    {#each builds as b (b.number)}
      {@const status = b.building ? 'Running' : b.result || 'Unknown'}
      <button class="btn small" type="button"
        onclick={() => onadd(`Jenkins · ${name} · ${job.trim()} #${b.number} · ${status} · ${new Date(b.timestamp).toISOString()}`,
          { controllerId: controller, job: job.trim(), number: b.number })}>
        Add #{b.number} · {status} · {formatDateTime(b.timestamp)}
      </button>
    {/each}
  </div>
{/if}

<style>
  .builds { display: grid; gap: var(--sp-2); max-block-size: 28vh; overflow: auto; }
  .builds button { white-space: normal; block-size: auto; min-block-size: 32px; }
</style>
