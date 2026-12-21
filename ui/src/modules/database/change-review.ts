import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache.ts';
import { codeStatements } from '../../lib/database/sql-util.ts';
import type { ChangeAttempt, ChangeDetail, ChangeEvent, ChangeObservation, DatabaseChange } from '../../lib/api/types';

export type Engine = 'mysql' | 'postgres';
export type ReviewData = {
  script?: string; quote?: string; start?: number; end?: number; event_id?: string;
  observations?: ChangeObservation[];
  checks?: ('present'|'absent'|'unknown')[];
  attempt_id?: string; note?: string; evidence?: string; due?: number;
};
export const dataOf = (event: ChangeEvent) => (event.data ?? {}) as ReviewData;

export function latestRehearsal(detail:ChangeDetail) {
  const event=detail.history.findLast(e=>e.action==='rehearsed' && e.revision===detail.change.revision);
  const rows=event && dataOf(event).observations;
  return event && Array.isArray(rows) ? {event,observations:rows} : undefined;
}

export function observations(change: DatabaseChange) {
  return (change.validation as {observed?:{matched:string;column_count:number}[]} | null)?.observed ?? [];
}

/** Keep offsets in editor units even when the persisted script uses CRLF. */
export function storedRange(script: string, start: number, end: number) {
  const text = script.replace(/\r\n?/g, '\n');
  if (start < 0 || end <= start || end > text.length) return null;
  function position(offset: number) {
    let pos=0;
    for (let i=0;i<offset;i++,pos++) if (script[pos]==='\r' && script[pos+1]==='\n') pos++;
    return pos;
  }
  return { start: position(start), end: position(end) };
}

export function importSql(bytes: Uint8Array) {
  if (!bytes.length || bytes.length > 262144) throw new Error('Choose a non-empty SQL file up to 256 KiB.');
  let text: string;
  try {
    text = new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes);
  } catch {
    throw new Error('Save the SQL as UTF-8 before importing.');
  }
  const encoded = new TextEncoder().encode(text);
  if (text.includes('\0') || encoded.length!==bytes.length || !bytes.every((b,i)=>encoded[i]===b))
    throw new Error('The SQL file could not round-trip as UTF-8. Check the encoding.');
  return text;
}

/** A month name avoids swapping month and day when the system date input
 * and webview formatters use different locales. Show the local zone too. */
export function windowTime(value:number,locale?:string) {
  return getDateTimeFormat(locale,{
    month:'short',day:'numeric',year:'numeric',hour:'numeric',minute:'2-digit',timeZoneName:'short',
  }).format(value);
}

export function earliestWindow(times: string[], now: number) {
  const [a,b,c,d] = times.map(s=>Date.parse(s));
  const start = Math.max(a,c,now), end = Math.min(b,d);
  return start < end ? {start,end} : null;
}

export function rejectedRevision(events: ChangeEvent[], revision:number) {
  const rejection = events.findLast(e=>e.action==='rejected' && e.revision<revision);
  if (!rejection) return;
  const snapshot = events.findLast(e=>e.revision===rejection.revision && typeof dataOf(e).script==='string');
  if (snapshot) return {revision: snapshot.revision, before: dataOf(snapshot).script!, reason: dataOf(rejection).note};
}

export function pendingEvents(events: ChangeEvent[], action:'question'|'aftercare') {
  const resolved = new Set(events.filter(e=>e.action===(action==='question'?'resolved':'checked')).map(e=>dataOf(e).event_id));
  return events.filter(e=>e.action===action && !resolved.has(e.id));
}

const ddl = /^(?:ALTER|DROP|CREATE|TRUNCATE|RENAME)\b/i;
const objectPattern = /^(?:UPDATE|DELETE\s+FROM|INSERT\s+INTO|(?:CREATE|ALTER|DROP|TRUNCATE|RENAME)\s+(?:TABLE|VIEW)|TRUNCATE|CREATE\s+(?:UNIQUE\s+)?INDEX\s+(?:CONCURRENTLY\s+)?\w+\s+ON)\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?(\w+(?:\.\w+)?)\b/i;

export function impact(sql:string, engine:Engine) {
  return codeStatements(sql,engine==='postgres'?'pg':'sql').map(({text,code},i)=>{
    const statement=code.trim().replace(/;$/,'').trim();
    const object=statement.match(objectPattern)?.[1];
    const warnings:string[]=[];
    const schema=ddl.test(statement);
    if (schema && engine==='mysql') {
      warnings.push(/\bTEMPORARY\s+TABLE\b/i.test(statement)
        ? 'Temporary table DDL has special commit and rollback rules.'
        : 'MySQL DDL may implicitly commit before and after this statement.');
    }
    if (/^CREATE\s+(UNIQUE\s+)?INDEX\b/i.test(statement) || /^ALTER\s+TABLE\b.*\bADD\s+(?:UNIQUE\s+)?(?:KEY|INDEX)\b/is.test(statement)) {
      if (engine==='postgres') warnings.push(/\bCONCURRENTLY\b/i.test(statement)
        ? 'Concurrent build allows writes and must run outside a transaction block.'
        : 'Index build blocks writes. Consider CREATE INDEX CONCURRENTLY.');
      else warnings.push(/\bLOCK\s*=\s*NONE\b/i.test(statement)
        ? 'Online build requested. Metadata locks may still delay writes.'
        : 'Index build may block writes. Check online DDL support.');
    }
    if (/^(UPDATE|DELETE)\b/i.test(statement) && !/\bWHERE\b/i.test(statement)) warnings.push('No WHERE clause. Verify the full-table impact.');
    const range=text.match(/^\s*--\s*expect rows\s+(\d+)(?:\s*\.\.\s*(\d+))?\s*$/im);
    const expected=range ? {min:Number(range[1]),max:Number(range[2]??range[1])} : null;
    if (expected && (!Number.isSafeInteger(expected.max)||expected.max<expected.min)) warnings.push('Invalid expected row range.');
    return {number:i+1,sql:text.trim(),statement,object,warnings,expected,schema};
  });
}

export function syntaxWarnings(sql:string,engine:Engine) {
  const statements=impact(sql,engine);
  const messages=new Set<string>();
  for(const {statement} of statements) {
    if(engine==='mysql' && /\b(?:CONCURRENTLY|ILIKE|SERIALIZABLE\s+DEFERRABLE)\b|\bON\s+CONFLICT\b/i.test(statement))
      messages.add('MySQL does not support PostgreSQL CONCURRENTLY, ILIKE or ON CONFLICT syntax.');
    if(engine==='postgres' && /\b(?:AUTO_INCREMENT|UNSIGNED|ENGINE\s*=|DUPLICATE\s+KEY|AFTER\s+\w+|LOCK\s*=)/i.test(statement))
      messages.add('PostgreSQL does not support these MySQL column, duplicate-key or table options.');
  }
  return [...messages];
}

export function dependentViews(sql:string, catalog:string, engine:Engine) {
  const changed=impact(sql,engine).filter(s=>/^ALTER\s+TABLE\b/i.test(s.statement));
  const views=new Set<string>();
  const consumers=new Map<string,string[]>();
  const local=(name:string)=>name.toLowerCase().split('.').at(-1)!;
  for(const {statement} of impact(catalog,engine)) {
    const view=statement.match(/^CREATE\s+(?:OR\s+REPLACE\s+)?VIEW\s+(\w+(?:\.\w+)?)\b/i)?.[1];
    if(!view) continue;
    const tables=[...statement.matchAll(/\b(?:FROM|JOIN)\s+(\w+(?:\.\w+)?)/gi)].map(m=>local(m[1]));
    for(const name of tables) {
      const names=consumers.get(name)??[];
      names.push(view);
      consumers.set(name,names);
    }
    const references=new Set(statement.toLowerCase().match(/\w+/g)??[]);
    if(changed.some(s=>{
      if(!s.object || !tables.includes(local(s.object))) return false;
      const column=s.statement.match(/^ALTER\s+TABLE\s+\w+(?:\.\w+)?\s+(?:DROP|RENAME|ALTER|MODIFY|CHANGE)\s+(?:COLUMN\s+)?(?:IF\s+EXISTS\s+)?(\w+)/i)?.[1];
      return !column || statement.includes('*') || references.has(column.toLowerCase());
    })) views.add(view);
  }
  // Set iteration also visits newly added consumers. Cyclic view references
  // terminate without repeatedly visiting the same definition.
  for(const view of views)
    for(const dependent of consumers.get(local(view))??[])views.add(dependent);
  return [...views];
}

export function overlaps(change:DatabaseChange, changes:DatabaseChange[], engine:Engine) {
  const names=new Set(impact(change.script,engine).map(s=>s.object?.toLowerCase()).filter(Boolean));
  return changes.filter(other=>other.id!==change.id &&
    ['awaiting_review','approved','running','outcome_unknown'].includes(other.status) &&
    other.targets.some(t=>change.targets.some(c=>t.connection_id===c.connection_id && t.node===c.node)) &&
    impact(other.script,engine).some(s=>s.object && names.has(s.object.toLowerCase())));
}

export function cancellationBoundary(attempts:ChangeAttempt[]) {
  const active=attempts.find(t=>t.state==='running');
  const queued=attempts.find(t=>t.state==='queued');
  if(active) return `The first safe stopping point is after target ${active.ordinal+1} finishes. Canceling now may leave an unknown outcome.`;
  return queued ? `Stop before target ${queued.ordinal+1} starts. A dispatch may already be in flight.` : 'No further targets are queued.';
}

export function operationalRisks(detail:ChangeDetail) {
  const risks:string[]=[];
  for(const a of detail.attempts) {
    if(['failed','partially_applied','outcome_unknown','cancelled'].includes(a.state))
      risks.push(`Target ${a.ordinal+1} · ${a.state.replaceAll('_',' ')}`);
  }
  if(pendingEvents(detail.history,'question').length) risks.push('Unresolved reviewer questions');
  if(pendingEvents(detail.history,'aftercare').length) risks.push('Outstanding aftercare checks');
  if(detail.history.some((e,i)=>e.action==='reconciled' &&
    !detail.history.some((a,j)=>j>i && a.action==='attested' && dataOf(a).attempt_id===dataOf(e).attempt_id)))
    risks.push('Reconciliation still needs independent verification');
  return risks;
}

/** Never infer a committed effect from driver progress. Generate only a
 * commented, non-runnable inverse for an operator-verified additive edit. */
export function compensation(script:string, engine:Engine, confirmed:number[]) {
  return impact(script,engine).filter(step=>confirmed.includes(step.number)).reverse().map(step=>{
    const add=step.statement.match(/^ALTER\s+TABLE\s+(\w+)\s+ADD\s+(?:COLUMN\s+)?(\w+)\s+\w+$/i);
    return add ? `-- Verify dependencies and back up values before removal.\n-- ALTER TABLE ${add[1]} DROP COLUMN ${add[2]};`
      : `-- Statement ${step.number} needs a manual inverse from verified pre-change data.`;
  }).join('\n');
}

/** Index only revisions in the already authorization-filtered history. Never
 * associate a hidden snapshot with names from the latest revision. */
export function auditRows(detail:ChangeDetail, engine:Engine, query:string) {
  const objects=new Map<number,string[]>();
  const index=(revision:number,script:string)=>{
    const names=impact(script,engine).flatMap(step=>step.object?[step.object]:[]);
    objects.set(revision,[...new Set(names)]);
  };
  for(const event of detail.history) {
    const sql=dataOf(event).script;
    if(sql) index(event.revision,sql);
  }
  index(detail.change.revision,detail.change.script);
  const term=query.trim().toLowerCase();
  return detail.history.flatMap(event=>{
    const names=objects.get(event.revision)??[];
    if(term && ![event.action,detail.people?.[event.actor_id]??'',...names].some(s=>s.toLowerCase().includes(term)))return [];
    return [{event,names}];
  });
}

/** A planning estimate only. Scale a measured row payload to the reviewed
 * count for a single DML statement. Never infer a zero-size update from a
 * fixture which did not match any rows. */
export function rowImageEstimate(result:ChangeObservation[], counts:string[]) {
  if(!result.length || result.some(row=>row.failure))return null;
  const bytes=result.reduce((sum,row)=>sum+(row.row_bytes??0),0);
  const matches=result[0].affected;
  if(!bytes || !matches || !counts.length || result.length!==1)return null;
  const total=counts.reduce((sum,count)=>sum+Number(count),0);
  if(!Number.isSafeInteger(total)||total<0)return null;
  return Math.ceil(2*bytes*total/matches);
}

/** Keep the same binary units as both capacity fields, including exact ties. */
export function capacityGiB(bytes:number,locale?:string) {
  const amount=getNumberFormat(locale,{maximumSignificantDigits:5}).format(bytes/2**30);
  return amount+' GiB';
}

export function diskHeadroom(tableGiB:number|undefined,freeGiB:number|undefined) {
  if(tableGiB==null || freeGiB==null || !Number.isFinite(tableGiB) || !Number.isFinite(freeGiB) ||
    tableGiB<=0 || freeGiB<0)return null;
  const bytes=Math.abs(freeGiB-tableGiB)*2**30;
  if(!Number.isFinite(bytes))return null;
  return {bytes,warning:freeGiB<=tableGiB,shortfall:freeGiB<tableGiB};
}

/** Both identities must be independent. A truncated or filtered claim
 * history cannot establish the real identity of the dispatching operator. */
export function independentOperator(detail:ChangeDetail,me?:string,real?:string) {
  if(!me || !real)return false;
  const {change,history}=detail;
  const conflicts=(id:string|null)=>id===me || id===real;
  return ![change.author_id,change.real_author_id,change.executor_id].some(conflicts)
    && history.some(e=>e.action==='claimed')
    && !history.some(e=>['claimed','reconciled'].includes(e.action) &&
      (conflicts(e.actor_id)||conflicts(e.real_actor_id)));
}
