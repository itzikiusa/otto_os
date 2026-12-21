<script lang="ts">
  // Factory's home: a triage QUEUE. Groups in the order a person acts on them
  // — Needs you (once, at the top), In progress, Waiting, Stopped or failed,
  // Finished this week. Every row is one InboxRow: repository … the state
  // WORD (with its glyph), the key and title, then the `now` line, the
  // six-step track, wall time, cost (≈ when estimated) and what it waits on.
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import type { FactoryItemSummary } from '../../lib/api/types';
  import { costLabel, costTitle, formatDuration, KIND_LABEL, stateWord, type QueueGroup } from './factoryModel';
  import StageTrack from './StageTrack.svelte';

  interface Props {
    groups: readonly QueueGroup[];
    onopen: (id: string) => void;
    onmenu: (e: MouseEvent, it: FactoryItemSummary) => void;
  }
  let { groups, onopen, onmenu }: Props = $props();
</script>

<div class="queue" data-testid="factory-queue">
  {#each groups as g (g.id)}
    <section class="q-group" data-group={g.id} data-testid="queue-group-{g.id}">
      <InboxFold label={g.label} count={g.items.length}>
        {#each g.items as it (it.id)}
          {@const w = stateWord(it.state)}
          <InboxRow
            title="{it.key} · {it.title}"
            project={it.repo_name}
            word={w.word}
            tone={w.tone}
            strong={it.state === 'needs_you' || it.state === 'failing' || it.state === 'failed'}
            onPage
            state={it.state}
            testid="queue-row-{it.key}"
            tip={it.now}
            onclick={() => onopen(it.id)}
            oncontextmenu={(e) => onmenu(e, it)}
          >
            {#snippet context()}
              <span class="q-ctx"><StatusGlyph status={w.glyph} size={14} /><span>{KIND_LABEL[it.kind]}</span></span>
            {/snippet}
            {#snippet line3()}
              <span class="q-l3">
                <StageTrack stages={it.stages} />
                <span class="q-now ellipsis" dir="auto">{it.now}{it.waiting_on ? ` · Waiting on ${it.waiting_on}` : ''}</span>
                <span class="q-meta">
                  <span title="Wall time">{formatDuration(it.elapsed_secs)}</span>
                  {#if costLabel(it.cost)}<span title={costTitle(it.cost)}>{costLabel(it.cost)}</span>{/if}
                  {#if it.pr}<span>PR #{it.pr.number}</span>{/if}
                </span>
              </span>
            {/snippet}
          </InboxRow>
        {/each}
      </InboxFold>
    </section>
  {/each}
</div>

<style>
  .queue {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    padding-block: var(--sp-4) var(--sp-8);
  }
  .q-ctx {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    color: var(--text-dim);
    font-size: var(--fs-s);
    flex: none;
  }
  .q-l3 {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-inline-size: 0;
    inline-size: 100%;
  }
  .q-now {
    flex: 1;
    min-inline-size: 0;
  }
  .q-meta {
    flex: none;
    display: inline-flex;
    gap: var(--sp-4);
    font-variant-numeric: tabular-nums;
  }
</style>
