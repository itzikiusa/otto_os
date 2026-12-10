<script lang="ts">
  // The source repository card (DESIGN §9 "Source repository", mockup 8 ①):
  // its release and hotfix branches and tags by a plain "name contains"
  // filter (comma-separated words, any of them, not case-sensitive, not a
  // pattern), read when the tab opens and on Refresh, newest first. Each
  // row: name, when it was made (an annotated tag's date, else its commit's;
  // none when the daemon could not fetch them), kind, commit, and the
  // environments whose version was built from that commit. Kept: the filter
  // text and the kind.
  import { untrack } from 'svelte';
  import Badge from '../../../../lib/components/Badge.svelte';
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import RelTime from '../../../../lib/components/RelTime.svelte';
  import VirtualList from '../../../../lib/components/VirtualList.svelte';
  import type { JenkinsEnvRow } from '../../../../lib/api/types';
  import { envStore } from './envStore.svelte';
  import { getEnvViewState, setEnvViewState, type SourceKind } from './envState';
  import { runningIn, shortSha } from './envModel';

  interface Props {
    controller: string;
    job: string;
    repo: string;
    /** The link's saved releases filter. */
    saved: string;
    rows: readonly JenkinsEnvRow[];
  }
  let { controller, job, repo, saved, rows }: Props = $props();
  // The rows' versions: the read fetches and names their source commits (the
  // table's By column), found by tip or release even outside the filter.
  const commitsOf = (rs: readonly JenkinsEnvRow[]) => rs.flatMap((r) => (r.source_commit && r.version ? [r.version] : []));

  // svelte-ignore state_referenced_locally
  const kept = getEnvViewState(controller, job);
  // svelte-ignore state_referenced_locally
  let filter = $state(kept.filter ?? saved);
  let kind = $state<SourceKind>(kept.kind);
  const src = $derived(envStore.source(controller, job));
  const refs = $derived((src.data?.refs ?? []).filter((r) => kind === 'all' || r.kind === kind));

  let timer: ReturnType<typeof setTimeout> | undefined;
  let first = true;
  $effect(() => {
    const f = filter.trim();
    untrack(() => {
      clearTimeout(timer);
      const go = () => envStore.loadSources(controller, job, f, false, commitsOf(rows));
      if (first) go();
      else timer = setTimeout(go, 400);
      first = false;
    });
    return () => clearTimeout(timer);
  });
  function setFilter(v: string): void {
    filter = v;
    setEnvViewState(controller, job, { filter: v });
  }
  function setKind(k: SourceKind): void {
    kind = k;
    setEnvViewState(controller, job, { kind: k });
  }
  const KINDS: { id: SourceKind; label: string }[] = [
    { id: 'all', label: 'Branches and tags' },
    { id: 'branch', label: 'Branches' },
    { id: 'tag', label: 'Tags' },
  ];
</script>

<section class="ecard" aria-label="Source repository" data-testid="jk-env-sources">
  <header>
    <h4>Source repository</h4>
    <code class="repo" title={repo}>{repo}</code>
    <span class="spacer"></span>
    <label class="dim" for="jk-env-filter-{job}">name contains</label>
    <input
      id="jk-env-filter-{job}"
      class="input filter"
      dir="ltr"
      value={filter}
      placeholder="release, hf"
      autocomplete="off"
      spellcheck="false"
      oninput={(e) => setFilter(e.currentTarget.value)}
    />
    <div class="segmented" role="group" aria-label="Kind">
      {#each KINDS as k (k.id)}
        <button type="button" class:active={kind === k.id} aria-pressed={kind === k.id} onclick={() => setKind(k.id)}>{k.label}</button>
      {/each}
    </div>
  </header>
  <LoadState what="the source repository" loading={src.loading} error={src.error} empty={!refs.length} onretry={() => envStore.loadSources(controller, job, filter.trim(), true, commitsOf(rows))}>
    {#snippet emptyView()}<p class="dim note">Nothing matches “{filter}”.</p>{/snippet}
    <div class="list" style:block-size="{Math.min(refs.length, 10) * 36}px">
      <VirtualList items={refs} estimateHeight={36} key={(r) => `${r.kind}:${r.name}`}>
        {#snippet row(r)}
          {@const envs = runningIn(r, rows)}
          <div class="ref">
            <span class="mono name" title={r.name}>{r.name}</span>
            <span class="dim"><RelTime iso={r.date} fallback="" /></span>
            <span class="dim">{r.kind}</span>
            <span class="mono dim">{shortSha(r.commit)}</span>
            <span class="envs">{#each envs as e (e)}<Badge tone="ok" label={e} />{/each}</span>
          </div>
        {/snippet}
      </VirtualList>
    </div>
    {#if src.data?.truncated}<p class="dim note">Showing the first {src.data.refs.length}; narrow the filter.</p>{/if}
  </LoadState>
</section>

<style>
  .ecard {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    min-width: 0;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-block-end: 1px solid var(--border);
  }
  h4 {
    margin: 0;
    font-size: var(--fs-m);
  }
  .repo {
    max-inline-size: 24ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .filter {
    inline-size: 14em;
    max-inline-size: 100%;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .spacer {
    flex: 1;
  }
  .note {
    margin: 8px 12px;
  }
  .list {
    max-block-size: 50vh;
  }
  /* The list scrolls inside its box: past ten refs it overflowed the card. */
  .list > :global(.vlist) {
    block-size: 100%;
  }
  .ref {
    display: grid;
    grid-template-columns: minmax(0, 2fr) 72px 56px 72px minmax(0, 2fr);
    gap: 8px;
    align-items: center;
    block-size: 36px;
    padding-inline: 12px;
    font-size: var(--fs-s);
    border-block-end: 1px solid var(--border);
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .envs {
    display: flex;
    gap: 4px;
    overflow: hidden;
  }
  @media (max-width: 640px) {
    .ref {
      grid-template-columns: minmax(0, 1fr) auto auto;
    }
    .ref > :nth-child(3),
    .ref > :nth-child(4) {
      display: none;
    }
  }
</style>
