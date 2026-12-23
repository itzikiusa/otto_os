// What a message request is made of: the brokers, what a new message starts
// with, and how its settings become the method and address that lists, tabs and
// history show. What only the editor needs is in ./messageModel.ts, which
// loads with it. Pure, so `unit/messageModel.test.ts` can exercise both.

import { MASK, sensitiveKey } from './apiSecretShapes.ts';
import type { ApiBodyMode, BrokerKind, Id, MessageField, MessageSettings, MessageTarget } from './types';

export const BROKER_LABEL: Record<BrokerKind, string> = {
  kafka: 'Kafka', sqs: 'SQS', rabbitmq: 'RabbitMQ', activemq: 'ActiveMQ',
};
export const BROKERS = Object.keys(BROKER_LABEL) as BrokerKind[];

export const isBroker = (v: unknown): v is BrokerKind => typeof v === 'string' && Object.hasOwn(BROKER_LABEL, v);
/** A message's saved method is its broker in capitals. */
export const isMessageMethod = (method: string): boolean => isBroker(method.toLowerCase());

export function blankTarget(kind: BrokerKind, id: Id = '', region = ''): MessageTarget {
  switch (kind) {
    case 'kafka': return { kind, cluster_id: id, topic: '' };
    case 'sqs': return { kind, account_id: id, region, queue_url: '' };
    case 'rabbitmq': return { kind, connection_id: id, exchange: '', routing_key: '' };
    case 'activemq': return { kind, connection_id: id, destination_kind: 'queue', destination: '' };
  }
}

export function blankMessage(kind: BrokerKind = 'kafka'): MessageSettings {
  return {
    target: blankTarget(kind), body_format: 'json', headers: [], count: 1, key: '', partition: '', group_id: '', dedup_id: '',
    delay_seconds: null, persistent: true, mandatory: true, priority: null, ttl_ms: null, correlation_id: '', reply_to: '',
    message_type: '', content_type: '', message_id: '', jms_type: 'text',
  };
}

export function connectionId(t: MessageTarget): Id {
  return t.kind === 'kafka' ? t.cluster_id : t.kind === 'sqs' ? t.account_id : t.connection_id;
}

/** Mirrors `MessageTarget::destination` in otto-messaging. */
export function destinationText(t: MessageTarget): string {
  switch (t.kind) {
    case 'kafka': return t.topic;
    case 'sqs': return t.queue_url.split('/').at(-1) ?? '';
    case 'rabbitmq':
      if (!t.exchange) return t.routing_key;
      return t.routing_key ? `${t.exchange} / ${t.routing_key}` : `exchange ${t.exchange}`;
    case 'activemq': return t.destination && t.destination_kind === 'topic' ? `topic ${t.destination}` : t.destination;
  }
}

/** The columns of the saved request that follow from the settings. */
export function messageColumns(m: MessageSettings): { method: string; url: string; body_mode: ApiBodyMode } {
  const { kind } = m.target;
  const id = connectionId(m.target), to = destinationText(m.target);
  return { method: kind.toUpperCase(), url: id || to ? `${kind}://${id}/${to}` : '', body_mode: 'raw' };
}

/** A message's address in its two parts, or null for the URL of a request. */
export function splitMessageUrl(url: string): { connection: string; destination: string } | null {
  const m = /^(?:kafka|sqs|rabbitmq|activemq):\/\/([^/]*)\/(.*)$/s.exec(url);
  return m ? { connection: m[1], destination: m[2] } : null;
}

const text = (v: unknown): string => (typeof v === 'string' ? v : '');
const count = (v: unknown): number | null => (typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : null);

/** Settings from an import, an older version or this device's storage, always in
 *  one order of members: the dirty check compares their text. */
export function sanitizeMessage(raw: unknown): MessageSettings {
  const o = (typeof raw === 'object' && raw !== null ? raw : {}) as Record<string, unknown>;
  const t = (typeof o.target === 'object' && o.target !== null ? o.target : {}) as Record<string, unknown>;
  const kind = isBroker(t.kind) ? t.kind : 'kafka';
  const target = Object.fromEntries(Object.entries(blankTarget(kind)).map(([k, v]) => [k, text(t[k]) || v])) as MessageTarget;
  if (target.kind === 'activemq' && target.destination_kind !== 'topic') target.destination_kind = 'queue';
  const headers = (Array.isArray(o.headers) ? o.headers : [])
    .filter((h): h is MessageField => typeof h?.key === 'string' && typeof h?.value === 'string')
    .map((h) => ({ key: h.key, value: h.value, enabled: h.enabled !== false, ...(typeof h.type === 'string' ? { type: h.type } : {}) }));
  return {
    target,
    headers,
    body_format: o.body_format === 'text' || o.body_format === 'base64' ? o.body_format : 'json',
    count: count(o.count) || 1,
    key: text(o.key), partition: text(o.partition), group_id: text(o.group_id), dedup_id: text(o.dedup_id),
    delay_seconds: count(o.delay_seconds), priority: count(o.priority), ttl_ms: count(o.ttl_ms),
    persistent: o.persistent !== false, mandatory: o.mandatory !== false,
    correlation_id: text(o.correlation_id), reply_to: text(o.reply_to), message_type: text(o.message_type),
    content_type: text(o.content_type), message_id: text(o.message_id),
    jms_type: o.jms_type === 'bytes' ? 'bytes' : 'text',
    ...(text(o.connection_name) ? { connection_name: text(o.connection_name) } : {}),
  };
}

export const isBlankMessage = (m: MessageSettings): boolean =>
  JSON.stringify(sanitizeMessage(m)) === JSON.stringify(sanitizeMessage(blankMessage(m.target.kind)));

/** `m` without the credentials typed into its headers, for this device's
 *  storage, an export or a replay of a masked history entry. The saved message's
 *  own value stays; any other becomes blank and is switched off, so nothing is
 *  sent without it unnoticed. */
export function withoutHeaderSecrets(m: MessageSettings, saved?: MessageSettings | null): MessageSettings {
  return {
    ...m,
    headers: m.headers.map((h) => {
      const secret = h.value === MASK || (sensitiveKey(h.key) && h.value !== '' && !h.value.includes('{{'));
      if (!secret) return h;
      const kept = saved?.headers.find((s) => s.key.toLowerCase() === h.key.toLowerCase() && s.value !== MASK);
      if (kept && (h.value === MASK || h.value === kept.value)) return { ...h, value: kept.value };
      return { ...h, value: '', enabled: false };
    }),
  };
}
