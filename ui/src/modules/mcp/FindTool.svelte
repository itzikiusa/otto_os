<script lang="ts">
  // The search field's second half: tools that fit a described task. It looks
  // over every switch (Otto's tools, UI control, session tools, REST), so a
  // result takes the person to one existing control and never joins a bulk change.
  import type { McpFindToolsReq, McpFindToolsResp, McpOttoServerStatus } from '../../lib/api/types';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { mcpCpExtraApi } from './cp-api';
  import { firstSentence } from './toolCatalog';
  import { toolTitle } from './toolEffect';

  let { status, query, known, reveal }: {
    status: McpOttoServerStatus;
    query: string;
    /** Already listed above, by name. */
    known: readonly { name: string }[];
    reveal: (name: string) => void;
  } = $props();

  let source = $state<NonNullable<McpFindToolsReq['source']>>('all');
  let offset = $state(0);
  let retry = $state(0);
  let result = $state.raw<McpFindToolsResp | null>(null);
  let error = $state<string | null>(null);
  const alternatives = $derived(query.split('|').map(q => q.trim()).filter(Boolean));
  const listed = $derived(new Set(known.map(t => t.name)));
  const index = $derived.by(() => new Map([
    ...status.tools, ...(status.code_native ?? []), ...(status.code_apis ?? []),
  ].map(tool => [tool.name, tool])));

  $effect(() => {
    void query;
    offset = 0;
  });
  $effect(() => {
    const queries = alternatives;
    const request = { queries, source, offset };
    void retry;
    result = null;
    error = null;
    if (!queries.length) return;
    let stale = false;
    const timer = setTimeout(async () => {
      try {
        const page = await mcpCpExtraApi.findTools(request);
        if (!stale) result = page;
      } catch (e) {
        if (!stale) error = loadErrorText(e);
      }
    }, 180);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  });
</script>

{#if alternatives.length}
  <section class="find" aria-labelledby="mcp-find-title" data-testid="mcp-find">
    <div class="controls">
      <h3 id="mcp-find-title">For what you want to do</h3>
      <select class="input" aria-label="Where to search" bind:value={source} onchange={() => offset = 0}>
        <option value="all">All switches</option>
        <option value="builtins">Built-in tools</option>
        <option value="ui">UI control</option>
        <option value="native">Session tools</option>
        <option value="rest">REST API</option>
      </select>
    </div>
    <LoadState what="matching tools" variant="compact" loading={!result && !error}
      empty={!result?.names.length} {error} onretry={() => retry++} rows={2}>
      {#snippet emptyView()}<p class="muted">Nothing fits that. Try other words, or separate alternatives with |.</p>{/snippet}
      {#if result}
        <div class="matches">
          {#each result.names as name (name)}
            {@const tool = index.get(name)}
            {#if tool}
              <button type="button" class="match" aria-label={'Show switch for ' + name} onclick={() => reveal(name)}>
                <span class="description"><b>{toolTitle(name)}</b><span class="muted">{firstSentence(tool.description)}</span></span>
                <span class="muted">{tool.enabled ? 'On' : 'Off'}{listed.has(name) ? ' · listed above' : ''}</span>
              </button>
            {/if}
          {/each}
        </div>
        {#if result.total > result.names.length}
          {@const range = `${offset + 1}–${offset + result.names.length} of ${result.total}`}
          <div class="controls pager">
            <span class="muted" data-testid="mcp-find-range" use:announceShown={range}>{range}</span>
            <button type="button" class="btn small" disabled={!offset} onclick={() => offset = Math.max(0, offset - 10)}>Previous</button>
            <button type="button" class="btn small" disabled={result.next_offset == null} onclick={() => offset = result?.next_offset ?? 0}>Next</button>
          </div>
        {/if}
      {/if}
    </LoadState>
  </section>
{/if}

<style>
  .find {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  h3 {
    flex: 1;
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  select {
    inline-size: auto;
    max-inline-size: 100%;
  }
  .matches {
    display: flex;
    flex-direction: column;
  }
  .match {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    min-block-size: 44px;
    padding: var(--sp-3) 0;
    border: 0;
    border-block-end: 1px solid var(--separator);
    background: none;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .match:hover {
    background: var(--hover);
  }
  .description {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .description b {
    font-weight: 600;
  }
  .pager {
    justify-content: flex-end;
  }
  p {
    margin: 0;
  }
  .muted {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
