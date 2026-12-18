<script lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  // The footnote under a peek's message list: how much of the range a
  // FILTERED peek actually searched (the daemon scans past non-matches, up to
  // its 50,000-message cap), so "no matches" never reads as "not in the topic"
  // when only part of it was searched — plus the plain "limit reached" note
  // and continuation action when a budget expires.
  import type { BrokersConsumeResp } from './types';

  interface Props {
    result: BrokersConsumeResp | null;
    /** The peek searched from the oldest offset ("From start"). */
    fromStart: boolean;
    continuing?: boolean;
    oncontinue?: (nextOffsets: { partition: number; offset: number }[]) => void;
  }
  let { result, fromStart, continuing = false, oncontinue }: Props = $props();

  const SCAN_INT_FMT = getNumberFormat();
  const fmt = (n: number) => SCAN_INT_FMT.format(n);
</script>

{#if result?.scanned !== undefined && result.scanned !== null}
  <p class="muted pad small">
    Scanned {fmt(result.scanned)} {result.scanned === 1 ? 'message' : 'messages'}, {fmt(result.messages.length)}
    {result.messages.length === 1 ? 'match' : 'matches'}.
    {#if result.scan_capped}
      The scan stopped at its 50,000-message cap — narrow the start (offset or time) or pick a partition to search further.
    {:else if result.next_offsets?.length}
      The scan budget expired before finishing — continue from the next offset or narrow the range.
    {:else if !fromStart}
      Only the latest messages were searched — tick “From start” to search the whole topic.
    {:else if result.truncated}
      Showing the first {fmt(result.messages.length)} — increase the limit for more.
    {/if}
    {#if result.next_offsets?.length && oncontinue}
      <button
        type="button"
        class="btn small cont-btn"
        disabled={continuing}
        onclick={() => result?.next_offsets && oncontinue(result.next_offsets)}
      >
        {continuing ? 'Scanning…' : 'Continue scan'}
      </button>
    {/if}
  </p>
{:else if result?.truncated}
  <p class="muted pad small">
    Showing first {fmt(result.messages.length)} — increase the limit for more.
    {#if result.next_offsets?.length && oncontinue}
      <button
        type="button"
        class="btn small cont-btn"
        disabled={continuing}
        onclick={() => result?.next_offsets && oncontinue(result.next_offsets)}
      >
        {continuing ? 'Reading…' : 'Continue'}
      </button>
    {/if}
  </p>
{/if}

<style>
  .muted {
    color: var(--text-dim);
  }
  .pad {
    padding: 14px;
  }
  .small {
    font-size: var(--fs-xs);
  }
  .cont-btn {
    margin-inline-start: 8px;
  }
</style>
