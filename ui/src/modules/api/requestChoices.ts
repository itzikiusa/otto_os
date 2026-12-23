import type { ApiRequestKind } from '../../lib/stores/apiClient.svelte';

export const AUTH_SHORT: Record<string, string> = { none: '', bearer: 'Bearer', basic: 'Basic', api_key: 'API key', oauth2: 'OAuth', jwt: 'JWT', preset: 'Preset' };
export const REQUEST_KINDS: { id: ApiRequestKind; label: string; title: string }[] = [
  { id: 'http', label: 'HTTP', title: 'A normal HTTP request (REST, GraphQL)' },
  { id: 'sse', label: 'SSE', title: 'Server-sent events: keep the connection open and stream events' },
  { id: 'websocket', label: 'WebSocket', title: 'A two-way WebSocket connection' },
  { id: 'grpc', label: 'gRPC', title: 'Call a gRPC method (unary or server-streaming)' },
  { id: 'message', label: 'Message', title: 'Deliver a message to Kafka, SQS, RabbitMQ or ActiveMQ' },
];
