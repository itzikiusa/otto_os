// The choices of a work item in words, shared by the New work item page, the
// item's Setup and the workspace settings.
import type { FactoryAutonomy, FactoryDepth, FactoryKind } from '../../../lib/api/types';
import { formatCount } from '../../../lib/metric-format.ts';
import { DEPTH_FILL, durationWords } from '../flowFields.ts';

export const KINDS: readonly { id: FactoryKind; label: string }[] = [
  { id: 'feature', label: 'Feature' },
  { id: 'bug', label: 'Bug' },
  { id: 'performance', label: 'Performance' },
  { id: 'chore', label: 'Chore' },
];
/** A depth's time and tokens, where the flow and the workspace set none. */
const upTo = (d: FactoryDepth): string => `Stops at ${durationWords(DEPTH_FILL[d].run_budget_secs)} or ${formatCount(DEPTH_FILL[d].run_budget_tokens)} new tokens, unless the flow or the workspace sets its own.`;
export const DEPTHS: readonly { id: FactoryDepth; label: string; hint: string }[] = [
  { id: 'quick', label: 'Quick', hint: `For small, clear changes. One agent at a time, one reviewer and no rounds of review fixes; never more than the flow has. ${upTo('quick')}` },
  { id: 'standard', label: 'Standard', hint: `The flow as it is. ${upTo('standard')}` },
  { id: 'deep', label: 'Deep', hint: `For risky or wide changes. At least four agents and three rounds of review fixes; a flow that asks for more keeps it. Slower and costlier. ${upTo('deep')}` },
];
export const AUTONOMIES: readonly { id: FactoryAutonomy; label: string; hint: string }[] = [
  { id: 'ask_every_gate', label: 'Ask at every gate', hint: 'Waits for you after planning and at each decision.' },
  { id: 'ask_before_ship', label: 'Ask before shipping', hint: 'Works through, and asks only about blockers and the pull request.' },
  { id: 'hands_off', label: 'Hands-off until a PR is ready', hint: 'The lead answers its own questions. A pull request still waits for you.' },
];
