<script lang="ts">
  // A run's activity log (shared run monitoring): time, who (You / Otto / the
  // agent's name) and what happened, newest first. Shows the latest `limit`
  // lines with "Show all" for the rest.
  import { formatTime } from '../../intlCache';
  import { plural } from '../../plural';
  import { logAuthor, type RunLogEntry } from './runFormat';

  interface Props {
    entries: readonly RunLogEntry[];
    limit?: number;
    testid?: string;
  }
  let { entries, limit = 12, testid }: Props = $props();
  let all = $state(false);
  /** Newest first. */
  const ordered = $derived([...entries].reverse());
  const shown = $derived(all ? ordered : ordered.slice(0, limit));
  const hhmm = (iso: string): string => formatTime(iso, { hour: '2-digit', minute: '2-digit' });
</script>

<div class="activity-log" data-testid={testid ?? 'activity-log'}>
  {#if !entries.length}
    <p class="al-empty">Nothing has happened yet.</p>
  {:else}
    <ol class="al-list">
      {#each shown as e, i (`${e.at}:${i}`)}
        <li class="al-row">
          <time class="al-time" datetime={e.at}>{hhmm(e.at)}</time>
          <span class="al-text" dir="auto"><span class="al-who">{logAuthor(e)}</span> {e.text}</span>
        </li>
      {/each}
    </ol>
    {#if ordered.length > limit}
      <button type="button" class="btn small ghost" aria-expanded={all} onclick={() => (all = !all)}>
        {all ? 'Show fewer' : `Show all ${plural(ordered.length, 'entry', 'entries')}`}
      </button>
    {/if}
  {/if}
</div>

<style>
  .activity-log {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .al-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .al-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .al-row {
    display: flex;
    gap: var(--sp-4);
    font-size: var(--fs-s);
    line-height: 1.45;
  }
  .al-time {
    flex: none;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .al-text {
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .al-who {
    font-weight: 500;
  }
</style>
