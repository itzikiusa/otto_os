<script lang="ts">
  // Factory's home: a triage QUEUE. Groups in the order a person acts on them
  // — Needs you (once, at the top), In progress, Waiting, On hold, Stopped or
  // failed, Finished this week. Every row is one InboxRow: repository … the
  // state WORD (with its glyph), the key and title, then the `now` line, the
  // six-step track, the time agents worked, cost (≈ when estimated) and what
  // it waits on. A row that does not run carries what starts it, always in
  // sight, and ⋯ for the rest. ↑ / ↓ move between rows.
  import Icon from '../../lib/components/Icon.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { listNav } from '../../lib/components/side/listNav';
  import type { FactoryItemSummary } from '../../lib/api/types';
  import { asksYou, costLabel, costTitle, isGo, itemWord, KIND_LABEL, nowLine, startActions, workTime, workTimeTitle, type ItemAction, type QueueGroup, type Slots } from './factoryModel';
  import StageTrack from './StageTrack.svelte';

  interface Props {
    groups: readonly QueueGroup[];
    onopen: (id: string) => void;
    onmenu: (e: MouseEvent, it: FactoryItemSummary) => void;
    /** Start, move or continue a row that does not run. */
    onaction: (it: FactoryItemSummary, a: ItemAction) => void;
    /** The running items and the limit ("Start now" says when it goes over). */
    slots?: Slots | null;
    /** False: the person may only look; rows carry no actions. */
    canEdit: boolean;
  }
  let { groups, onopen, onmenu, onaction, slots = null, canEdit }: Props = $props();
  /** The two actions a row shows; Hold, and the rest, are in ⋯. */
  const onRow = (it: FactoryItemSummary): ItemAction[] => (canEdit ? startActions(it, slots).filter((a, i) => a.id !== 'hold' && !(a.id === 'start_over' && i > 0)) : []);
  const label = (it: FactoryItemSummary, a: ItemAction): string =>
    a.id === 'start' ? `Start ${it.key} now` : a.id === 'queue' ? `Put ${it.key} in the queue` : a.id === 'run_next' ? `Run ${it.key} next` : `${a.label}: ${it.key}`;
</script>

<div class="queue" data-testid="factory-queue" use:listNav={{ rows: 'button.tr-main' }}>
  {#each groups as g (g.id)}
    <section class="q-group" data-group={g.id} data-testid="queue-group-{g.id}">
      <InboxFold label={g.label} count={g.items.length}>
        {#each g.items as it (it.id)}
          {@const w = itemWord(it)}
          {@const acts = onRow(it)}
          <InboxRow
            title="{it.key} · {it.title}"
            project={it.repo_name}
            word={w.word}
            tone={w.tone}
            strong={asksYou(it) || it.state === 'failing' || it.state === 'failed'}
            onPage
            state={it.state}
            testid="queue-row-{it.key}"
            tip={it.state === 'failed' || it.state === 'failing' ? it.now : undefined}
            onclick={() => onopen(it.id)}
            oncontextmenu={(e) => onmenu(e, it)}
          >
            {#snippet context()}
              <span class="q-ctx"><StatusGlyph status={w.glyph} size={14} /><span>{KIND_LABEL[it.kind]}</span>{#if it.flow_name}<span class="q-flow ellipsis" title={it.flow_name}>· {it.flow_name}</span>{/if}</span>
            {/snippet}
            {#snippet actions()}
              {#each acts as a (a.id)}
                <button type="button" class="btn small" data-testid="queue-{a.id}-{it.key}" aria-label={label(it, a)} title={a.hint} onclick={(e) => { e.stopPropagation(); onaction(it, a); }}>{#if isGo(a)}<Icon name="play" size={12} />{/if}{a.label}</button>
              {/each}
              <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="More actions for {it.key}" title="More actions" data-testid="queue-more-{it.key}" onclick={(e) => { e.stopPropagation(); onmenu(e, it); }}><Icon name="more" size={14} /></button>
            {/snippet}
            {#snippet line3()}
              <span class="q-l3" data-acts={acts.map((a) => a.id).join(' ') || undefined}>
                <StageTrack item={it} />
                <span class="q-now ellipsis" dir="auto">{nowLine(it, slots)}</span>
                <span class="q-meta">
                  {#if it.active_secs}<span title={workTimeTitle(it)}>{workTime(it)}</span>{/if}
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
  /* The group's name starts where its rows' text does. */
  .queue :global(.if-label) {
    padding-inline: var(--sp-4);
  }
  /* What starts or continues a row is always in sight, not only under the pointer. */
  .queue :global(.tr-row:is([data-state='queued'], [data-state='failed'], [data-state='paused'], [data-state='stopped']) .tr-actions) {
    opacity: 1;
  }
  .q-ctx {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    color: var(--text-dim);
    font-size: var(--fs-s);
    flex: 0 1 auto;
    min-inline-size: 0;
  }
  .q-ctx > :global(*) {
    flex: none;
  }
  .q-ctx > .q-flow {
    flex: 0 1 auto;
    min-inline-size: 0;
  }
  .q-l3 {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-inline-size: 0;
    inline-size: 100%;
  }
  /* The line ends before the buttons that are always there. */
  .q-l3[data-acts] {
    padding-inline-end: 124px;
  }
  .q-l3[data-acts='start run_next'] {
    padding-inline-end: 216px;
  }
  .q-l3[data-acts='start queue'] {
    padding-inline-end: 252px;
  }
  .queue :global(.tr-actions) {
    gap: var(--sp-2);
  }
  @media (max-width: 640px) {
    .q-l3[data-acts] {
      padding-inline-end: 0;
    }
    /* The narrow row keeps its first action; the rest is in ⋯. */
    .queue :global(.tr-actions .btn:not(:first-child)) {
      display: none;
    }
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
