<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { api } from '../../lib/api/client';
  import { database } from '../../lib/stores/database.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { formatNumber } from '../../lib/intlCache';
  import type { PgWorkspaceAction, PgWorkspaceResponse, QueryResult } from '../../lib/api/types';
  import { captureTarget } from './workbenchTargets';
  import { comparePlans } from './pg-plans';
  import ResultsGrid from './ResultsGrid.svelte';

  let { mode, initial, onclose }: { mode: 'measure' | 'transaction'; initial: string; onclose: () => void } = $props();
  const target = untrack(captureTarget);
  const endpoint = database.connBase(target.conn!.id) + '/postgres-workspace';
  const measure = $derived(mode === 'measure');
  let sql = $state(untrack(() => initial));
  let busy = $state(false);
  let error = $state('');
  let transaction = $state('');
  let expires = $state(0);
  let now = $state(Date.now());
  let closed = $state('');
  let result = $state.raw<QueryResult | null>(null);
  let plans = $state.raw<ReturnType<typeof comparePlans>>([]);
  let history = $state<string[]>([]);
  const seconds = $derived(Math.max(0, Math.ceil((expires - now) / 1000)));
  const expired = $derived(!!transaction && !seconds);
  let gone = false;
  let ending = false;
  const post = (action: PgWorkspaceAction) => api.post<PgWorkspaceResponse>(endpoint, { ...action, node: target.activeDb || null });
  function discard(id: string) {
    if (id) void post({ action: 'rollback', transaction: id }).catch(() => { /* Server lease also expires independently. */ });
  }
  $effect(() => {
    if (!transaction || now >= expires) return;
    const timer = setTimeout(() => { now = Date.now(); }, Math.min(1000, Math.max(1, expires - Date.now())));
    return () => clearTimeout(timer);
  });
  onDestroy(() => { gone = true; if (!ending) discard(transaction); });

  async function send(action: PgWorkspaceAction) {
    if (busy || closed || !target.current() || database.tab.mask) return;
    busy = true;
    error = '';
    ending = action.action === 'commit' || action.action === 'rollback';
    const start = Date.now();
    try {
      const reply = await post(action);
      if (gone || !target.current()) {
        if ('transaction' in reply) discard(reply.transaction);
        return;
      }
      if ('transaction' in reply) {
        expires = start + reply.ttl_seconds * 1000;
        now = Date.now();
        transaction = reply.transaction;
      } else if ('estimated' in reply) {
        plans = comparePlans(reply.estimated.raw, reply.observed.raw);
      } else if ('result' in reply) {
        result = reply.result;
        history.push(sql);
      } else {
        transaction = '';
        closed = action.action === 'commit' ? 'Committed.' : 'Rolled back.';
      }
    } catch (e) {
      error = loadErrorText(e);
      if (transaction) {
        if (!ending) discard(transaction);
        transaction = '';
        closed = action.action === 'commit' ? 'Commit outcome unknown. Check the database before retrying.' : 'Session unavailable. Uncommitted changes expire automatically.';
      }
    } finally {
      busy = false;
      ending = false;
    }
  }
  async function commit() {
    const id = transaction;
    if (await confirmer.ask('Commit all ' + history.length + ' statements on ' + target.label + '? Review the statement list before committing.', {
      title: 'Commit transaction?', confirmLabel: 'Commit', danger: true,
    }) && id && id === transaction && Date.now() < expires) await send({ action: 'commit', transaction: id });
  }
  async function beforeClose() {
    if (!transaction || expired) return true;
    if (!await confirmer.ask('Closing rolls back this transaction on ' + target.label + '.', { title: 'Roll back and close?', confirmLabel: 'Roll back', danger: true })) return false;
    await send({ action: 'rollback', transaction });
    return !error;
  }
</script>

<Modal title={measure ? 'Compare query plans' : 'PostgreSQL transaction'} width={820} {onclose} onbeforeclose={beforeClose} dismissable={!busy}>
  <div class="workspace">
    <strong>{target.label}</strong>
    {#if measure}
      <p>Measure runs this SELECT once with EXPLAIN ANALYZE, using the same SQL and read-only snapshot as the estimate. The limit is 15 seconds.</p>
    {:else}
      <p>Repeatable read · 2 minutes total · 15 seconds per statement. Use one SELECT, INSERT, UPDATE or DELETE at a time. Limit output to 500 rows and 4 MiB. Errors and timeout close the transaction.</p>
    {/if}
    <label>Statement
      <textarea class="input mono" dir="ltr" rows="5" bind:value={sql} disabled={busy || expired || !!closed} oninput={() => { plans = []; error = ''; }}></textarea>
    </label>
    <div class="actions">
      {#if closed}<strong>{closed}</strong>
      {:else if expired}<strong>Time limit reached. Uncommitted work expires automatically.</strong>
      {:else if measure}
        <button class="btn primary" disabled={busy || !sql.trim()} onclick={() => void send({action:'measure',statement:sql})}>{busy ? 'Measuring…' : 'Measure query'}</button>
      {:else if transaction}
        <strong>Open · {seconds} s left</strong>
        <button class="btn primary" disabled={busy || !sql.trim()} onclick={() => void send({action:'run',statement:sql,transaction})}>Run in transaction</button>
        <button class="btn" disabled={busy} onclick={() => void send({action:'rollback',transaction})}>Roll back</button>
        <button class="btn" disabled={busy || !history.length} onclick={() => void commit()}>Commit…</button>
      {:else}
        <button class="btn primary" disabled={busy} onclick={() => void send({action:'begin'})}>Begin transaction</button>
      {/if}
    </div>
    <p class="failure" role="alert">{error}</p>
    {#if plans.length}
      <p>Rows per loop. Error is observed minus estimated for unchanged operators. Multipliers compare join output with the outer input.</p>
      <div class="scroll"><table>
        <thead><tr><th>Position</th><th>Operator</th><th>Estimate</th><th>Observed</th><th>Error</th></tr></thead>
        <tbody>{#each plans as row (row.path)}
          <tr class:changed={row.changed || row.fanout != null}><td>{row.path}</td><td>{row.operation} {#if row.fanout}· {row.fanout.toFixed(1)}× outer rows{/if}</td>
          <td>{row.estimate ?? '—'}</td><td>{row.actual ?? '—'}</td><td>{row.error == null ? '—' : formatNumber(row.error)}</td></tr>
        {/each}</tbody>
      </table></div>
    {/if}
    {#if history.length}
      <details><summary>Executed statements ({history.length})</summary>
        <ol>{#each history as text, i (i)}<li><code dir="ltr">{text}</code></li>{/each}</ol>
      </details>
    {/if}
    {#if result}
      <p>Last statement · {result.rows.length} rows returned · command count {result.rows_affected ?? '—'} · {result.stats.duration_ms} ms</p>
      {#if result.columns.length}<div class="preview"><ResultsGrid {result} mini /></div>{/if}
    {/if}
  </div>
</Modal>

<style>
  .workspace { display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  p { margin: 0; }
  textarea { display: block; width: 100%; resize: vertical; margin-block-start: 4px; }
  .actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .scroll, ol { max-block-size: 32dvh; overflow: auto; }
  .preview { display: flex; flex-direction: column; height: 220px; }
  table { width: 100%; text-align: start; border-collapse: collapse; }
  th, td { padding: 6px; border-block-end: 1px solid var(--border); text-align: start; }
  .changed { background: var(--warning-soft); }
  .failure { color: var(--danger); }
  code { white-space: pre-wrap; }
</style>
