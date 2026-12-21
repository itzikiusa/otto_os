import type { Criterion, ThreadFlowCheck } from '../../../lib/api/types';
import { newCriterion } from './goalForm.ts';

// Accept only Record Behaviour's digest-bound case check, including the
// optional shell-quoted port subject. Benchmarks have separate metric rules.
const REPLAY = /^'(?:[^'\r\n]|'\\'')+' cases replay --from '(?:[^'\r\n]|'\\'')+' --digest ([0-9a-f]{64})(?: --subject '(?:[^'\r\n]|'\\'')+')?$/;

export function recordingVersion(check: ThreadFlowCheck): string | null {
  if (check.source !== 'record' || check.kind !== 'command' || !check.expect.trim()) return null;
  return REPLAY.exec(check.command ?? '')?.[1] ?? null;
}

export function addReplay(existing: Criterion[], check: ThreadFlowCheck): Criterion[] {
  const version = recordingVersion(check);
  if (!version || !check.command || existing.some((c) => c.command === check.command)) return existing;
  const rows = existing.length === 1 && !existing[0].text.trim() && !existing[0].how && !existing[0].command ? [] : existing;
  return [...rows, {
    ...newCriterion(rows),
    verify: 'command',
    text: `${check.title} · ${check.expect} · flow ${check.run_id} · ${version.slice(0,12)}`,
    command: check.command,
  }];
}
