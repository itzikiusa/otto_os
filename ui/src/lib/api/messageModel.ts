// What the message editor and its result need beyond ./messageShape.ts: the
// checks before a send, the variables a message uses, the daemon's questions,
// and a broker's answer in words. Pure; loaded with the editor.

import { resolveVarForSend, varNames, type VarEnv, type VarResolution } from './apiVars.ts';
import { BROKER_LABEL, blankTarget, connectionId, destinationText } from './messageShape.ts';
import { formatSeconds } from '../metric-format.ts';
import { plural } from '../plural.ts';
import { safeJsonParseResult } from '../safeJson.ts';
import type { ApiResponse, BrokerKind, Id, MessageConnection, MessageDelivery, MessageOutcome, MessageSettings, SendMessageResp } from './types';

export const MAX_COPIES = 100;

/** What each broker calls the name/value pairs of a message. */
export const FIELDS: Record<BrokerKind, { tab: string; one: string; hint: string }> = {
  kafka: { tab: 'Headers', one: 'Header', hint: 'Sent as Kafka record headers. A name may repeat.' },
  sqs: { tab: 'Attributes', one: 'Attribute', hint: 'Sent as SQS message attributes, 10 at most.' },
  rabbitmq: { tab: 'Headers', one: 'Header', hint: 'Sent in the headers property of the AMQP message.' },
  activemq: { tab: 'Properties', one: 'Property', hint: 'JMS consumers read these as string properties, and selectors can use them.' },
};

/** The settings aimed at another connection of the same broker. A queue or
 *  topic keeps its name; an SQS queue belongs to its account. */
export function withConnection(m: MessageSettings, c: Pick<MessageConnection, 'id' | 'name' | 'region'>): MessageSettings {
  const t = m.target;
  const target = t.kind === 'kafka' ? { ...t, cluster_id: c.id }
    : t.kind === 'sqs' ? (t.account_id === c.id ? t : blankTarget('sqs', c.id, c.region ?? ''))
    : { ...t, connection_id: c.id };
  return { ...m, target, connection_name: c.name };
}

/** Whether an SQS queue is FIFO; null when a variable decides. */
export function isFifo(m: MessageSettings): boolean | null {
  if (m.target.kind !== 'sqs') return false;
  return m.target.queue_url.includes('{{') ? null : m.target.queue_url.trim().endsWith('.fifo');
}

/** Why this can't be sent as it is, in a sentence; null when nothing is known
 *  to be wrong. The daemon checks again, with the variables filled in. */
export function messageProblem(m: MessageSettings, body: string): string | null {
  const { target: t } = m;
  if (!connectionId(t)) return `Choose the ${BROKER_LABEL[t.kind]} connection first.`;
  if (!destinationText(t).trim()) {
    return t.kind === 'kafka' ? 'Choose a topic first.' : t.kind === 'rabbitmq' ? 'Name a queue, or an exchange.' : 'Choose a queue first.';
  }
  if (!Number.isInteger(m.count) || m.count < 1 || m.count > MAX_COPIES) return `Send from 1 to ${MAX_COPIES} copies.`;
  if (t.kind === 'sqs') {
    if (!body.trim()) return 'SQS doesn’t accept an empty message. Write a body.';
    if (isFifo(m) && !m.group_id.trim()) return 'This is a FIFO queue: give the message a group ID.';
  }
  if (m.body_format === 'json' && body.trim() && !body.includes('{{') && !safeJsonParseResult(body).ok) {
    return 'The body isn’t valid JSON. Fix it, or send it as text.';
  }
  return null;
}

/** The texts this broker is sent, besides the body: what was typed for another
 *  broker is kept in the settings but goes nowhere. */
function sentTexts(m: MessageSettings): string[] {
  const { target: t } = m;
  const properties = [m.correlation_id, m.reply_to, m.message_type];
  const own = {
    kafka: [m.key, m.partition],
    sqs: [m.group_id, m.dedup_id],
    rabbitmq: [...properties, m.content_type, m.message_id],
    activemq: properties,
  }[t.kind];
  return [...Object.values(t), ...own, ...m.headers.filter((h) => h.enabled).flatMap((h) => [h.key, h.value])];
}

/** The variables a message uses. `{{$index}}` is the number of the copy; a
 *  message with a variable that has no value isn't sent. */
export function messageVars(m: MessageSettings, bodyNames: string[], runtime: Record<string, string>, env: VarEnv | null): VarResolution[] {
  const names = varNames(...sentTexts(m));
  return [...new Set([...names, ...bodyNames])].map((name) => {
    if (name === '$index') return { name, kind: 'dynamic', detail: 'The number of the copy, from 1' };
    const v = resolveVarForSend(name, runtime, env);
    if (v.kind !== 'missing') return v;
    return { ...v, detail: `${env ? `Not set in “${env.name}”` : 'No environment is selected'}, so the message can’t be sent yet` };
  });
}

/** Options that differ from a new message's, for the tab's count. */
export function changedOptions(m: MessageSettings): number {
  const { kind } = m.target;
  if (kind !== 'rabbitmq' && kind !== 'activemq') return 0;
  const texts = [m.correlation_id, m.reply_to, m.message_type, ...(kind === 'rabbitmq' ? [m.content_type, m.message_id] : [])];
  return texts.filter(Boolean).length + [m.priority, m.ttl_ms].filter((n) => n !== null).length
    + (m.persistent ? 0 : 1) + (kind === 'rabbitmq' && !m.mandatory ? 1 : 0);
}

export interface ProductionQuestion { copies: string; destination: string; readOnly: boolean; broker: string; connection: string }

/** The daemon's `409 needs_confirm=production`. */
export function productionQuestion(message: string): ProductionQuestion | null {
  const m = /needs_confirm=production: (\d+ messages?) to '(.*)' on the (production|read-only) (\S+) connection '(.*)'; re-send/s.exec(message);
  return m && { copies: m[1], destination: m[2], readOnly: m[3] === 'read-only', broker: m[4], connection: m[5] };
}

/** The connections in `409 needs_confirm=message`, the question before an
 *  automation that delivers messages runs. */
export function runQuestion(message: string): { id: Id; label: string }[] {
  if (!message.includes('needs_confirm=message')) return [];
  return [...message.matchAll(/'(.*?)' \((Kafka|SQS|RabbitMQ|ActiveMQ), ([^\s,)]+)\)/g)].map((m) => ({ id: m[3], label: `${m[2]} connection “${m[1]}”` }));
}

/** The answer as the tab's response, the way history stores it. */
export function messageResponse(r: SendMessageResp): ApiResponse {
  const body = JSON.stringify(r, null, 2);
  return {
    status: r.ok ? 200 : 502, status_text: r.ok ? 'Confirmed' : 'Not confirmed', headers: [], body, body_base64: '', body_id: null,
    truncated: false, too_large: false, duration_ms: r.duration_ms, size_bytes: body.length, content_type: 'application/json', trace: [],
  };
}

/** The answer back from a response; null when only a part of it was stored. */
export function messageAnswer(resp: Pick<ApiResponse, 'body'>): SendMessageResp | null {
  const parsed = safeJsonParseResult<SendMessageResp>(resp.body);
  return parsed.ok && isBrokerAnswer(parsed.value) ? parsed.value : null;
}
const isBrokerAnswer = (v: SendMessageResp | null): v is SendMessageResp => !!v && Array.isArray(v.deliveries) && v.kind in BROKER_LABEL;

export type OutcomeTone = 'ok' | 'warn' | 'bad';
export const OUTCOME: Record<MessageOutcome, { label: string; tone: OutcomeTone }> = {
  confirmed: { label: 'Confirmed', tone: 'ok' },
  returned: { label: 'Returned', tone: 'bad' },
  rejected: { label: 'Refused', tone: 'bad' },
  unknown: { label: 'Unknown', tone: 'warn' },
  not_sent: { label: 'Not sent', tone: 'bad' },
};

/** One line on the whole send. An unknown outcome is never called a failure:
 *  the message may have arrived. */
export function answerTitle(r: SendMessageResp): { text: string; tone: OutcomeTone } {
  const broker = BROKER_LABEL[r.kind];
  if (r.ok) return { text: `${broker} confirmed ${plural(r.confirmed, 'message')}`, tone: 'ok' };
  const last = r.deliveries.at(-1)?.outcome ?? 'not_sent';
  const what = r.count === 1 ? 'the message' : `copy ${r.confirmed + 1} of ${r.count}`;
  const text = {
    confirmed: `${r.confirmed} of ${r.count} confirmed`,
    returned: `${broker} returned ${what}: no queue takes it`,
    rejected: `${broker} refused ${what}`,
    unknown: `It isn’t known whether ${what} arrived`,
    not_sent: r.count === 1 ? 'The message wasn’t sent' : `Stopped before ${what}`,
  }[last];
  return { text, tone: last === 'confirmed' ? 'warn' : OUTCOME[last].tone };
}

/** What the broker said about one copy. */
export function deliveryFacts(d: MessageDelivery): string {
  return [
    d.partition === undefined ? '' : `Partition ${d.partition}`,
    d.offset === undefined ? '' : `Offset ${d.offset}`,
    d.message_id ? `Message ID ${d.message_id}` : '',
    d.confirm === undefined ? '' : `Confirm ${d.confirm}`,
    d.receipt ? `Receipt ${d.receipt}` : '',
    d.detail ?? '',
  ].filter(Boolean).join(' · ');
}

/** How long a copy took. Whole milliseconds are measured: a quicker one counts as none. */
export const tookText = (ms: number): string => (ms < 1 ? '<1 ms' : formatSeconds(ms / 1000));
