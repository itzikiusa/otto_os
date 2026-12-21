<script lang="ts">
  import { tick } from 'svelte';
  import { pluralNoun } from '../../lib/plural';
  import { auth } from '../../lib/stores/auth.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { downloadJson } from '../../lib/components/exporters';
  import { lsGet, lsSet, lsRemove } from '../../lib/storage';
  import { toasts } from '../../lib/toast.svelte';
  import type { UsageReport } from '../../lib/api/types/usage';
  import { analyze, benchmark, comparableModels, coverage, evidence, groups, subtotal, taskExport, type ReportBreakdown, type Activity } from './reportBreakdown';
  import { fmtInt, fmtUsd } from './reportHtml';
  import { scrollFocus } from './scrollFocus';

  let { report, detail, stale }: { report: UsageReport; detail: ReportBreakdown; stale: boolean } = $props();
  let account = $state<string | null>(null);
  let excludeBenchmarks = $state(false);
  let day = $state<string | null>(null);
  let task = $state<string | null>(null);
  let focusTarget = $state<HTMLHeadingElement>();
  let page = $state(0);
  const pageSize = 50;
  const accounts = $derived([...new Set(detail.rows.map(r => r.account_id))].sort());
  const benchmarks = $derived(detail.rows.some(benchmark));
  const selection = $derived({ account, excludeBenchmarks });
  const summary = $derived(analyze(report, detail, selection));
  const active = $derived(summary.days.find(d => d.day === day));
  const dayRows = $derived(day === null ? summary.filtered : active?.rows ?? []);
  const tasks = $derived([...groups(dayRows, r => r.task)]
    .map(([id, group]) => ({ id, sum: subtotal(group) }))
    .sort((a, b) => b.sum.usd - a.sum.usd));
  const rows = $derived(task === null ? dayRows : dayRows.filter(r => r.task === task));
  const total = $derived(subtotal(rows));
  const metrics = $derived(evidence(rows));
  const comparison = $derived(comparableModels(rows));
  const measured = $derived(coverage(report, detail));
  const scope = $derived(report.scope === 'own' ? 'Your sessions' : report.otto_only ? 'Otto sessions' : 'All sessions');
  const stamp = $derived(JSON.stringify([auth.me?.id, report.scope, report.otto_only, account, excludeBenchmarks]));
  let noteRevision = $state(0);
  const notes = $derived.by(() => {
    void noteRevision;
    return new Map(summary.days.map(d => [d.day, lsGet(noteKey(stamp, d.day))]));
  });
  const percent = (n: number | null) => n === null ? 'Unavailable' : (n * 100).toFixed(1) + '%';
  const label = (id: string) => id || 'Unknown account';
  const cost = (t: ReturnType<typeof subtotal>) => !t.events ? 'No data' : t.unknown === t.events && !t.usd
    ? 'Unpriced' : fmtUsd(t.usd) + (t.unknown ? ' · incomplete' : '');
  const displayed = $derived(task === null ? tasks.length : rows.length);
  const start = $derived(Math.min(page, Math.max(0, Math.ceil(displayed / pageSize) - 1)) * pageSize);

  function noteKey(id: string, date: string) {
    return 'otto.usage.milestone.v1.' + id + '.' + date;
  }
  async function annotate(date: string) {
    const key = noteKey(stamp, date);
    const value = await confirmer.promptText('Saved on this device for these filters. Clear the text to remove the note.', {
      title: 'Release milestone · ' + date, initial: notes.get(date) ?? '', allowEmpty: true, confirmLabel: 'Save',
      placeholder: 'Release or deployment', validate: v => v.length > 120 ? 'Use at most 120 characters.' : null,
    });
    if (value === null || key !== noteKey(stamp, date)) return;
    if (value.trim()) lsSet(key, value.trim());
    else lsRemove(key);
    if ((lsGet(key) ?? '') !== value.trim()) toasts.error('Couldn’t save the milestone on this device');
    noteRevision++;
  }
  async function select(next: string | null, group: string | null = null) {
    day = next;
    task = group;
    page = 0;
    await tick();
    focusTarget?.focus();
  }
  async function save() {
    const data = taskExport(report, detail, selection);
    const name = 'otto-tasks-' + detail.today + '-' + report.days + 'd.json';
    if (await downloadJson(data, name)) toasts.success('Saved task usage', name);
  }
  function title(row: Activity) {
    return row.task || row.session_id;
  }
</script>

<section class="panel card" aria-labelledby="activity-heading">
  <div class="line">
    <h3 id="activity-heading">Task activity</h3>
    <button class="btn small" disabled={stale || !summary.filtered.length} onclick={save}
      title="Save the filtered window with task and account IDs. Excludes prompts, titles and notes.">Save tasks (JSON)</button>
  </div>
  <div class="line">
    <label>Account
      <select bind:value={account} onchange={() => { day = task = null; page = 0; }}>
        <option value={null}>All accounts</option>
        {#each accounts as id (id)}
          <option value={id}>{label(id)}</option>
        {/each}
      </select>
    </label>
    {#if benchmarks}
      <label><input type="checkbox" bind:checked={excludeBenchmarks} onchange={() => { day = task = null; page = 0; }} /> Exclude benchmarks and skill evaluations</label>
    {/if}
  </div>
  <p class="muted">Filters apply to task activity and its JSON file. Coverage and HTML include the full report.</p>
  {#if summary.partial}
    <p class="warning">Partial detail · {detail.truncated ? 'Only the latest 20,000 groups are included.' : 'Retained events differ from the report totals.'} Daily changes are unavailable.</p>
  {/if}
  <div class="line">
    {#if day !== null}<button class="btn small" onclick={() => select(task === null ? null : day)}>Back</button>{/if}
    <h4 tabindex="-1" bind:this={focusTarget}>{scope} · {report.days} {pluralNoun(report.days, 'day')}{day ? ' · ' + day : ''}{task === null ? '' : ' · ' + (task || 'Unassigned')}</h4>
  </div>
  <p role="status"><strong>{cost(total)}</strong> · {fmtInt(total.tokens)} {pluralNoun(total.tokens, 'token')} · {fmtInt(total.events)} {pluralNoun(total.events, 'event')}{total.unknown ? ' · ' + fmtInt(total.unknown) + ' with unknown pricing' : ''}</p>
  {#if day === null}
    {#if summary.largest}
      {@const spike = summary.largest}
      <button class="btn small" onclick={() => select(spike.day)}>Largest increase · {spike.day} · +{fmtUsd(spike.delta!)}</button>
    {/if}
    <div class="scroll" use:scrollFocus role="region" aria-label="Daily activity">
      <table>
        <thead><tr><th>Day</th><th>Spend</th><th>Change</th><th>Events</th>
          {#if detail.resources}<th>CPU · mean</th><th>Peak RSS</th><th>Samples</th>{/if}
          <th>Release milestone</th></tr></thead>
        <tbody>
          {#each [...summary.days].reverse() as d (d.day)}
            <tr>
              <th scope="row">
                {#if d.rows.length}
                  <button class="btn small" onclick={() => select(d.day)}>{d.day}</button>
                {:else}<span class="muted">{d.day}</span>{/if}
              </th>
              <td>{cost(d.totals)}</td>
              <td>{d.delta === null ? '—' : (d.delta > 0 ? '+' : d.delta < 0 ? '−' : '') + fmtUsd(Math.abs(d.delta))}</td>
              <td>{d.rows.length ? fmtInt(d.totals.events) : '—'}</td>
              {#if detail.resources}
                <td>{d.host ? d.host.cpu_pct.toFixed(1) + '%' : '—'}</td>
                <td>{d.host ? fmtInt(d.host.peak_rss_mb) + ' MB' : '—'}</td>
                <td>{d.host ? fmtInt(d.host.samples) : '—'}</td>
              {/if}
              <td>
                {#if d.rows.length || notes.get(d.day)}
                  <button class="btn small" aria-label="{notes.get(d.day) || 'Add milestone'} · {d.day}"
                    title={notes.get(d.day) || 'Add a release milestone'} onclick={() => annotate(d.day)}>{notes.get(d.day) || 'Add note…'}</button>
                {:else}—{/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="muted">Changes compare adjacent days with observed prices. {detail.resources ? 'CPU and memory cover the whole Otto process across accounts. A dash means no observation.' : report.scope === 'all' ? 'Local resource readings unavailable.' : ''}</p>
  {:else}
    <div class="scroll" use:scrollFocus role="region" aria-label="Tasks and attempts">
      <table>
        <thead><tr>
          {#if task === null}<th>Task</th><th>Events</th>{:else}<th>Session</th><th>Scheduled run</th><th>Attempt</th><th>Account</th><th>Provider and model</th><th>Turn</th><th>Failed repeats</th><th>Pricing</th>{/if}
          <th>Tokens</th><th>Spend</th></tr></thead>
        <tbody>
          {#if task === null}
            {#each tasks.slice(start, start + pageSize) as { id, sum } (id)}
              <tr><th scope="row"><button class="btn small" onclick={() => select(day, id)}>{id || 'Unassigned'}</button></th>
              <td>{fmtInt(sum.events)}</td><td>{fmtInt(sum.tokens)}</td><td>{cost(sum)}</td></tr>
            {/each}
          {:else}
            {#each rows.slice(start, start + pageSize) as row, i (i)}
              {@const turn = row.turns?.find(t => t.exact)}
              <tr><th scope="row">{row.session_id}</th><td>{row.run_id || '—'}</td><td>{row.attempt == null ? '—' : row.attempt > 1 ? 'Retry ' + (row.attempt - 1) : 'Initial'}</td><td>{label(row.account_id)}</td><td>{row.provider} · {row.model || 'Unknown'}</td>
              <td>{turn?.ordinal ?? '—'}</td><td>{turn?.failed_repeats ?? '—'}</td><td>{row.price_basis || 'unknown'}</td>
              <td>{fmtInt(row.tokens)}</td><td>{cost(subtotal([row]))}</td></tr>
            {/each}
          {/if}
        </tbody>
      </table>
    </div>
    {#if displayed > pageSize}
      <div class="line">
        <button class="btn small" disabled={!start} onclick={() => page = start / pageSize - 1}>Previous</button>
        {start + 1}–{Math.min(start + pageSize, displayed)} of {displayed}
        <button class="btn small" disabled={start + pageSize >= displayed} onclick={() => page = start / pageSize + 1}>Next</button>
      </div>
    {/if}
  {/if}

  <details>
    <summary>Compare models by task category</summary>
    {#if comparison.length}
      <div class="scroll" use:scrollFocus role="region" aria-label="Matched task categories"><table>
        <thead><tr><th>Account</th><th>Category</th><th>Provider and model</th><th>Events</th><th>Tokens</th><th>Spend</th></tr></thead>
        <tbody>{#each comparison as c, i (i)}
          <tr><td>{c.account_id}</td><td>{c.category}</td><td>{c.provider} · {c.model}</td><td>{fmtInt(c.total.events)}</td><td>{fmtInt(c.total.tokens)}</td><td>{cost(c.total)}</td></tr>
        {/each}</tbody>
      </table></div>
    {:else}<p class="muted">No task category has two named models on the same known account.</p>{/if}
  </details>
  <details>
    <summary>Context, repeated failures and workers</summary>
    {#if !detail.runtime_available}
      <p class="muted">Couldn’t load turn details. Try a shorter window or refresh the report.</p>
    {:else if !metrics.turns.length}
      <p class="muted">No matching structured turns in your threads for this selection.</p>
    {:else}
      <p>Repeated tool failures · {percent(metrics.loopShare)} of {cost(metrics.measured)} across {fmtInt(metrics.matched.length)} directly matched {pluralNoun(metrics.matched.length, 'turn')}.</p>
      <p class="muted">Counts the whole turn when the same tool fails again with identical input. Separate tool prices are unavailable.</p>
      <h4>Largest context changes</h4>
      {#each metrics.contexts.slice(0, 10) as change, i (i)}
        <p>{title(change.turn.row)} · turn {change.turn.ordinal} · {fmtInt(change.before)} → {fmtInt(change.after)} tokens ({change.delta > 0 ? '+' : ''}{fmtInt(change.delta)})</p>
      {:else}<p class="muted">No consecutive turns with measured context occupancy.</p>{/each}
      <h4>Largest changes in turn input</h4>
      <p class="muted">Input includes cache reads and writes. It measures submitted tokens, which can differ from context window occupancy.</p>
      {#each metrics.jumps.slice(0, 10) as j, i (i)}
        <p>{title(j.turn.row)} · turn {j.turn.ordinal} · {fmtInt(j.before)} → {fmtInt(j.after)} ({j.delta > 0 ? '+' : ''}{fmtInt(j.delta)})</p>
      {:else}<p class="muted">No consecutive measured inputs.</p>{/each}
      <h4>Sibling workers</h4>
      <p>{percent(metrics.repeatedShare)} repeated input · {fmtInt(metrics.repeated)} of {fmtInt(metrics.bytes)} {pluralNoun(metrics.bytes, 'byte')}.</p>
      <p class="muted">Counts exact prompt copies after the first across {metrics.complete.length} of {metrics.siblings.length} {pluralNoun(metrics.siblings.length, 'group')} with every prompt measured. Time compares combined worker duration with first start to last finish.</p>
      {#each metrics.siblings.slice(0, 20) as t, i (i)}
        <p>{title(t.row)} · turn {t.ordinal} · {t.workers} workers · {t.timed_workers === t.workers ? fmtInt(t.worker_ms) + ' ms combined, ' + fmtInt(t.elapsed_ms) + ' ms elapsed, ' + fmtInt(Math.abs(t.worker_ms - t.elapsed_ms)) + (t.worker_ms >= t.elapsed_ms ? ' ms saved' : ' ms extra') : 'Incomplete timing'}</p>
      {/each}
      <h4>Attachment reads</h4>
      <p class="muted">{fmtInt(metrics.attachments)} {pluralNoun(metrics.attachments, 'attachment')} recorded. Only completed or failed file read tools with a matching stored path supply evidence. Inline delivery and shell access are unmeasured.</p>
      {#each metrics.files as file, i (i)}
        <p>{title(file.turn.row)} · turn {file.turn.ordinal} · file {file.index} · {file.reads === null ? 'No read data' : file.reads === 0 ? 'Read attempts failed' : fmtInt(file.reads) + ' successful ' + pluralNoun(file.reads, 'read')}</p>
      {/each}
    {/if}
  </details>
</section>
<details class="panel card">
  <summary>Measurement coverage · full report</summary>
  <p class="muted">Measured counts are events. Unmeasured counts are sessions. {report.unmetered_session_count == null ? 'Unmeasured history unavailable.' : (report.unmetered_sessions?.length ?? 0) < report.unmetered_session_count ? 'Unmeasured history is capped at ' + fmtInt(report.unmetered_sessions?.length ?? 0) + ' sessions.' : ''}</p>
  <div class="scroll" use:scrollFocus role="region" aria-label="Measurement coverage"><table>
    <thead><tr><th>Provider</th><th>Surface</th><th>Coverage</th><th>Count</th><th>Pricing</th><th>Rate date</th><th>Billing</th><th>Spend</th></tr></thead>
    <tbody>{#each measured as m, i (i)}
      <tr><th scope="row">{m.provider}</th><td>{m.surface}</td><td>{m.status}</td><td>{fmtInt(m.count)}</td><td>{m.basis || '—'}</td><td>{m.rate || '—'}</td><td>{m.mode || '—'}</td><td>{m.usd == null || (!m.usd && m.basis === 'unknown') ? '—' : fmtUsd(m.usd)}</td></tr>
    {/each}</tbody>
  </table></div>
</details>

<style>
  .panel { min-inline-size: 0; padding: 14px 16px; font-size: var(--fs-s); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  h3, h4, p { margin: 0; }
  p, h4 { margin-block: var(--sp-2); }
  h3 { font-size: var(--fs-m); }
  .line, label { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); min-inline-size: 0; }
  .line { justify-content: space-between; margin-block-end: var(--sp-2); }
  select { max-inline-size: min(100%, 32ch); }
  .muted { color: var(--text-dim); }
  .warning { color: var(--warning); }
  section details { border-block-start: 1px solid var(--separator); margin-block-start: var(--sp-2); }
  summary { cursor: pointer; font-weight: 600; padding-block: var(--sp-2); }
  .scroll { max-block-size: min(42dvh, 360px); max-inline-size: 100%; overflow: auto; }
  table { font-size: var(--fs-s); border-spacing: 0; inline-size: 100%; }
  th, td { text-align: start; padding: 4px 8px; white-space: nowrap; border-block-end: 1px solid var(--separator); }
  thead th { font-weight: 600; font-size: var(--fs-xs); position: sticky; inset-block-start: 0; background: var(--surface); color: var(--text-dim); }
  tbody th { font-weight: 500; }
  tbody tr:hover { background: var(--surface-2); }
  .scroll:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse) { button, summary, select { min-block-size: 36px; } }
</style>
