<script lang="ts">
  // What opening a statement in the builder decided (visual-builder.md 2.6):
  // text-only (the builder can't draw it) or read-only (editing visually would
  // rewrite it — the diff shows how). Never a silent rewrite.
  import Icon from '../../../lib/components/Icon.svelte';
  import DiffView from '../../../lib/components/DiffView.svelte';
  import { diffLineArrays } from '../../../lib/lineDiff';
  import { isSingleQuery, tokensOf } from './sql-builder';
  import type { Dialect } from './model';

  interface Props {
    dialect: Dialect;
    textOnly: { sql: string; why: string } | null;
    rewrite: { before: string; after: string } | null;
    oneditsql: () => void;
    onsource: () => void;
    ondismiss: () => void;
    oneditvisually: () => void;
  }
  let { dialect, textOnly, rewrite, oneditsql, onsource, ondismiss, oneditvisually }: Props = $props();
  let showDiff = $state(false);
  /** Token runs that differ, for "2 changes". */
  const changes = $derived.by(() => {
    if (!rewrite) return 0;
    const ops = diffLineArrays(tokensOf(rewrite.before, dialect) ?? [], tokensOf(rewrite.after, dialect) ?? []);
    return ops.filter((o, i) => o.op !== 'equal' && (ops[i - 1]?.op ?? 'equal') === 'equal').length;
  });
</script>

{#if textOnly}
  <div class="note" data-testid="qb-text-only">
    <Icon name="warning" size={12} />
    <span class="grow">The builder can’t draw this query: {textOnly.why}. It stays as SQL.</span>
    <button class="btn small" onclick={oneditsql}>Edit as SQL</button>
    {#if isSingleQuery(textOnly.sql, dialect)}<button class="btn small" onclick={onsource} title="Wrap it unchanged as a source table q, to filter, group or sort around it">Use as a source</button>{/if}
    <button class="icon-btn" onclick={ondismiss} aria-label="Dismiss" title="Dismiss"><Icon name="x" size={12} /></button>
  </div>
{:else if rewrite}
  <div class="note" data-testid="qb-read-only">
    <Icon name="lock" size={12} />
    <span class="grow">Read-only: editing visually would rewrite this query ({changes} {changes === 1 ? 'change' : 'changes'}).</span>
    <button class="btn small ghost" aria-expanded={showDiff} onclick={() => (showDiff = !showDiff)}>{showDiff ? 'Hide' : 'Show'}</button>
    <button class="btn small" onclick={oneditsql}>Edit as SQL</button>
    <button class="btn small" onclick={oneditvisually}>Edit visually (rewrites the SQL)</button>
  </div>
  {#if showDiff}<div class="diff"><DiffView before={rewrite.before} after={rewrite.after} mode="word" /></div>{/if}
{/if}

<style>
  .note {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin: 8px 8px 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .grow {
    flex: 1;
    min-width: 12em;
  }
  .diff {
    margin: 4px 8px 0;
    max-height: 40vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
</style>
