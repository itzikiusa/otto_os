// The choices of a work item in words, shared by the New work item page, the
// item's Setup and the workspace settings.
import type { FactoryAutonomy, FactoryDepth, FactoryKind } from '../../../lib/api/types';

export const KINDS: readonly { id: FactoryKind; label: string }[] = [
  { id: 'feature', label: 'Feature' },
  { id: 'bug', label: 'Bug' },
  { id: 'performance', label: 'Performance' },
  { id: 'chore', label: 'Chore' },
];
export const DEPTHS: readonly { id: FactoryDepth; label: string; hint: string }[] = [
  { id: 'quick', label: 'Quick', hint: 'One planner, one review pass. For small, clear changes.' },
  { id: 'standard', label: 'Standard', hint: 'Plan, plan review, build, verify and two review rounds.' },
  { id: 'deep', label: 'Deep', hint: 'More reviewers, more rounds and longer limits. Slower and costlier.' },
];
export const AUTONOMIES: readonly { id: FactoryAutonomy; label: string; hint: string }[] = [
  { id: 'ask_every_gate', label: 'Ask at every gate', hint: 'Waits for you after planning and at each decision.' },
  { id: 'ask_before_ship', label: 'Ask before shipping', hint: 'Works through, and asks only about blockers and the pull request.' },
  { id: 'hands_off', label: 'Hands-off until a PR is ready', hint: 'The lead answers its own questions. A pull request still waits for you.' },
];
