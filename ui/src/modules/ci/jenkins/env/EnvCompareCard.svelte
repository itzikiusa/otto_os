<script lang="ts">
  // Compare two environments (DESIGN §9 "What is shown", mockup 8 ⑤): what
  // moving `from`'s version into `to` would change — the version file's
  // difference between their branches and paths, or the source commits
  // between their two source commits when a source repository is linked.
  import PromotionHistory from './PromotionHistory.svelte';
  import Icon from '../../../../lib/components/Icon.svelte';
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import { envStore } from './envStore.svelte';
  import { plural } from '../../../../lib/plural';
  import { byIssue, promotion, diffLineKind, shortSha } from './envModel';

  interface Props {
    controller: string;
    job: string;
    from: string;
    to: string;
    onswap: () => void;
  }
  let { controller, job, from, to, onswap }: Props = $props();

  let mode = $state<'deploy' | 'source'>('deploy');
  $effect(() => envStore.loadCompare(controller, job, from, to));
  const cmp = $derived(envStore.compare(controller, job));
  const data = $derived(cmp.key === `${from}\n${to}` ? cmp.data : null);
  // git's file headers repeat the paths shown above the diff: hunks only.
  const lines = $derived.by(() => {
    const all = (data?.diff ?? '').split('\n').filter((l, i, a) => l || i < a.length - 1);
    const hunk = all.findIndex((l) => l.startsWith('@@'));
    return hunk > 0 ? all.slice(hunk) : all;
  });
</script>

<section class="ecard" aria-label="Compare {from} and {to}" data-testid="jk-env-compare">
  <header>
    <h4>{from} → {to}</h4>
    <span class="dim">what moving {from}'s version to {to} would change</span>
    <span class="spacer"></span>
    <button type="button" class="btn icon" aria-label="Swap" title="Swap" onclick={onswap}><Icon name="swap" size={13} /></button>
    {#if data?.source}
      <div class="segmented" role="group" aria-label="Show">
        <button type="button" class:active={mode === 'deploy'} aria-pressed={mode === 'deploy'} onclick={() => (mode = 'deploy')}>Deploy repo</button>
        <button type="button" class:active={mode === 'source'} aria-pressed={mode === 'source'} onclick={() => (mode = 'source')}>Source commits</button>
      </div>
    {/if}
  </header>
  <LoadState what="the comparison" loading={cmp.loading} error={cmp.error} empty={!data} onretry={() => envStore.loadCompare(controller, job, from, to, true)}>
    {#if data}
      {#if data.from.argocd_app && data.to.argocd_app && data.from.argocd_app !== data.to.argocd_app}
        {#key data}<PromotionHistory from={data.from.argocd_app} to={data.to.argocd_app} />{/key}
      {/if}
      {#if promotion(data.from, data.to)}<p class="note">{promotion(data.from, data.to)}</p>{/if}
      {#if mode === 'source' && data.source}
        {@const s = data.source}
        {#if s.note}<p class="dim note">{s.note}</p>{/if}
        {#if s.limited}<p class="dim note">{s.limited}</p>{/if}
        {#if !s.note && !s.ahead.length}
          <p class="dim note">No source commits are in {from} and not in {to}{s.behind.length ? ` (${to} has ${plural(s.behind.length, 'commit')} that ${from} does not)` : ''}.</p>
        {/if}
        <ul class="commits">
          {#each byIssue(s.ahead) as [key, commits] (key)}
            <li><strong>{key}</strong><span class="dim">{commits.length} waiting in {from}</span></li>
            {#each commits as c (c.sha)}
              <li><code>{shortSha(c.sha)}</code> <span class="subj">{c.subject}</span> <span class="dim">{c.author}</span></li>
            {/each}
          {/each}
        </ul>
        {#if s.ahead.length && s.behind.length}<p class="dim note">{to} also has {plural(s.behind.length, 'commit')} that {from} does not.</p>{/if}
      {:else}
        <p class="dim note mono">{data.from.version_path} · {data.from.branch} → {data.to.version_path} · {data.to.branch}</p>
        {#if !lines.length}
          <p class="dim note">The version files are the same.</p>
        {:else}
          <pre class="diff">{#each lines as l, i (i)}<span class={diffLineKind(l)}>{l}
</span>{/each}</pre>
        {/if}
      {/if}
    {/if}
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
  .diff {
    margin: 0;
    padding: 8px 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    overflow-x: auto;
    background: var(--syn-bg);
    color: var(--syn-fg);
  }
  .diff span {
    display: block;
    padding-inline: 12px;
    white-space: pre;
  }
  .diff .add {
    background: var(--success-soft);
  }
  .diff .del {
    background: var(--danger-soft);
  }
  .diff .meta {
    color: var(--text-dim);
  }
  .commits {
    list-style: none;
    margin: 0;
    padding: 4px 0;
  }
  .commits li {
    display: flex;
    gap: 8px;
    align-items: baseline;
    padding: 4px 12px;
    font-size: var(--fs-s);
    min-width: 0;
  }
  .subj {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
