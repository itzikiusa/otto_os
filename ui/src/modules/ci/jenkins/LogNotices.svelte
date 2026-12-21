<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import type { LogSource } from './log/logApi';
  import { resolveLogSourceBinding, shortRev, type CrossAttemptLogSearchResult, type ReconnectOffsetMarker } from '../p5InsightsModel';

  let { source, reconnectMarker, searchAllAttempts, findText, reveal }: {
    source: LogSource;
    reconnectMarker: ReconnectOffsetMarker | null;
    searchAllAttempts: boolean;
    findText: string;
    reveal: (line: number, stage: number, block: number, center: boolean) => void;
  } = $props();

  let crossAttemptResult = $state.raw<CrossAttemptLogSearchResult | null>(null);
  let crossAttemptLoading = $state(false);
  let crossAttemptError = $state('');
  let crossAttemptAc: AbortController | null = null;

  export async function search(q: string, matchCase: boolean): Promise<void> {
    crossAttemptAc?.abort();
    if (!q || !source.crossAttemptSearch) {
      crossAttemptResult = null;
      crossAttemptLoading = false;
      crossAttemptError = '';
      return;
    }
    const ac = new AbortController();
    crossAttemptAc = ac;
    crossAttemptLoading = true;
    crossAttemptError = '';
    try {
      const res = await source.crossAttemptSearch(q, matchCase, ac.signal);
      if (ac.signal.aborted) return;
      crossAttemptResult = res;
    } catch (e) {
      if (!ac.signal.aborted) crossAttemptError = e instanceof Error ? e.message : 'Cross-attempt search failed';
    } finally {
      if (!ac.signal.aborted) crossAttemptLoading = false;
    }
  }
  $effect(() => () => crossAttemptAc?.abort());
</script>

{#if reconnectMarker}
  <div class="reconnect-marker" data-testid="jk-log-reconnect-marker">
    <Icon name="refresh" size={12} />
    <span>{reconnectMarker.label}</span>
  </div>
{/if}
{#if searchAllAttempts && findText.trim() && (crossAttemptLoading || crossAttemptError || crossAttemptResult)}
  <div class="cross-attempts" data-testid="jk-log-cross-attempt-hits">
    {#if crossAttemptLoading}
      <span class="meta">Searching across attempts of this revision…</span>
    {:else if crossAttemptError}
      <span class="meta">{crossAttemptError}</span>
    {:else if crossAttemptResult}
      <div class="ca-head">
        <strong>Cross-attempt search ({crossAttemptResult.hits.length} hits across attempts {crossAttemptResult.attemptsSearched.join(', ') || 'none'} @ {shortRev(crossAttemptResult.revision)})</strong>
      </div>
      {#if crossAttemptResult.hits.length === 0}
        <span class="meta">No matches in any attempt of revision {shortRev(crossAttemptResult.revision)}.</span>
      {:else}
        <ul class="ca-list">
          {#each crossAttemptResult.hits.slice(0, 20) as h, idx (`${h.attempt}-${h.lineNumber}-${idx}`)}
            <li>
              <button
                type="button"
                class="btn link small ca-hit"
                onclick={() => {
                  const curAttempt = resolveLogSourceBinding(source).attempt;
                  if (h.attempt === curAttempt) {
                    reveal(Math.max(0, h.lineNumber - 1), h.stageId ?? 0, h.blockId ?? -1, true);
                  } else {
                    source.onSelectAttemptHit?.(h.attempt, h.lineNumber, h.jobId, h.stageId, h.blockId);
                  }
                }}
              >
                <Badge tone="neutral" variant="outline" label="Attempt {h.attempt} @ {shortRev(h.revision)}" />
                <span class="meta mono">L{h.lineNumber}</span>
                <span class="mono ca-text">{h.excerpt}</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .reconnect-marker {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 10px;
    border-bottom: 1px solid var(--separator);
    background: var(--surface);
    color: var(--info);
    font-size: var(--fs-xs);
  }
  .cross-attempts {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 6px;
    padding-inline: 12px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface-2);
    max-block-size: 180px;
    overflow: auto;
    font-size: var(--fs-xs);
  }
  .ca-head {
    color: var(--text);
  }
  .ca-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ca-hit {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    text-align: start;
    overflow: hidden;
  }
  .ca-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
