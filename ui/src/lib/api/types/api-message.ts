// Messages of the API client: mirrors crates/otto-messaging/src/types.rs
// (docs/contracts/api.md § Messages).
import type { K8sRoute } from './api-client';
import type { Id } from './core';

export type BrokerKind = 'kafka' | 'sqs' | 'rabbitmq' | 'activemq';
export type MessageEnvironment = 'dev' | 'staging' | 'prod';

/** Where a message goes. The connection is an id, never a {{variable}}. */
export type MessageTarget =
  | { kind: 'kafka'; cluster_id: Id; topic: string }
  | { kind: 'sqs'; account_id: Id; region: string; queue_url: string }
  /** An empty exchange: the routing key names a queue. */
  | { kind: 'rabbitmq'; connection_id: Id; exchange: string; routing_key: string }
  | { kind: 'activemq'; connection_id: Id; destination_kind: 'queue' | 'topic'; destination: string };

export type MessageBodyFormat = 'json' | 'text' | 'base64';

export interface MessageField {
  key: string;
  value: string;
  enabled: boolean;
  /** SQS: String (default), Number or Binary. */
  type?: string;
}

/** Everything of a message but its body (`extras.message`). */
export interface MessageSettings {
  target: MessageTarget;
  body_format: MessageBodyFormat;
  headers: MessageField[];
  /** Copies; `{{$index}}` counts them from 1. */
  count: number;
  key: string;
  /** Empty: Kafka picks it from the key. */
  partition: string;
  group_id: string;
  dedup_id: string;
  delay_seconds: number | null;
  persistent: boolean;
  mandatory: boolean;
  priority: number | null;
  ttl_ms: number | null;
  correlation_id: string;
  reply_to: string;
  message_type: string;
  content_type: string;
  message_id: string;
  jms_type: 'text' | 'bytes';
  /** The connection's name when it was picked; only shown when the id is unknown here. */
  connection_name?: string;
}

export interface SendMessageReq {
  message: MessageSettings;
  body: string;
  environment_id?: Id | null;
  vars?: Record<string, unknown>;
  request_id?: Id | null;
  name?: string | null;
  confirm?: boolean;
  confirm_new_host?: boolean;
  confirm_target?: string;
}

export type MessageOutcome = 'confirmed' | 'returned' | 'rejected' | 'unknown' | 'not_sent';

export interface MessageDelivery {
  index: number;
  outcome: MessageOutcome;
  detail?: string;
  partition?: number;
  offset?: number;
  message_id?: string;
  confirm?: number;
  receipt?: string;
  duration_ms: number;
}

export interface SendMessageResp {
  /** The broker confirmed every copy. */
  ok: boolean;
  kind: BrokerKind;
  connection_id: Id;
  connection: string;
  environment: MessageEnvironment;
  destination: string;
  count: number;
  confirmed: number;
  /** The copies attempted; sending stops at the first that is not confirmed. */
  deliveries: MessageDelivery[];
  problem?: string;
  duration_ms: number;
  history_id?: Id;
}

export interface MessageConnectionSettings {
  workspace_id: Id;
  flavour?: 'classic' | 'artemis';
  hosts: string;
  port: number;
  vhost: string;
  username: string;
  has_password: boolean;
  tls: boolean;
  ca_pem: string | null;
  client_cert_pem: string | null;
  has_client_key: boolean;
  ssh_connection_id: Id | null;
  k8s_route: K8sRoute | null;
}

export interface MessageConnection {
  kind: BrokerKind;
  id: Id;
  name: string;
  environment: MessageEnvironment;
  read_only: boolean;
  summary: string;
  region?: string;
  /** RabbitMQ and ActiveMQ; the others are edited on their own pages. */
  settings?: MessageConnectionSettings;
}

export interface MessageConnections {
  connections: MessageConnection[];
  problems: { kind: BrokerKind; message: string }[];
}

export interface UpsertMessageConnectionReq {
  kind: BrokerKind;
  flavour?: 'classic' | 'artemis' | null;
  name: string;
  environment: MessageEnvironment;
  hosts: string;
  port?: number | null;
  vhost: string;
  username: string;
  /** Absent keeps the stored one, empty clears it. */
  password?: string;
  tls: boolean;
  ca_pem?: string | null;
  client_cert_pem?: string | null;
  client_key?: string;
  ssh_connection_id?: Id | null;
  k8s_route?: K8sRoute | null;
}

export interface TestMessageConnectionReq {
  kind: BrokerKind;
  id?: Id;
  draft?: UpsertMessageConnectionReq;
  confirm_target?: string;
}

export interface TestMessageConnectionResp {
  ok: boolean;
  message: string;
  latency_ms: number;
}

export interface MessageDestination {
  value: string;
  label: string;
  fifo?: boolean;
}

export interface MessageDestinations {
  /** False: this broker has no list; the name is typed. */
  listed: boolean;
  destinations: MessageDestination[];
}
