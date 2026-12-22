// The words and tone of a flow run's status for the pages outside Factory (a
// run's thread in Threads, the IDE's security reviews): Factory's flowModel
// says the same, without its weight (unit/thread-flows.test.ts compares them).
// Pure.
import type { FlowRunStatus } from './api/types';

export interface FlowRunStatusMeta {
  label: string;
  tone: 'neutral' | 'info' | 'warning' | 'danger' | 'success' | 'muted';
  /** Animated (running). */
  pulse?: boolean;
}

export const RUN_STATUS: Record<FlowRunStatus, FlowRunStatusMeta> = {
  queued: { label: 'Queued', tone: 'neutral' },
  running: { label: 'Working', tone: 'info', pulse: true },
  waiting_input: { label: 'Needs your input', tone: 'warning' },
  paused: { label: 'Paused', tone: 'neutral' },
  completed: { label: 'Completed', tone: 'success' },
  failed: { label: 'Failed', tone: 'danger' },
  cancelled: { label: 'Canceled', tone: 'muted' },
};
