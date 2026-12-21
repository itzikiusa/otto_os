<script lang="ts">
  import type { ChangeDetail, ChangeReview } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import { fmtLocalDateTime } from '../../lib/dateFmt';
  import { auth } from '../../lib/stores/auth.svelte';
  import { personName } from './database-changes';
  import { windowTime, independentOperator, cancellationBoundary, compensation, dataOf, earliestWindow, impact, operationalRisks, pendingEvents, rejectedRevision, storedRange, type Engine } from './change-review';

  let {detail,approve,execute,submit,busy,record,clone,engine,targetName}:{
    targetName:(id:string)=>string; detail:ChangeDetail; approve:boolean; execute:boolean; submit:boolean; busy:boolean;
    record:(event:ChangeReview)=>Promise<boolean>; clone:(sql?:string,target?:number)=>void; engine:Engine|undefined;
  }=$props();

  const change=$derived(detail.change);
  const history=$derived(detail.history);
  const prior=$derived(rejectedRevision(history,change.revision));
  const questions=$derived(pendingEvents(history,'question'));
  const checks=$derived(pendingEvents(history,'aftercare'));
  const windowEvent=$derived(history.findLast(e=>e.action==='window' && e.revision===change.revision));
  const terminal=$derived(['partially_applied','failed','outcome_unknown','succeeded'].includes(change.status));
  const risks=$derived(operationalRisks(detail));
  const attempts=$derived(detail.attempts.filter(a=>a.started_at));
  const me=$derived(auth.me?.id);
  const real=$derived(auth.realUser?.id ?? me);
  const independent=$derived(independentOperator(detail,me,real));
  const ask=$derived(change.status==='awaiting_review' && approve);
  const schedule=$derived(change.status==='approved' && change.approved_by===me && change.approved_real_by===real && approve);

  let question=$state(''), range=$state<{start:number;end:number}|null>(null);
  let availability=$state(['','','','']);
  let due=$state(''), task=$state(''), evidence=$state(''), checked=$state<Record<string,string>>({});
  let target=$state(0), confirmed=$state<number[]>([]);
  const active=$derived(attempts[target]);
  const reconciled=$derived(history.findLastIndex(e=>e.action==='reconciled' && dataOf(e).attempt_id===active?.id));
  const inspection=$derived(history.findLast(e=>e.action==='inspected' && dataOf(e).attempt_id===active?.id));
  const verified=$derived(confirmed.filter(n=>!inspection || dataOf(inspection).checks?.[n-1]!=='absent'));
  async function inspect(){
    const attempt=active;
    const target=attempt.node?.replace(/^db:/,'');
    const ok=await confirmer.ask('Use your read-only query access on '+target+' at '+targetName(attempt.connection_id)+' to verify added columns? Anyone with access to this change can see the observations.',{title:'Inspect postconditions?',confirmLabel:'Inspect columns',danger:false});
    if(ok && attempt.id===active?.id && await record({action:'inspect',attempt_id:attempt.id}))confirmed=[];
  }
  const common=$derived(earliestWindow(availability,Date.now()));
  function selectRange(input:HTMLTextAreaElement){
    range=storedRange(change.script,input.selectionStart,input.selectionEnd);
  }
  async function saveQuestion(){
    if(range && await record({action:'question',...range,note:question})){question='';range=null;}
  }
</script>

{#if prior}
  <details>
    <summary>Compare with rejected revision {prior.revision}</summary>
    {#if prior.reason}<p>{prior.reason}</p>{/if}
    <DiffView before={prior.before} after={change.script} mode="word" contextLines={3}/>
  </details>
{/if}
{#if questions.length || ask}
  <details open={questions.length>0}>
    <summary>Reviewer questions · {questions.length} open</summary>
    {#each questions as item (item.id)}
      {@const info=dataOf(item)}
      <article>
        <strong>{personName(detail,item.actor_id)} · Revision {item.revision}</strong>
        <p>Characters {(info.start??0)+1}–{info.end}</p>
        <code dir="ltr">{info.quote}</code>
        <p>{info.note}</p>
        {#if approve && item.actor_id===me && item.real_actor_id===real}
          <button class="btn" disabled={busy} onclick={()=>record({action:'resolve',event_id:item.id})}>Mark resolved</button>
        {/if}
      </article>
    {/each}
    {#if ask}
      <label>Select the SQL to ask about
        <textarea readonly rows="5" dir="ltr" value={change.script} onselect={e=>selectRange(e.currentTarget)}></textarea>
      </label>
      {#if range}<code dir="ltr">{change.script.slice(range.start,range.end)}</code>{/if}
      <label>Question<input dir="auto" bind:value={question} maxlength="1024"/></label>
      <button class="btn" disabled={busy||!range||range.end-range.start>2048||question.trim().length<3} onclick={saveQuestion}>Attach question</button>
    {/if}
  </details>
{/if}
{#if windowEvent}
  <p>Approved start window · {windowTime(dataOf(windowEvent).start!)} – {windowTime(dataOf(windowEvent).end!)}</p>
{/if}
{#if schedule}
  <details>
    <summary>Find a maintenance window</summary>
    <p>Enter local availability for {personName(detail,change.executor_id)} and {personName(detail,change.approved_by)}. The shared interval limits when execution can start. Nothing runs automatically.</p>
    <div class="pair">
      {#each ['Executor from','Executor until','Approver from','Approver until'] as name,i (name)}
        <label>{name}<input type="datetime-local" bind:value={availability[i]}/></label>
      {/each}
    </div>
    {#if common}
      <p>Earliest overlap · {windowTime(common.start)} – {windowTime(common.end)}</p>
      <button class="btn" disabled={busy} onclick={()=>common && record({action:'window',...common})}>{windowEvent?'Replace':'Set'} start window</button>
    {:else if availability.every(Boolean)}<p>No upcoming overlap. Check the start and end times.</p>{/if}
  </details>
{/if}
{#if change.status==='running'}<p>{cancellationBoundary(detail.attempts)}</p>{/if}
{#if terminal}
  <details open={change.status!=='succeeded'||risks.length>0}>
    <summary>Operational risks · {risks.length} outstanding</summary>
    {#each risks as risk (risk)}<p class="warn">{risk}</p>{/each}
    {#if !risks.length}<p>No open checks in the visible history. Verify live postconditions before closing.</p>{/if}
    {#if submit && ['failed','partially_applied'].includes(change.status)}
      <button class="btn" disabled={busy} onclick={()=>clone()}>Clone intent into a new draft</button>
    {/if}
    {#if active && (change.status!=='succeeded'||history.some(e=>e.action==='reconciled'))}
      <label>Target to verify
        <select bind:value={target} onchange={()=>{confirmed=[];evidence='';}}>
          {#each attempts as attempt,i (attempt.id)}
            <option value={i}>Target {attempt.ordinal+1} · {attempt.node?.replace(/^db:/,'')}</option>
          {/each}
        </select>
      </label>
      <p>{active.summary}</p>
      <p>A driver response does not prove a commit. Check each effect with read-only queries. Leave unknown effects unchecked.</p>
      {#if engine}
        {#if execute && impact(change.script,engine).some(step=>/^ALTER\s+TABLE\b/i.test(step.statement))}
          <button class="btn" disabled={busy} onclick={inspect}>Inspect added columns…</button>
        {/if}
        {#if inspection}
          <p>Observed {fmtLocalDateTime(inspection.created_at)} by {personName(detail,inspection.actor_id)}. A present column could predate this change.</p>
        {/if}
        {#each impact(change.script,engine) as step (step.number)}
          {@const check=inspection ? dataOf(inspection).checks?.[step.number-1] : undefined}
          <label class="check">
            <input type="checkbox" disabled={check==='absent'} bind:group={confirmed} value={step.number}/>
            <span>Confirmed effect {step.number}<code dir="ltr">{step.sql}</code>
              {#if check==='present'}Column present{:else if check==='absent'}Column absent{:else}Effect unknown · verify manually{/if}
            </span>
          </label>
        {/each}
        {#if submit && verified.length && change.status!=='succeeded'}
          <button class="btn" disabled={busy} onclick={()=>engine && clone(compensation(change.script,engine,verified),active.ordinal)}>Draft compensation for verified effects</button>
        {/if}
      {/if}
      {#each history.filter((e,i)=>i>reconciled && e.action==='attested' && dataOf(e).attempt_id===active.id) as item (item.id)}
        <p>Attested by {personName(detail,item.actor_id)} · {dataOf(item).note}</p>
      {/each}
      {#if execute && independent && active.state!=='outcome_unknown'}
        <label>Read-only evidence<textarea dir="auto" bind:value={evidence} rows="2" maxlength="1024" placeholder="Describe observed postconditions without sensitive data"></textarea></label>
        <button class="btn" disabled={busy||evidence.trim().length<10} onclick={async()=>{
          if(await record({action:'attest',attempt_id:active.id,note:evidence})) evidence='';
        }}>Attest evidence</button>
      {/if}
    {/if}
    {#each checks as item (item.id)}
      <article>
        <strong>{dataOf(item).note}</strong>
        <p>Due {fmtLocalDateTime(dataOf(item).due!)}</p>
        {#if execute}
          <label>Observed result<input dir="auto" bind:value={checked[item.id]} maxlength="1024"/></label>
          <button class="btn" disabled={busy||!(checked[item.id]?.trim().length>=3)} onclick={()=>record({action:'complete',event_id:item.id,note:checked[item.id]})}>Complete check</button>
        {/if}
      </article>
    {/each}
    {#if execute}
      <label>Aftercare check<input dir="auto" bind:value={task} maxlength="1024" placeholder="Verify backfill count after replication catches up"/></label>
      <label>Check due<input type="datetime-local" bind:value={due}/></label>
      <button class="btn" disabled={busy||!Number.isFinite(Date.parse(due))||task.trim().length<3} onclick={async()=>{
        if(await record({action:'aftercare',due:Date.parse(due),note:task})){task='';due='';}
      }}>Add check</button>
    {/if}
  </details>
{/if}

<style>
  details,p{margin-block:10px;font-size:var(--fs-s);overflow-wrap:anywhere}
  article{padding:10px;background:var(--surface-2);border-radius:var(--radius-s);margin-block:8px}
  summary{cursor:pointer;font-weight:500}
  .warn{color:var(--warning)}
  code{display:block;white-space:pre-wrap;margin-block:4px}
  label{display:grid;gap:4px;min-width:0;margin-block:10px}
  .check,.pair{display:flex;gap:8px;align-items:flex-start}
  .pair{flex-wrap:wrap}
  input,textarea,select{min-width:0;padding:8px;color:var(--text);background:var(--surface-2);border:1px solid var(--border);border-radius:var(--radius-s)}
  textarea{resize:vertical}
  textarea[readonly]{font-family:var(--font-mono)}
</style>
