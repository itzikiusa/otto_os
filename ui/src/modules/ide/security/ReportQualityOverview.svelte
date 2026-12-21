<script lang="ts">
  import Badge from '../../../lib/components/Badge.svelte';
  import { plural } from '../../../lib/plural';
  import type { ReportQualitySnapshot } from './reportQuality';
  import { formatStamp } from './securityReportLabels';

  let { snapshot }: { snapshot: ReportQualitySnapshot } = $props();

  const reachCounts = $derived.by(() => {
    const counts = { reachable: 0, notUsed: 0, flow: 0, unavailable: 0 };
    for (const item of snapshot.reachability) {
      if (item.certainty === 'confirmed_reachable') counts.reachable += 1;
      else if (item.certainty === 'confirmed_not_used') counts.notUsed += 1;
      else if (item.certainty === 'flow_reported_unverified') counts.flow += 1;
      else counts.unavailable += 1;
    }
    return counts;
  });
</script>

<!-- OT-18.15 & OT-18.19: Working tree & Advisory DB snapshot -->
<section class="rq-card" aria-label="Provenance and database snapshots">
  <div class="rq-head">
    <h3>Working tree &amp; advisory database</h3>
    <Badge
      tone={snapshot.uncommitted.working_tree_status === 'dirty'
        ? 'warn'
        : snapshot.uncommitted.working_tree_status === 'clean'
          ? 'ok'
          : 'neutral'}
      label={snapshot.uncommitted.working_tree_status === 'dirty'
        ? 'Uncommitted changes'
        : snapshot.uncommitted.working_tree_status === 'clean'
          ? 'Clean committed revision'
          : 'Working-tree status unavailable'}
    />
  </div>
  <p class="rq-dim">{snapshot.uncommitted.banner_detail}</p>
  {#if snapshot.dbSnapshots.engines.length > 0}
    <ul class="rq-list">
      {#each snapshot.dbSnapshots.engines as eng (eng.engine)}
        <li>
          <span class="rq-strong">{eng.engine} {eng.engine_version}</span>
          · Advisory DB snapshot: {eng.db_snapshot_date ? formatStamp(eng.db_snapshot_date) : 'Unavailable'}
          {#if eng.engine_updated_at}
            · Engine updated: {formatStamp(eng.engine_updated_at)}
          {/if}
          {#if eng.stale}
            <Badge tone="warn" label="Stale DB" />
          {/if}
        </li>
      {/each}
    </ul>
  {:else}
    <p class="rq-dim">No advisory database snapshot dates were recorded in this report.</p>
  {/if}
</section>

<!-- OT-18.16: Root- and analyzer-scoped reachability certainty -->
<section class="rq-card" aria-label="Reachability certainty">
  <div class="rq-head">
    <h3>Reachability certainty</h3>
    <Badge tone="info" label={plural(snapshot.reachability.length, 'finding')} />
  </div>
  <p class="rq-dim">
    Unavailable reachability data is scoped by analyzer and root, and kept separate from confirmed non-use.
  </p>
  <div class="rq-grid">
    <div class="rq-stat"><span>Confirmed reachable</span><span class="rq-num">{reachCounts.reachable}</span></div>
    <div class="rq-stat"><span>Confirmed not used</span><span class="rq-num">{reachCounts.notUsed}</span></div>
    <div class="rq-stat"><span>Flow reported</span><span class="rq-num">{reachCounts.flow}</span></div>
    <div class="rq-stat"><span>Reachability unavailable</span><span class="rq-num">{reachCounts.unavailable}</span></div>
  </div>
</section>

<!-- OT-18.04: Severity differences across reporting sources -->
{#if snapshot.severityDivergences.length > 0}
  <section class="rq-card" aria-label="Severity differences across sources" data-testid="rq-severity-divergences">
    <div class="rq-head">
      <h3>Severity differences across sources</h3>
      <Badge tone="info" label={plural(snapshot.severityDivergences.length, 'difference')} />
    </div>
    <ul class="rq-list">
      {#each snapshot.severityDivergences as item (item.trace.finding_fingerprint)}
        <li>
          <span class="rq-strong" dir="ltr">{item.trace.rule}</span>
          ({item.trace.disposition}{#if item.trace.duplicate_of} · dup of {item.trace.duplicate_of}{/if}):
          {item.summary}
        </li>
      {/each}
    </ul>
  </section>
{/if}

<!-- OT-18.05, OT-18.06, OT-18.07: Waivers, expiry notifications & orphaned suppressions -->
<section class="rq-card" aria-label="Waivers, expiry and orphaned suppressions">
  <h3>Waiver hygiene &amp; temporary exceptions</h3>
  <div class="rq-grid">
    <div class="rq-stat"><span>Multi-version waivers</span><span class="rq-num">{snapshot.multiVersionWaivers.length}</span></div>
    <div class="rq-stat"><span>Expiring exceptions</span><span class="rq-num">{snapshot.expiringExceptions.length}</span></div>
    <div class="rq-stat"><span>Orphaned suppressions</span><span class="rq-num">{snapshot.orphanedSuppressions.length}</span></div>
  </div>
  {#if snapshot.multiVersionWaivers.length > 0}
    <ul class="rq-list" data-testid="rq-multi-version-waivers">
      {#each snapshot.multiVersionWaivers as mv (mv.waiver_id)}
        <li>
          <span class="rq-strong">{mv.summary}</span>
          ({mv.matched_versions.map((v) => `${v.installed_version}: ${v.traces.map((t) => `${t.finding_fingerprint} [${t.disposition}]`).join(', ')}`).join(' · ')})
        </li>
      {/each}
    </ul>
  {/if}
  {#if snapshot.expiringExceptions.length > 0}
    <ul class="rq-list" data-testid="rq-expiring-exceptions">
      {#each snapshot.expiringExceptions as note (note.trace.finding_fingerprint + note.expires_at)}
        <li>
          <Badge tone={note.urgency === 'expired' ? 'bad' : 'warn'} label={note.urgency} />
          {note.message}
          {#if note.trace.duplicate_of} (duplicate of {note.trace.duplicate_of}){/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if snapshot.orphanedSuppressions.length > 0}
    <ul class="rq-list" data-testid="rq-orphaned-suppressions">
      {#each snapshot.orphanedSuppressions as orph (orph.suppression_id)}
        <li>
          <Badge tone="warn" label="Orphaned" />
          {orph.recommendation}
          {#if orph.historical_traces.length > 0}
            · Evidence: {orph.historical_traces.map((t) => `${t.finding_fingerprint} [${t.disposition}]`).join(', ')}
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .rq-card { display: grid; gap: var(--sp-3); padding: var(--sp-4); border: 1px solid var(--separator); border-radius: var(--radius-m); background: var(--surface); }
  .rq-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .rq-dim { margin: 0; color: var(--text-dim); line-height: 1.5; }
  .rq-strong { font-weight: 600; }
  .rq-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(130px, 1fr)); gap: var(--sp-3); }
  .rq-stat { display: grid; gap: var(--sp-1); padding: var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); }
  .rq-num { font-size: var(--fs-l); font-weight: 600; font-variant-numeric: tabular-nums; }
  .rq-list { margin: 0; padding-inline-start: var(--sp-6); display: grid; gap: var(--sp-2); color: var(--text-dim); }
</style>
