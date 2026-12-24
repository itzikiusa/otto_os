<script lang="ts">
  // The filters a vault search understands, as chips that write them into the query.
  import { AUDIT_PREDICATES, PREFIX_OPERATORS, activePredicates, clearPredicates, hasPredicate, insertOperatorPrefix, togglePredicate } from './searchPredicates';
  import { wrapExactPhraseQuery } from './vaultNavigation';

  interface Props {
    query: string;
    /** The new query. With `caret` it still needs a value typed there. */
    onchange: (query: string, caret?: number) => void;
  }
  let { query, onchange }: Props = $props();

  const activeCount = $derived(activePredicates(query).length);
  function insertPrefix(prefix: string): void {
    const next = insertOperatorPrefix(query, prefix);
    onchange(next, next.length);
  }
  function exactPhrase(): void {
    const res = wrapExactPhraseQuery(query);
    onchange(res.next, res.cursorOffset);
  }
</script>

<div class="predicates" role="group" aria-label="Search filters" data-testid="vault-search-predicates">
  {#each AUDIT_PREDICATES as p (p.id)}
    <button type="button" class="chip" aria-pressed={hasPredicate(query, p.token)} title={p.title} data-testid="vault-pred-{p.id}"
      onclick={() => onchange(togglePredicate(query, p.token, p.exclusivePrefix))}>{p.label}</button>
  {/each}
  {#each PREFIX_OPERATORS as op (op.id)}
    <button type="button" class="chip" title={op.title} onclick={() => insertPrefix(op.prefix)}>{op.label}</button>
  {/each}
  <button type="button" class="chip" title="Wrap in quotes for exact phrase search" onclick={exactPhrase}>"Exact phrase"</button>
  {#if activeCount > 0}
    <button type="button" class="btn small ghost" title="Clear structured filters" onclick={() => onchange(clearPredicates(query))}>Clear</button>
  {/if}
</div>

<style>
  .predicates { display: flex; flex-wrap: wrap; gap: 4px; }
</style>
