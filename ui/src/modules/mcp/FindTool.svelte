<script lang="ts">
  // This is a lookup over all configurable switches. A result takes the
  // person to one existing control and never participates in bulk changes.
  import type { McpFindToolsReq, McpFindToolsResp, McpOttoServerStatus } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { mcpCpExtraApi } from './cp-api';
  import { firstSentence } from './toolCatalog';

  let { status, reveal }: {
    status: McpOttoServerStatus;
    reveal: (name: string) => void;
  } = $props();

  let open = $state(false);
  let query = $state('');
  let source = $state<NonNullable<McpFindToolsReq['source']>>('all');
  let offset = $state(0);
  let retry = $state(0);
  let result = $state.raw<McpFindToolsResp | null>(null);
  let error = $state<string | null>(null);
  const alternatives = $derived(query.split('|').map(q => q.trim()).filter(Boolean));
  const index = $derived.by(() => new Map([
    ...status.tools, ...(status.code_native ?? []), ...(status.code_apis ?? []),
  ].map(tool => [tool.name, tool])));

  $effect(() => {
    const queries = alternatives;
    const request = { queries, source, offset };
    void retry;
    result = null;
    error = null;
    if (!open || !queries.length) return;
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

<details bind:open data-testid="mcp-find">
  <summary>Find a tool by task</summary>
  {#if open}
    <p class="muted small">Search all switches, including disabled ones. Separate alternatives with |. Choose a result to see its switch.</p>
    <div class="controls">
      <input class="input" type="search" dir="auto" aria-label="Describe a task" bind:value={query}
        oninput={() => offset = 0} placeholder="Create a PR | file a Jira story" />
      <select class="input" aria-label="Where to search" bind:value={source} onchange={() => offset = 0}>
        <option value="all">All switches</option>
        <option value="builtins">Built-in tools</option>
        <option value="ui">UI control</option>
        <option value="native">Session tools</option>
        <option value="rest">REST API</option>
      </select>
    </div>
    {#if alternatives.length}
      <LoadState what="matching tools" variant="compact" loading={!result && !error}
        empty={!result?.names.length} {error} onretry={() => retry++} rows={2}>
        {#snippet emptyView()}<p class="muted small">No matches. Try another phrase or search all switches.</p>{/snippet}
        {#if result}
          <div class="matches">
            {#each result.names as name (name)}
              {@const tool = index.get(name)}
              {#if tool}
                <button class="match" aria-label={'Show switch for ' + name} onclick={() => reveal(name)}>
                  <span class="description"><code dir="ltr">{name}</code><span class="muted">{firstSentence(tool.description)}</span></span>
                  <strong>{tool.enabled ? 'On' : 'Off'}</strong>
                </button>
              {/if}
            {/each}
          </div>
          <div class="controls pager">
            <span role="status" class="muted small">{offset + 1}–{offset + result.names.length} of {result.total}</span>
            <button class="btn small" disabled={!offset} onclick={() => offset = Math.max(0, offset - 10)}>Previous</button>
            <button class="btn small" disabled={result.next_offset == null} onclick={() => offset = result?.next_offset ?? 0}>Next</button>
          </div>
        {/if}
      </LoadState>
    {/if}
  {/if}
</details>

<style>
  details { min-inline-size: 0; padding: var(--sp-4) var(--sp-5); }
  summary { font-weight: 600; cursor: pointer; line-height: 2; }
  .controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-4); }
  .controls input, .controls select { min-inline-size: 0; max-inline-size: 100%; }
  .controls input { flex: 1 1 220px; }
  .controls select { inline-size: auto; }
  .matches { overflow-y: auto; max-block-size: min(40vh, 340px); margin-block: var(--sp-3); }
  .match {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-4);
    inline-size: 100%; min-block-size: 48px; padding: var(--sp-3); text-align: start;
    background: none; border: none; border-block-end: 1px solid var(--border);
    font-size: var(--fs-s); color: inherit; cursor: pointer;
  }
  .match:hover, .match:focus-visible { background: var(--accent-soft); }
  .match:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .description { min-inline-size: 0; overflow-wrap: anywhere; }
  code { display: block; white-space: normal; }
  .pager span { margin-inline-end: auto; }
</style>
