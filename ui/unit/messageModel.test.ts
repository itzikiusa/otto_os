// Messages of the API client: the settings' shape and address, what stops a
// send, the daemon's questions, a broker's answer, and the connection form.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  blankMessage, blankTarget, destinationText, isBlankMessage, isMessageMethod, messageColumns, sanitizeMessage, splitMessageUrl, withoutHeaderSecrets,
} from '../src/lib/api/messageShape.ts';
import {
  answerTitle, changedOptions, deliveryFacts, isFifo, messageAnswer, messageProblem, messageResponse, messageVars, productionQuestion, runQuestion, tookText, withConnection,
} from '../src/lib/api/messageModel.ts';
import { connectionBody, connectionDraft, connectionProblem } from '../src/modules/api/message/connectionModel.ts';
import { splitUrl } from '../src/lib/api/apiVars.ts';
import type { MessageConnection, MessageSettings, SendMessageResp } from '../src/lib/api/types';

const ID = '01HZX3T9Q4M7R2V8K5N6P0W1YB';
const kafka = (over: Partial<MessageSettings> = {}): MessageSettings =>
  ({ ...blankMessage('kafka'), target: { kind: 'kafka', cluster_id: ID, topic: 'orders' }, ...over });
const sqs = (queue_url: string, over: Partial<MessageSettings> = {}): MessageSettings =>
  ({ ...blankMessage('sqs'), target: { kind: 'sqs', account_id: ID, region: '', queue_url }, ...over });

test('the saved address names the connection and the destination', () => {
  assert.deepEqual(messageColumns(kafka()), { method: 'KAFKA', url: `kafka://${ID}/orders`, body_mode: 'raw' });
  assert.equal(messageColumns(blankMessage()).url, '');
  assert.deepEqual(splitMessageUrl(`rabbitmq://${ID}/shop / order.new`), { connection: ID, destination: 'shop / order.new' });
  assert.equal(splitMessageUrl('https://api.example.com/kafka://x/y'), null);
  assert.deepEqual(splitUrl('kafka://live/orders'), { host: 'live', path: 'orders' });
  assert.ok(isMessageMethod('RABBITMQ') && !isMessageMethod('GET') && !isMessageMethod('toString'));
});

test('a destination reads the way the daemon writes it', () => {
  const rabbit = (exchange: string, routing_key: string) => destinationText({ kind: 'rabbitmq', connection_id: ID, exchange, routing_key });
  assert.equal(rabbit('', 'invoices'), 'invoices');
  assert.equal(rabbit('shop', 'order.new'), 'shop / order.new');
  assert.equal(rabbit('shop', ''), 'exchange shop');
  assert.equal(destinationText({ kind: 'activemq', connection_id: ID, destination_kind: 'topic', destination: 'news' }), 'topic news');
  assert.equal(destinationText({ kind: 'sqs', account_id: ID, region: '', queue_url: 'https://sqs.eu-west-1.amazonaws.com/1/jobs.fifo' }), 'jobs.fifo');
});

test('settings from anywhere become whole ones, in one order', () => {
  const read = sanitizeMessage({ target: { kind: 'activemq', connection_id: ID, destination: 'q', destination_kind: 'odd' }, count: 0, headers: [{ key: 'a', value: 'b' }, 7], persistent: false });
  assert.deepEqual(read.target, { kind: 'activemq', connection_id: ID, destination_kind: 'queue', destination: 'q' });
  assert.equal(read.count, 1);
  assert.equal(read.persistent, false);
  assert.equal(read.mandatory, true);
  assert.deepEqual(read.headers, [{ key: 'a', value: 'b', enabled: true }]);
  assert.ok(isBlankMessage(sanitizeMessage(null)));
  assert.ok(isBlankMessage(blankMessage('sqs')) && !isBlankMessage(kafka()));
  const { count, ...rest } = kafka();
  assert.equal(JSON.stringify(sanitizeMessage({ count, ...rest })), JSON.stringify(sanitizeMessage(kafka())));
});

test('credentials in headers stay out of storage and exports', () => {
  const rows = (value: string) => kafka({ headers: [{ key: 'Authorization', value, enabled: true }, { key: 'trace', value: '1', enabled: true }] });
  assert.deepEqual(withoutHeaderSecrets(rows('Bearer abc')).headers, [{ key: 'Authorization', value: '', enabled: false }, { key: 'trace', value: '1', enabled: true }]);
  assert.equal(withoutHeaderSecrets(rows('{{token}}')).headers[0].value, '{{token}}');
  // A masked history entry takes the saved message's own value back.
  assert.deepEqual(withoutHeaderSecrets(rows('***'), rows('Bearer abc')).headers[0], { key: 'Authorization', value: 'Bearer abc', enabled: true });
  assert.equal(withoutHeaderSecrets(rows('Bearer new'), rows('Bearer abc')).headers[0].enabled, false);
});

test('what is missing is said before anything is sent', () => {
  assert.equal(messageProblem(kafka(), '{"a":1}'), null);
  assert.match(messageProblem(blankMessage(), '')!, /Choose the Kafka connection/);
  assert.match(messageProblem(kafka({ target: blankTarget('kafka', ID) }), '')!, /topic/);
  assert.match(messageProblem(kafka({ count: 101 }), '')!, /1 to 100/);
  assert.match(messageProblem(kafka(), '{"a":')!, /valid JSON/);
  assert.equal(messageProblem(kafka(), '{"a": {{id}}}'), null);
  assert.equal(messageProblem(kafka({ body_format: 'text' }), '{"a":'), null);
  assert.match(messageProblem(sqs('https://q/jobs'), ' ')!, /empty message/);
  assert.match(messageProblem(sqs('https://q/jobs.fifo'), 'x', )!, /group ID/);
  assert.equal(messageProblem(sqs('https://q/jobs.fifo', { group_id: 'g', body_format: 'text' }), 'x'), null);
  assert.equal(isFifo(sqs('{{queue}}')), null);
});

test('only the variables this broker is sent are listed', () => {
  const m = kafka({ key: 'order-{{$index}}', group_id: '{{unused}}', headers: [{ key: 'a', value: '{{a}}', enabled: true }, { key: 'b', value: '{{b}}', enabled: false }] });
  const vars = messageVars(m, ['a', 'c'], { c: '1' }, null);
  assert.deepEqual(vars.map((v) => [v.name, v.kind]), [['$index', 'dynamic'], ['a', 'missing'], ['c', 'session']]);
  assert.match(vars[1].detail, /can’t be sent/);
});

test('another connection keeps a topic, but a queue belongs to its account', () => {
  assert.deepEqual(withConnection(kafka(), { id: 'other', name: 'Live' }).target, { kind: 'kafka', cluster_id: 'other', topic: 'orders' });
  assert.deepEqual(withConnection(sqs('https://q/jobs'), { id: 'other', name: 'Live', region: 'eu-west-1' }).target, { kind: 'sqs', account_id: 'other', region: 'eu-west-1', queue_url: '' });
  assert.equal(changedOptions(kafka({ priority: 3 })), 0);
  assert.equal(changedOptions({ ...blankMessage('rabbitmq'), mandatory: false, ttl_ms: 5 }), 2);
});

test('the daemon’s questions are read whole, and nothing else is one', () => {
  assert.deepEqual(productionQuestion("needs_confirm=production: 3 messages to 'shop / it's new' on the production RabbitMQ connection 'Live'; re-send with confirm:true"),
    { copies: '3 messages', destination: "shop / it's new", readOnly: false, broker: 'RabbitMQ', connection: 'Live' });
  assert.equal(productionQuestion("needs_confirm=production: 1 message to 'a' on the read-only Kafka connection 'c'; re-send with confirm:true")?.readOnly, true);
  assert.equal(productionQuestion('needs_confirm=new_host: something'), null);
  assert.deepEqual(runQuestion(`needs_confirm=message: this automation delivers messages to 'Live' (Kafka, ${ID}), 'Mail' (ActiveMQ, x2); re-send with their ids in confirm_messages`),
    [{ id: ID, label: 'Kafka connection “Live”' }, { id: 'x2', label: 'ActiveMQ connection “Mail”' }]);
  assert.deepEqual(runQuestion("'Live' (Kafka, 1)"), []);
});

const answer = (over: Partial<SendMessageResp>): SendMessageResp => ({
  ok: true, kind: 'kafka', connection_id: ID, connection: 'Live', environment: 'prod', destination: 'orders', count: 1, confirmed: 1,
  deliveries: [{ index: 1, outcome: 'confirmed', partition: 0, offset: 0, duration_ms: 4 }], duration_ms: 5, ...over,
});

test('an unknown outcome is never called a failure', () => {
  assert.deepEqual(answerTitle(answer({})), { text: 'Kafka confirmed 1 message', tone: 'ok' });
  const unknown = answerTitle(answer({ ok: false, count: 3, confirmed: 1, deliveries: [{ index: 1, outcome: 'confirmed', duration_ms: 1 }, { index: 2, outcome: 'unknown', duration_ms: 9 }] }));
  assert.equal(unknown.tone, 'warn');
  assert.match(unknown.text, /isn’t known whether copy 2 of 3 arrived/);
  assert.match(answerTitle(answer({ ok: false, confirmed: 0, deliveries: [{ index: 1, outcome: 'returned', duration_ms: 1 }] })).text, /returned the message/);
  assert.equal(deliveryFacts(answer({}).deliveries[0]), 'Partition 0 · Offset 0');
});

test('an answer survives being stored as a response', () => {
  const resp = messageResponse(answer({ ok: false }));
  assert.equal(resp.status, 502);
  assert.deepEqual(messageAnswer(resp), answer({ ok: false }));
  assert.equal(messageAnswer({ body: '{"kind":"kafka"' }), null);
  assert.equal(messageAnswer({ body: '[]' }), null);
});

test('a stored password is kept unless a new one is typed', () => {
  const settings = { workspace_id: 'w', hosts: 'mq', port: 5672, vhost: '/', username: 'u', has_password: true, tls: false, ca_pem: null, client_cert_pem: null, has_client_key: false, ssh_connection_id: null, k8s_route: null };
  const saved: MessageConnection = { kind: 'rabbitmq', id: ID, name: 'Mail', environment: 'staging', read_only: false, summary: '', settings };
  const draft = connectionDraft('rabbitmq', saved);
  assert.equal(draft.port, '');
  assert.ok(!('password' in connectionBody(draft)));
  assert.equal(connectionBody({ ...draft, password: '' }).password, '');
  assert.equal(connectionBody(draft).port, null);
  assert.equal(connectionProblem(draft), null);
  const fresh = connectionDraft('activemq', null);
  assert.match(connectionProblem(fresh)!, /name/);
  assert.match(connectionProblem({ ...fresh, name: 'x' })!, /host/);
  assert.match(connectionProblem({ ...fresh, name: 'x', hosts: 'h', port: '70000' })!, /65535/);
  assert.equal(connectionBody({ ...fresh, name: 'x', hosts: 'h' }).flavour, 'classic');
});

test('a very short copy has a time in milliseconds', () => {
  assert.deepEqual([0, 1, 9, 1500].map(tookText), ['<1 ms', '1 ms', '9 ms', '1.5 s']);
});
