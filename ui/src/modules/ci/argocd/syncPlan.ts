import type { ArgoCdAppDetail, ArgoCdResourceStatus } from '../../../lib/api/types/argocd.ts';
import { getDateTimeFormat } from '../../../lib/intlCache.ts';
import { resourceId } from './deployment.ts';

export function scope(resources: ArgoCdResourceStatus[], selection: string[] | null, prune: boolean) {
  const keys = selection ? new Set(selection) : null;
  const selected = keys ? resources.filter(r => !r.hook && keys.has(resourceId(r))) : resources;
  const deletions = selected.filter(r => r.requires_pruning);
  return {
    selected, deletions,
    affected: selected.length - (prune ? 0 : deletions.length),
    valid: !keys || (keys.size > 0 && keys.size <= 200 && keys.size === selected.length && (prune || !deletions.length)),
  };
}

// Only project an exact subset of the controller's schedule syntax.
// Unsupported time zones, seconds and complex expressions stay unknown.
function field(s:string, min:number, max:number) {
  const set = new Set<number>();
  for (const part of s.split(',')) {
    const m = /^(\*|\d+)(?:-(\d+))?(?:\/(\d+))?$/.exec(part);
    if (!m) return;
    const start = m[1] === '*' ? min : +m[1];
    const end = m[2] ? +m[2] : m[1] === '*' || m[3] ? max : start;
    const step = Number(m[3] ?? 1);
    if (!step || start < min || end > max || start > end) return;
    for (let i=start; i<=end; i+=step) set.add(i);
  }
  return set;
}

export function nextWindow(w: ArgoCdAppDetail['windows'], now = Date.now()): number | null {
  if (!w) return null;
  if (w.can_sync === true) return now;
  if (!w.assigned.length || w.assigned.length > 32) return null;
  const zones = new Map<string, Map<number,number>>();
  const rules = [];
  for (const item of w.assigned) {
    if (!['deny','allow'].includes(item.kind)) return null;
    let offset = (_t:number) => 0;
    if (item.timezone && !['UTC','Etc/UTC'].includes(item.timezone)) {
      // Read offsets per quarter hour for modern time zones, including
      // half-hour transitions. Iteration is in real minutes across DST.
      const cache = zones.get(item.timezone) ?? new Map<number,number>();
      zones.set(item.timezone,cache);
      let fmt: Intl.DateTimeFormat;
      try {
        fmt = getDateTimeFormat('en-US',{timeZone:item.timezone,year:'numeric',month:'numeric',day:'numeric',hour:'numeric',minute:'numeric',hourCycle:'h23'});
      } catch { return null; }
      offset = (t:number) => {
        const slot = Math.floor(t/15)*15;
        let value = cache.get(slot);
        if (value === undefined) {
          const fields = Object.fromEntries(fmt.formatToParts(slot*60000).map(p=>[p.type,Number(p.value)]));
          value = Date.UTC(fields.year,fields.month-1,fields.day,fields.hour,fields.minute)/60000 - slot;
          cache.set(slot,value);
        }
        return value;
      };
    }
    const [m,h,day,month,dow,...rest] = item.schedule.trim().split(/\s+/);
    const dur = /^(?:(\d+)h)?(?:(\d+)m)?(?:0s)?$/.exec(item.duration);
    const minutes = Number(dur?.[1] || 0)*60 + Number(dur?.[2] || 0);
    if (day !== '*' || month !== '*' || !dow || rest.length || !minutes || minutes > 10080) return null;
    const mins = field(m,0,59), hours = field(h,0,23), days = field(dow,0,6);
    if (!mins || !hours || !days) return null;
    rules.push({offset,mins,hours,days,minutes,deny:item.kind === 'deny',until:-Infinity});
  }
  const allows = rules.some(r => !r.deny);
  const base = Math.floor(now / 60000);
  for (let i=-Math.max(...rules.map(r=>r.minutes));i<=10080;i++) {
    const t = base+i;

    let permitted = !allows, blocked = false;
    for (const r of rules) {
      const local = t + r.offset(t);
      const min = local%60, hour = Math.floor(local/60)%24, day = (Math.floor(local/1440)+4)%7;
      if (r.mins.has(min) && r.hours.has(hour) && r.days.has(day)) r.until = t+r.minutes;
      if (r.until > t) {
        if (r.deny) blocked = true;
        else permitted = true;
      }
    }
    if (i >= 0 && permitted && !blocked) return i === 0 ? null : t*60000;
  }
  return null;
}
