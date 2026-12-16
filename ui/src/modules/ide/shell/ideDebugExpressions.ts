// DAP variable handles are scoped to a particular stop. The same number
// can refer to an unrelated value in another pause or another session.
import { api } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import { toastError } from '../../../lib/toastError';
import type { IdeDebugSessionSnapshot, IdeVariable } from '../store/ideTypes';
import type { IdeLspSearchHost } from './ideLspAndSearchHelpers';

function sameStop(before: IdeDebugSessionSnapshot, now: IdeDebugSessionSnapshot | null): boolean {
  return now?.id === before.id && now.stop_seq === before.stop_seq && now.active_frame_id === before.active_frame_id;
}

export async function runExpandVariables(host: IdeLspSearchHost, variablesRef: number): Promise<IdeVariable[]> {
  if (!host.activeDebug || variablesRef <= 0) return [];
  const session = host.activeDebug;
  try {
    const resp = await api.post<{ variables: IdeVariable[] }>(
      `/ide/debug/sessions/${encodeURIComponent(session.id)}/variables`,
      { variables_reference: variablesRef },
    );
    if (!sameStop(session, host.activeDebug)) return [];
    const list = resp.variables ?? [];
    host.expandedVariables = { ...host.expandedVariables, [variablesRef]: list };
    return list;
  } catch (e) {
    toastError('Couldn’t inspect variables', e);
    return [];
  }
}

export async function runEvaluateDebug(
  host: IdeLspSearchHost,
  expression: string,
  context: 'watch' | 'repl' | 'hover' = 'repl',
  frameId?: number,
): Promise<string> {
  const expr = expression.trim();
  if (!expr || !host.activeDebug) return '';
  const afterSeq = host.activeDebug.output?.[host.activeDebug.output.length - 1]?.seq; // console position (daemons that send `seq`)
  const session = host.activeDebug;
  try {
    const resp = await api.post<{ result: string; var_type?: string; variables_reference: number }>(
      `/ide/debug/sessions/${encodeURIComponent(session.id)}/evaluate`,
      { expression: expr, frame_id: frameId ?? host.activeDebug.active_frame_id ?? undefined, context },
    );
    if (!sameStop(session, host.activeDebug)) return '';
    if (context === 'repl') {
      host.replEntries = [
        ...host.replEntries,
        { id: `${Date.now()}-${host.replEntries.length}`, expression: expr, result: resp.result, var_type: resp.var_type, variables_reference: resp.variables_reference ?? 0, afterSeq },
      ].slice(-100);
    }
    return resp.result;
  } catch (e) {
    const msg = loadErrorText(e);
    if (!sameStop(session, host.activeDebug)) return '';
    if (context === 'repl') {
      host.replEntries = [...host.replEntries, { id: `${Date.now()}-${host.replEntries.length}`, expression: expr, result: msg, isError: true, afterSeq }].slice(-100);
    }
    return msg;
  }
}

export async function runSetDebugVariable(
  host: IdeLspSearchHost,
  variablesRef: number,
  name: string,
  value: string,
): Promise<boolean> {
  if (!host.activeDebug || variablesRef <= 0 || !name.trim()) return false;
  const session = host.activeDebug;
  try {
    await api.post<{ value: string; var_type?: string | null; variables_reference: number }>(
      `/ide/debug/sessions/${encodeURIComponent(session.id)}/set-variable`,
      { variables_reference: variablesRef, name, value },
    );
    if (!sameStop(session, host.activeDebug)) return false;
    await runExpandVariables(host, variablesRef);
    return sameStop(session, host.activeDebug);
  } catch (e) {
    toastError(`Couldn’t set ${name}`, e);
    return false;
  }
}
