// The questions a send can come back with: a stored secret going to a new host,
// and a change on a production cluster. Both answer 409 with nothing sent; a
// person's yes repeats the send with the matching confirmation.

import { newHostConfirmHost } from '../../api/client';
import { routeQuestion, type RouteQuestion } from '../../api/k8sRoute';
import { confirmProd } from '../../confirmProd';

/** The confirmations a repeated send carries. */
export interface SendConfirms {
  confirm_new_host?: true;
  confirm_target?: string;
}

/** Ask for the target's name before a change reaches a production cluster.
 *  Resolves the name as typed, or null. */
export async function confirmClusterChange(q: RouteQuestion): Promise<string | null> {
  const ok = await confirmProd({
    env: 'prod', verb: 'Send', danger: true, typed: q.name,
    title: 'Send to a production cluster?',
    where: `${q.cluster} · ${q.target}`,
    what: q.what,
  });
  return ok ? q.name : null;
}

/** Send, putting each question to the person at most once. Null: they declined,
 *  or the send no longer matters (`current`) by the time they answered. */
export async function sendConfirmed<T>(
  post: (confirms: SendConfirms) => Promise<T>,
  askNewHost: (host: string) => Promise<boolean>,
  current: () => boolean,
): Promise<T | null> {
  const confirms: SendConfirms = {};
  for (;;) {
    try {
      return await post(confirms);
    } catch (e) {
      const host = confirms.confirm_new_host ? null : newHostConfirmHost(e);
      const question = confirms.confirm_target ? null : routeQuestion(String((e as { message?: unknown } | null)?.message ?? ''));
      if ((host === null && !question) || !current()) throw e;
      if (host !== null) {
        if (!(await askNewHost(host))) return null;
        confirms.confirm_new_host = true;
      } else if (question) {
        const name = await confirmClusterChange(question);
        if (name === null) return null;
        confirms.confirm_target = name;
      }
      if (!current()) return null;
    }
  }
}
