<script lang="ts">
  // The SQL dock tab (rc.7 should #8): the last statement run from a .sql file, on
  // the connection chosen for that file, in the DB Explorer's ResultsGrid. Read-only:
  // without a `connectionId` the grid offers no cell edits (they belong to the
  // Explorer's reviewed path). State lives in ideSqlRun.svelte.ts.
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { loadSqlResultsGrid } from '../../../lib/sqlResultsPort';
  import { ideSqlRun as sq } from './ideSqlRun.svelte';

  const ResultsGridLazy = lazyComponent(loadSqlResultsGrid);

  const fileName = $derived(sq.path.split('/').pop() ?? '');
  const oneLine = $derived(sq.statement.replace(/\s+/g, ' ').trim());
</script>

<div class="sq-root" data-testid="ide-sql-panel">
  {#if sq.path}
    <header class="sq-bar">
      <button
        type="button"
        class="btn small ghost"
        disabled={sq.running}
        onclick={() => void sq.chooseConnection(sq.path)}
        title={`The connection ${fileName} runs on. Click to choose another.`}
        data-testid="ide-sql-connection"
      >
        <Icon name="db" size={12} /> {sq.conn?.name ?? 'Choose connection…'}
      </button>
      {#if sq.conn}<EnvBadge env={sq.conn.environment} readOnly={sq.conn.read_only} />{/if}
      <code class="sq-stmt" dir="ltr" title={sq.statement} data-testid="ide-sql-statement">{oneLine}</code>
      <button
        type="button"
        class="btn small primary"
        disabled={sq.running || !sq.statement}
        onclick={() => void sq.run(sq.path, sq.statement)}
        data-testid="ide-sql-rerun"
      >
        <Icon name="play" size={12} /> Run again
      </button>
    </header>
    <p class="sq-note" class:is-warn={!sq.stopping && sq.stopNote?.tone === 'warn'} hidden={!sq.stopping && !sq.stopNote} role="status" data-testid="ide-sql-stop-note">{sq.stopping ? 'Stopping…' : (sq.stopNote?.text ?? '')}</p>
    <div class="sq-body" data-testid="ide-sql-result">
      <LazyMount lazy={ResultsGridLazy} what="the result grid" variant="panel" props={{ result: sq.result, error: sq.error, statement: sq.statement, connectionId: null, running: sq.running, startedAt: sq.startedAt, oncancel: () => void sq.stop() }} />
    </div>
  {:else}
    <EmptyState headingLevel={3} icon="db" title="Run SQL from the editor" body="In a .sql file, choose Run SQL statement or Run SQL file from the editor’s ⋯ menu. You pick the connection once per file." />
  {/if}
</div>

<style>
  .sq-root { display: flex; flex-direction: column; flex: 1; min-block-size: 0; background: var(--surface); }
  .sq-bar { display: flex; align-items: center; gap: 6px; padding: 4px 8px; border-block-end: 1px solid var(--border); min-inline-size: 0; }
  .sq-stmt {
    flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim);
  }
  .sq-note { margin: 0; padding: 4px 8px; font-size: var(--fs-xs); color: var(--text-dim); border-block-end: 1px solid var(--border); }
  .sq-note.is-warn { color: var(--warning); background: var(--warning-soft); }
  .sq-body { display: flex; flex-direction: column; flex: 1; min-block-size: 0; }
</style>
