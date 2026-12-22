<script lang="ts">
  import { getDateTimeFormat } from '../../../lib/intlCache';
  // The flow's story — the root thread's body (docs/features/thread-flows.md,
  // "The story"): the person's request, then each stage and every worker
  // thread it opened, in order, with the run's questions, decisions, review
  // scores and pull request between them. Entries mount their conversation
  // only while open (FlowStoryEntry).
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { authedBlobUrl } from '../../../lib/api/client';
  import { flowAttachmentPath } from '../../../lib/api/thread-flows';
  import { isHttpUrl } from '../../../lib/safeUrl';
  import FlowBadge from './FlowBadge.svelte';
  import FlowFactory from './FlowFactory.svelte';
  import { flowRunState } from './flowRunState.svelte';
  import FlowStoryEntry from './FlowStoryEntry.svelte';
  import { checkMeta, durationLabel, questionMeta, reviewRoundLabel, stepMeta } from './flowModel';
  import { continueReadsFrom, flowStory, type StoryItem } from './flowStory';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { sessionId, workspaceId }: { sessionId: string; workspaceId: string | null } = $props();
  $effect(() => {
    const sid = sessionId;
    const wid = workspaceId;
    if (wid) untrack(() => void threadFlows.ensureForSession(wid, sid));
  });
  const snap = $derived(threadFlows.snapshotFor(sessionId));
  const story = $derived(snap && flowRunState.viewFor(snap.run.id) === 'history' ? flowStory(snap) : null);
  const adopts = $derived(snap ? continueReadsFrom(snap) : null);
  /** An attached image's `src`, fetched with the session's auth; revoked when it goes. */
  function blobSrc(img: HTMLImageElement, path: string): { destroy(): void } {
    let url: string | null = null;
    let gone = false;
    authedBlobUrl(path).then((u) => {
      if (gone) URL.revokeObjectURL(u);
      else img.src = url = u;
    }).catch(() => (img.alt = `${img.alt} (couldn’t load)`));
    return { destroy: () => { gone = true; if (url) URL.revokeObjectURL(url); } };
  }
  const STORY_TIME_FMT = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  const when = (at: string): string => {
    const d = new Date(at);
    return Number.isNaN(d.getTime()) ? at : STORY_TIME_FMT.format(d);
  };
  /** A round divider before the first item of each round. */
  function newRound(items: readonly StoryItem[], i: number): number | null {
    const r = items[i].round;
    if (r == null) return null;
    for (let j = i - 1; j >= 0; j--) if (items[j].round != null) return items[j].round === r ? null : r;
    return r;
  }
</script>

{#if snap && snap.run.root_session_id === sessionId}
  {#key snap.run.id}
  <FlowFactory {snap}>
  {#if story}
  <section class="fst" aria-label="The flow’s story" data-testid="flow-story">
    <article class="fst-card" data-testid="flow-story-prompt">
      <p class="fst-who"><Icon name="user" size={12} /> You asked <time datetime={story.at}>{when(story.at)}</time></p>
      <p class="fst-prompt" dir="auto">{story.prompt}</p>
      {#if snap.run.attachments?.length}
        <ul class="fst-files" aria-label="Attached files">
          {#each snap.run.attachments as a, n (n)}
            <li>
              {#if a.mime.startsWith('image/')}
                <img class="fst-thumb" alt={a.name} title={a.name} use:blobSrc={flowAttachmentPath(snap.run.id, n)} />
              {:else}
                <span class="fst-file" title={a.name}><Icon name="file" size={12} />{a.name}</span>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </article>
    {#each story.stages as s (s.key)}
      <section class="fst-stage" id="flow-story-stage-{s.step?.id ?? 'other'}" data-testid="flow-story-stage-{s.step?.step_key ?? 'other'}" aria-labelledby="flow-story-h-{s.key}">
        <h3 class="fst-h" id="flow-story-h-{s.key}">
          <span class="ellipsis">{s.title}{s.step && s.step.iteration > 0 ? ` · round ${s.step.iteration}` : ''}</span>
          {#if s.step}<FlowBadge meta={stepMeta(s.step.status)} />{/if}
          {#if s.step?.active_secs}<span class="fst-dim">{durationLabel(s.step.active_secs)}</span>{/if}
        </h3>
        {#if s.step?.output_summary}
          <details class="fst-sum"><summary title="Show the whole summary"><span class="fst-sum-text" dir="auto">{s.step.output_summary}</span></summary></details>
        {/if}
        <ol class="fst-items">
          {#each s.items as it, i (it.key)}
            {@const round = newRound(s.items, i)}
            {#if round != null}<li class="fst-round" aria-hidden="true">Round {round}</li>{/if}
            {#if it.kind === 'thread'}
              <FlowStoryEntry entry={it} {snap} {workspaceId} adopts={adopts === it.sessionId} />
            {:else if it.kind === 'question'}
              <li class="fst-event" data-testid="flow-story-question-{it.question.id}">
                <Icon name="help" size={12} />
                <span class="fst-event-text" dir="auto">{it.question.question}{#if it.question.answer}{' — '}<strong>{it.question.answer}</strong>{/if}</span>
                <FlowBadge meta={questionMeta(it.question.status)} />
              </li>
            {:else if it.kind === 'decision'}
              <li class="fst-event" data-testid="flow-story-decision-{it.check.id}">
                <Icon name="listCheck" size={12} />
                <span class="fst-event-text" dir="auto">{it.check.title}: {it.check.decision?.decision.replace('_', ' ')}{it.check.decision?.note ? ` — ${it.check.decision.note}` : ''}</span>
                <FlowBadge meta={checkMeta(it.check.status)} />
              </li>
            {:else}
              <li class="fst-event" data-testid="flow-story-scores-{it.round}"><Icon name="check" size={12} /><span class="fst-event-text">{reviewRoundLabel(it.scores)}</span></li>
            {/if}
          {/each}
        </ol>
      </section>
    {/each}
    {#each story.tail as pr (pr.key)}
      <p class="fst-event fst-pr" data-testid="flow-story-pr"><Icon name="pr" size={12} />{#if isHttpUrl(pr.url)}<a href={pr.url} target="_blank" rel="noopener noreferrer">#{pr.number} {pr.title}</a>{:else}<span>#{pr.number} {pr.title}</span>{/if}</p>
    {/each}
  </section>
  {/if}
  </FlowFactory>
  {/key}
{:else if !snap && threadFlows.sessionLookup[sessionId]?.loading}
  <Skeleton rows={4} height={24} />
{:else if !snap && threadFlows.sessionLookup[sessionId]?.error}
  <LoadState what="this flow" variant="compact" error={threadFlows.sessionLookup[sessionId]?.error}
    onretry={() => { if (workspaceId) void threadFlows.ensureForSession(workspaceId, sessionId, true); }} />
{/if}

<style>
  .fst {
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding-block-end: 16px;
  }
  .fst-card {
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .fst-who {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 0 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fst-prompt {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fst-files {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
  }
  /* src arrives from the authed fetch (blobSrc); nothing shows until then */
  .fst-thumb:not([src]) {
    visibility: hidden;
  }
  .fst-thumb {
    display: block;
    inline-size: 96px;
    block-size: 64px;
    object-fit: cover;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .fst-file {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fst-stage {
    display: flex;
    flex-direction: column;
    gap: 6px;
    scroll-margin-block-start: 88px;
  }
  .fst-h {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .fst-dim {
    font-size: var(--fs-xs);
    font-weight: 400;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .fst-sum {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fst-sum summary {
    list-style: none;
    cursor: pointer;
  }
  .fst-sum summary::-webkit-details-marker {
    display: none;
  }
  .fst-sum-text {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fst-sum[open] .fst-sum-text {
    display: block;
    color: var(--text);
  }
  .fst-items {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .fst-round {
    margin-block-start: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .fst-event {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    margin: 0;
    padding-inline: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fst-event-text {
    flex: 1 1 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .fst-pr a {
    color: var(--accent-text);
  }
</style>
