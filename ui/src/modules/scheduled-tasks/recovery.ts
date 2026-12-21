import type { ScheduledTask, ScheduledTaskRun } from '../../lib/api/types';

export type Address = Record<string, unknown>;
export interface Target { kind: string; address: string }
export function addresses(primary: Address): Address[] {
  if (!primary?.type || primary.type === 'none') return [];
  const { also, ...first } = primary;
  return [first, ...(Array.isArray(also) ? also.filter((d) => d && typeof d === 'object') : [])];
}
export function extraTargets(primary: Address): Target[] {
  return addresses(primary).slice(1).map((d) => ({ kind: String(d.type), address: String(d.chat_id ?? d.to ?? d.url ?? '') }));
}
export function deliveryOptions(targets: Target[], start: string, end: string, age: number | undefined, heartbeat?: number) {
  return {
    ...(targets.length ? { also: targets.map(({ kind, address }) => ({
      type: kind, [kind === 'email' ? 'to' : kind === 'webhook' ? 'url' : 'chat_id']: address.trim(),
    })) } : {}),
    ...(start || end ? { quiet: [start, end] } : {}),
    ...(heartbeat != null ? {heartbeat} : {}),
    ...(age != null ? { max_age_min: age } : {}),
  };
}
export function recoveryOptions(policy: string, limit: number, dates: string, output: string) {
  const holidays = [...new Set(dates.split(/[\s,]+/).filter(Boolean))].sort();
  return {
    ...(policy ? { missed: policy } : {}),
    ...(policy === 'catch_up' ? { catch_up: limit } : {}),
    ...(holidays.length ? { holidays } : {}),
    ...(output.trim() ? { output_path: output.trim() } : {}),
  };
}
function normalizedOutput(value: unknown, cwd: string) {
  if (typeof value !== 'string' || !value.trim()) return '';
  const file = value.trim();
  const path = file.startsWith('/') ? file : cwd.trim() ? `${cwd.trim()}/${file}` : '';
  if (!path) return '';
  const parts: string[] = [];
  for (const name of path.split('/')) {
    if (name === '.' || name === '') continue;
    if (name !== '..') parts.push(name);
    else if (parts.length && parts.at(-1) !== '..') parts.pop();
    else if (!path.startsWith('/')) parts.push('..');
  }
  return (path.startsWith('/') ? '/' : '') + parts.join('/');
}
export function competitors(tasks: ScheduledTask[], output: string, cwd: string, id: string | null) {
  const path = normalizedOutput(output, cwd);
  return path ? tasks.filter((t) => t.enabled && t.id !== id && normalizedOutput(t.schedule.output_path, t.cwd) === path) : [];
}
export function previousDelivered(runs: ScheduledTaskRun[], id: string) {
  const i = runs.findIndex((r) => r.id === id);
  return i < 0 ? undefined : runs.slice(i + 1).find((r) => r.delivered && !!r.report_rel);
}
export function disconnected(task: ScheduledTask, available: ReadonlySet<string> | null, sender?: {owner: string; verified: boolean} | null) {
  return [...new Set(addresses(task.destination).map((d) => String(d.type))
    .filter((kind) => kind === 'email' ? sender && sender.owner === task.created_by && !sender.verified
      : available && ['slack', 'telegram'].includes(kind) && !available.has(kind)))];
}
