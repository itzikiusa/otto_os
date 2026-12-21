<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson.ts';
  import type { DatabaseChange, ChangeObservation, ChangeDetail } from '../../lib/api/types';
  import { databaseChangesApi } from '../../lib/api/database-changes';
  import { plural } from '../../lib/plural';
  import { formatBytes } from '../../lib/metric-format';
  import { loadErrorText } from '../../lib/loadError';
  import { announce } from '../../lib/announce.svelte';
  import { fmtLocalDateTime } from '../../lib/dateFmt';
  import { personName } from './database-changes';
  import { capacityGiB, diskHeadroom, latestRehearsal, impact, observations, overlaps, rowImageEstimate, dependentViews, type Engine } from './change-review';

  let {change,detail,changes,engines,canTest}:{
    change:DatabaseChange; detail:ChangeDetail; changes:DatabaseChange[]; engines:Engine[]; canTest:boolean;
  }=$props();
  let fixture=$state('');
  let catalog=$state('');
  let tableSize=$state<number>(), available=$state<number>();
  let preview=$state.raw<ChangeObservation[]|undefined>(undefined);
  const saved=$derived(latestRehearsal(detail));
  const result=$derived(preview ?? saved?.observations ?? []);
  const statements=$derived(impact(change.script,engines[0]??'mysql'));
  let error=$state(''), running=$state(false);
  const rows=$derived(observations(change));
  const firstEngine=$derived(engines[0]);
  const collisions=$derived(detail.overlaps?.map(peer=>peer.title+' · '+peer.objects.join(', ')) ??
    (firstEngine ? overlaps(change,changes,firstEngine).map(c=>c.title) : []));
  const views=$derived(catalog && firstEngine ? dependentViews(change.script,catalog,firstEngine) : []);
  const headroom=$derived(diskHeadroom(tableSize,available));
  const projected=$derived(result.reduce((total,r)=>total+(r.row_bytes??0),0));
  const targetEstimate=$derived(rowImageEstimate(result,rows.map(row=>row.matched)));
  const example='[{"name":"orders","columns":["id","active"],"primary_key":"id","not_null":["active"],"rows":[[1,0],[2,0]]}]';

  async function rehearse(){
    running=true; error=''; preview=[];
    try{
      const parsed = safeJsonParseResult(fixture);
      if (!parsed.ok) throw parsed.error;
      const tables = parsed.value;
      if(!Array.isArray(tables)) throw new Error('Provide a JSON array of fixture tables.');
      preview=await databaseChangesApi.rehearse(change.id,change.revision,tables);
      const failed=preview.find(r=>r.failure);
      announce(failed ? `Rehearsal stopped at statement ${failed.statement}.` : 'Rehearsal complete.');
    }catch(e){
      error=e instanceof SyntaxError ? 'Check the JSON brackets, quotes and commas.' : loadErrorText(e);
      announce(error,{assertive:true});
    }finally{running=false;}
  }
</script>

{#each rows as observation,i (i)}
  <p class="observed">
    {change.targets[i]?.node.replace(/^db:/,'')} · {observation.matched} matching rows at validation
    {#if observation.column_count} · {observation.column_count} columns{/if}
    <br />A changed count stops dispatch and requires renewed review.
  </p>
{/each}
{#if change.content_hash && !rows.length}<p>No automatic row check for this SQL. Verify the scope before approval.</p>{/if}
{#if collisions.length}<p class="warn">Possible overlap on the same database · {collisions.join(' · ')}</p>{/if}
<details>
  <summary>Statement impact</summary>
  {#each engines as engine (engine)}
    <h4>{engine==='mysql'?'MySQL':'PostgreSQL'}</h4>
    {#each impact(change.script,engine) as step,i (i)}
      {@const observed=result[i]?.affected}
      <div class="statement">
        <strong>{step.number} · {step.object ?? 'Check object scope'}</strong>
        <code dir="ltr">{step.sql}</code>
        <p>Expected rows · {step.expected ? `${step.expected.min}–${step.expected.max}` : step.schema ? 'Schema change' : 'Unspecified'}
          {#if observed!=null} · Fixture matched {observed}{/if}
        </p>
        {#if step.expected && observed!=null && (observed<step.expected.min || observed>step.expected.max)}
          <p class="warn">Fixture result falls outside the expected range.</p>
        {/if}
        {#each step.warnings as warning (warning)}<p class="warn">{warning}</p>{/each}
      </div>
    {/each}
  {/each}
  <p>Matching considers shared table names on the same database. Check schema names, dynamic SQL and unsupported statements separately.</p>
  <label>View definitions to check
    <textarea dir="ltr" bind:value={catalog} rows="2" maxlength="131072" placeholder="CREATE VIEW open_orders AS SELECT … FROM orders"></textarea>
  </label>
  {#if catalog}<p>{views.length?`Views referencing edited tables · ${views.join(', ')}`:'No simple FROM or JOIN references found in these definitions.'}</p>{/if}
  <div class="pair">
    <label>Table and indexes (GiB)<input type="number" min="0" step="any" bind:value={tableSize}/></label>
    <label>Free space (GiB)<input type="number" min="0" step="any" bind:value={available}/></label>
  </div>
  {#if headroom}
    <p class:warn={headroom.warning}>
      {capacityGiB(headroom.bytes)} {headroom.shortfall?'shortfall':'remaining'} after one full copy, before logs and temporary files.
    </p>
  {/if}
</details>

{#if canTest || saved}
  <details>
    <summary>Rehearse on a synthetic copy</summary>
    <p>Supply synthetic JSON only. Otto runs simple UPDATE, DELETE, ADD COLUMN and CREATE INDEX statements in temporary SQLite memory. Lock timing, types and constraints differ from the target engine.</p>
    {#if canTest}
    <p>Optional constraints include primary_key, unique and not_null. Review history saves results without the fixture values.</p>
    <label>Fixture tables
      <textarea dir="ltr" rows="4" maxlength="524288" placeholder={example} disabled={running} bind:value={fixture} oninput={()=>{preview=[];error='';}}></textarea>
    </label>
    <button class="btn" onclick={rehearse} disabled={running||!fixture.trim()}>{running?'Rehearsing…':'Run isolated rehearsal'}</button>
    {#if error}<p class="error">{error}</p>{/if}
    {/if}
    {#if saved && !preview}
      <p>Revision {change.revision} · Rehearsed by {personName(detail,saved.event.actor_id)} · {fmtLocalDateTime(saved.event.created_at)}</p>
    {/if}
    {#each result as row (row.statement)}
      <div class="statement">
        <strong>Statement {row.statement}</strong> · {row.affected===null?'Affected rows unknown':plural(row.affected,'row')+' affected'} · {row.lock_us} µs fixture write lock
        {#if row.failure}<code dir="ltr">{statements[row.statement-1]?.sql}</code><p class="warn">{row.failure} Rehearsal stopped here. Effect unknown.</p>
        {:else if row.verified===true}<p>Verified on the fixture after commit.</p>
        {:else if row.verified===false}<p class="warn">The postcondition did not hold on the fixture.</p>
        {:else}<p>Fixture effect unverified.</p>{/if}
      </div>
    {/each}
    {#if projected}
      <p>Fixture log payload · {formatBytes(projected * 2)} for before and after row images.</p>
      {#if targetEstimate!==null}<p>Estimated across validated targets · {formatBytes(targetEstimate)} at the observed matching counts.</p>{/if}
      <p>Uses the average fixture row size. Excludes indexes, page writes and engine overhead.</p>
    {/if}
  </details>
{/if}

<style>
  details,.observed{margin-block:10px;font-size:var(--fs-s);overflow-wrap:anywhere}
  summary{cursor:pointer;font-weight:500}
  .statement{border-inline-start:2px solid var(--border);padding-inline-start:10px;margin-block:12px}
  p{margin-block:6px}
  .warn{color:var(--warning)}
  .error{color:var(--danger)}
  code{display:block;white-space:pre-wrap;margin-block:4px}
  label{display:grid;gap:4px;min-width:0;margin-block:10px}
  .pair{display:flex;flex-wrap:wrap;gap:8px}
  input,textarea{min-width:0;padding:8px;color:var(--text);background:var(--surface-2);border:1px solid var(--border);border-radius:var(--radius-s)}
  textarea{resize:vertical;font-family:var(--font-mono)}
</style>
