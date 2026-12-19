// Pi uses JSON RPC (pi --mode rpc). Mirror the small handshake and turn
// lifecycle used in otto-agent-protocol/tests/runtime.rs. Never call a CLI.
import { createInterface } from 'node:readline';
import { randomUUID } from 'node:crypto';

const args = process.argv.slice(2);
const value = (name) => args.includes(name) ? args[args.indexOf(name) + 1] : null;
const sessionId = value('--session') ?? randomUUID();
const model = value('--model') ?? 'fixture/pi-test';
const emit = (value) => process.stdout.write(JSON.stringify(value) + '\n');
const settle = (aborted) => {
  emit({ type: 'agent_end', messages: [{ role: 'assistant', stopReason: aborted ? 'aborted' : 'stop' }], willRetry: false });
  emit({ type: 'agent_settled', aborted });
};
const lines = createInterface({ input: process.stdin });
let thinking = 'default';
for await (const line of lines) {
  if (!line.trim()) continue;
  const cmd = JSON.parse(line);
  const respond = (data) => emit({ type: 'response', id: cmd.id, command: cmd.type, success: true, data });
  if (cmd.type === 'get_state') {
    respond({ sessionId, model: { provider: model.split('/')[0], id: model.split('/').at(-1) } });
  } else if (cmd.type === 'set_thinking_level') {
    thinking = cmd.level;
    respond();
  } else if (cmd.type === 'prompt' || cmd.type === 'steer') {
    respond({ disposition: 'started' });
    if (cmd.type === 'prompt') emit({ type: 'agent_start' });
    if (cmd.message === 'hang') continue;
    emit({ type: 'message_start' });
    const delta = 'Pi reply (' + thinking + ') ' + cmd.message;
    emit({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', delta } });
    emit({ type: 'message_end', message: { role: 'assistant', stopReason: 'stop' } });
    settle(false);
  } else if (cmd.type === 'abort') {
    respond();
    settle(true);
  } else {
    emit({ type: 'response', id: cmd.id, command: cmd.type, success: false, error: 'Unsupported fixture command' });
  }
}
