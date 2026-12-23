import type { ApiAuth } from '../../lib/api/types';
import type { ApiRequestKind } from '../../lib/stores/apiClient.svelte';

export const AUTH_TYPES: { id: ApiAuth['type']; label: string; help: string }[] = [
  { id: 'none', label: 'No auth', help: 'Nothing is added. You can still set an Authorization header yourself.' },
  { id: 'bearer', label: 'Bearer token', help: 'Adds “Authorization: Bearer <token>”. Common for API tokens and JWTs.' },
  { id: 'basic', label: 'Basic auth', help: 'Adds “Authorization: Basic …” from a username and password.' },
  { id: 'api_key', label: 'API key', help: 'Sends a key/value pair as a header or a query parameter.' },
  { id: 'oauth2', label: 'OAuth 2.0', help: 'Gets an access token from a token endpoint (or your browser) and sends it as a bearer token.' },
];
export const AUTH_SHORT: Record<string, string> = { none: '', bearer: 'Bearer', basic: 'Basic', api_key: 'API key', oauth2: 'OAuth' };
export const REQUEST_KINDS: { id: ApiRequestKind; label: string; title: string }[] = [
  { id: 'http', label: 'HTTP', title: 'A normal HTTP request (REST, GraphQL)' },
  { id: 'sse', label: 'SSE', title: 'Server-sent events: keep the connection open and stream events' },
  { id: 'websocket', label: 'WebSocket', title: 'A two-way WebSocket connection' },
  { id: 'grpc', label: 'gRPC', title: 'Call a gRPC method (unary or server-streaming)' },
  { id: 'message', label: 'Message', title: 'Deliver a message to Kafka, SQS, RabbitMQ or ActiveMQ' },
];
