// Where a routine's report goes, by the engine's own rule
// (otto-assistant personal_agents_engine.rs): the routine's own `delivery`
// wins, else the agent's. A Slack-as-you routine stores `{type:'none'}` and
// names its channel in the instruction (personal_agent_routines.rs
// SLACK_AS_ME_MARK). Every run/resume confirm of a routine reads it here.
import { confirmOutward, destWho, savedDestWhere, type DeliveryDestination } from '../../lib/confirmOutward';
import type { PersonalAgentSchedule } from '../../lib/api/types';

const AS_ME = '[Deliver: post the result to Slack as the user in ';

/** A schedule as listed (its stored `delivery` override rides along). */
export type RoutineLike = Pick<PersonalAgentSchedule, 'directive'> & { enabled?: boolean; delivery?: DeliveryDestination };

/** Where and to whom the routine posts outside its chat; null = chat only. */
export function routineDest(s: RoutineLike, agentDelivery: DeliveryDestination): { where: string; who: string } | null {
  const i = s.directive.indexOf(AS_ME);
  if (i >= 0) {
    const channel = s.directive.slice(i + AS_ME.length).split(' with the slack_post_message tool')[0].trim();
    return { where: `the Slack channel ${channel}, posted as you`, who: 'Everyone in that Slack channel — it reads as written by you.' };
  }
  const dest = s.delivery && typeof s.delivery === 'object' ? s.delivery : agentDelivery;
  const where = savedDestWhere(dest);
  return where ? { where, who: destWho(dest) } : null;
}

/** "Run now" of one routine: confirms its own destination (none → true). */
export function confirmRoutineRun(name: string, s: RoutineLike, agentDelivery: DeliveryDestination): Promise<boolean> {
  const d = routineDest(s, agentDelivery);
  if (!d) return Promise.resolve(true);
  return confirmOutward({
    verb: 'Run and deliver',
    title: 'Run and deliver now?',
    where: d.where,
    what: `The report of “${name}”, produced by a run that starts now.`,
    who: d.who,
  });
}

/** Resuming restarts unattended posts: name every outward destination of the
 *  enabled routines that will run again (none → true). */
export function confirmResume(name: string, routines: readonly RoutineLike[], agentDelivery: DeliveryDestination, verb: 'Resume' | 'Add routine' = 'Resume'): Promise<boolean> {
  const dests = routines.filter((s) => s.enabled !== false).map((s) => routineDest(s, agentDelivery)).filter((d) => d !== null);
  if (dests.length === 0) return Promise.resolve(true);
  return confirmOutward({
    verb,
    title: verb === 'Resume' ? `Resume ${name}?` : `Add a routine for ${name}?`,
    where: [...new Set(dests.map((d) => d.where))].join('; '),
    what: 'Each routine’s report, on its schedule, with no one watching.',
    who: [...new Set(dests.map((d) => d.who))].join(' '),
  });
}
