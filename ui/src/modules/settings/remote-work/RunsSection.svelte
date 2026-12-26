<script lang="ts">
  // "Runs on other Macs": what this Mac sent, newest first. A row opens the
  // run with its live output, exit code and result files.
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import SettingsGroup from '../SettingsGroup.svelte';
  import RunOnMac from '../../../lib/remoteWork/RunOnMac.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteRun } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { usePagePoll } from '../../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { formatDuration } from '../../../lib/components/run/runFormat';
  import { runEnded, runSeconds, runWord } from '../../../lib/remoteWork/model';

  const STEP = 20;
  let runs = $state.raw<RemoteRun[]>([]);
  let limit = $state(STEP);
  let loading = $state(true);
  let error = $state('');
  let open = $state<string | null>(null);
  let seq = 0;
  const more = $derived(runs.length >= limit && limit < 200);

  async function load(quiet = false): Promise<boolean> {
    const mine = ++seq;
    if (!quiet) loading = true;
    try {
      const next = await remoteWorkApi.runs(limit);
      if (mine === seq) { runs = next; error = ''; }
      return true;
    } catch (e) {
      if (mine === seq) error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }
  $effect(() => { void load(); });
  useResourceSync({ kinds: ['remote_work'], refetch: () => load(true) });
  usePagePoll(() => (runs.some((r) => !runEnded(r.state)) ? load(true) : true), 10_000);

  function showMore(): void {
    limit = Math.min(200, limit + 40);
    void load(true);
  }
</script>

<SettingsGroup title="Runs on other Macs" testid="remote-runs">
  <LoadState what="the runs" variant="compact" {loading} {error} empty={!runs.length} onretry={() => void load()} rows={3}>
    {#snippet emptyView()}
      <EmptyState icon="terminal" variant="panel" title="Nothing has run on another Mac yet"
        body="Runs you start here, from the IDE’s run menu, or approve for an agent are listed for 30 days." />
    {/snippet}
    <div role="list" aria-label="Runs on other Macs">
      {#each runs as r (r.id)}
        {@const word = runWord(r)}
        {@const secs = runSeconds(r, now())}
        <div class="rw-item" role="listitem">
          <button class="rw-run" onclick={() => (open = r.id)}>
            <span class="rw-main">
              <span class="rw-name mono rw-cmd" dir="ltr" title={r.command}>{r.command}</span>
              <span class="rw-dim">{r.repo_name} on {r.computer_name}{' · '}<RelTime iso={r.created_at} />{#if secs != null}{' · '}{formatDuration(secs)}{/if}{#if r.files.length}{' · '}{r.files.length === 1 ? '1 result file' : `${r.files.length} result files`}{/if}</span>
            </span>
            {#if r.by_agent}<Badge variant="outline" label="Agent" title="An agent asked for this run" />{/if}
            <Badge tone={word.tone} live={word.live} label={word.label} status={r.state} />
          </button>
        </div>
      {/each}
    </div>
    {#if more}<button class="btn small rw-more" onclick={showMore}>Show older runs</button>{/if}
  </LoadState>
</SettingsGroup>

{#if open}<RunOnMac runId={open} onclose={() => { open = null; void load(true); }} />{/if}

<style>
  .rw-run {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .rw-run:hover .rw-cmd { text-decoration: underline; text-underline-offset: 2px; }
  .rw-more { justify-self: start; margin-block-start: 10px; }
  @media (max-width: 640px) {
    .rw-run { flex-wrap: wrap; }
    .rw-run .rw-main { flex-basis: 100%; }
  }
</style>
