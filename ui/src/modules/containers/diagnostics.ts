import type { ContainerStatsResp } from '../../lib/api/types/containers';
import type { LogStreamFilter } from './containers-util';

// Session-only preferences. Never keep log buffers or pollers for a hidden tab.
export interface ContainerDiagnostics {
  logs?: {
    tail: number;
    timestamps: boolean;
    softWrap: boolean;
    streamFilter: LogStreamFilter;
    findQuery: string;
    anchor?: { timestamp?: string; top: number };
  };
  frozen?: ContainerStatsResp;
}

const sessions = new Map<string, ContainerDiagnostics>();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => sessions.clear());

export function diagnosticsFor(context: string, container: string): ContainerDiagnostics {
  const key = JSON.stringify([context, container]);
  const state = sessions.get(key) ?? {};
  sessions.delete(key);
  sessions.set(key, state);
  if (sessions.size > 128) sessions.delete(sessions.keys().next().value!);
  return state;
}
