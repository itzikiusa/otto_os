// Test-only endpoints for a paired PTY + structured send. The global shim
// invokes this file only inside the named checkout of the throwaway HOME.
// No real tool is executed. Persist marker comparisons, never raw input,
// launch arguments or the environment.
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, sep } from 'node:path';
import { createInterface } from 'node:readline';

const [provider, root, ...args] = process.argv.slice(2);
const checkout = process.cwd();
if (checkout !== join(realpathSync('/var/tmp'), basename(dirname(root)) + '-home', 'provider-input', provider)) {
  throw new Error('Fixture requires the isolated input checkout');
}
const fixture = JSON.parse(readFileSync(join(checkout, 'case.json'), 'utf8'));
function option(name) {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : args.find(arg => arg.startsWith(name + '='))?.slice(name.length + 1);
}

// Follow only the named injection files inside the test daemon context root.
function readBundle(file) {
  if (!file) return '';
  const path = realpathSync(file);
  if (!path.startsWith(realpathSync(root) + sep) || !['opencode.json', 'CONTEXT.md'].includes(basename(path))) return '';
  return readFileSync(path, 'utf8');
}
const developer = option('developer_instructions') ?? '';
let system = developer + readBundle(
  option('--append-system-prompt-file') ?? option('--rules') ?? option('--append-system-prompt')
  ?? developer.match(/\x60([^\x60]+\/CONTEXT\.md)\x60/)?.[1],
);
if (provider === 'opencode' && process.env.OPENCODE_CONFIG) {
  const config = JSON.parse(readBundle(process.env.OPENCODE_CONFIG));
  for (const file of config.instructions ?? []) system += readBundle(file);
}

let model = option('--model') ?? option('-m');
let effort = option('--thinking') ?? option('--effort') ?? option('model_reasoning_effort')?.replaceAll('"', '');
let mode = provider === 'muse' ? 'onRequest' : 'default';
let codexPolicy = false;
function supervised() {
  if (args.some(arg => ['--dangerously-skip-permissions', '--yolo', '--always-approve', '--auto'].includes(arg))) return false;
  switch (provider) {
    case 'claude': return option('--permission-mode') === 'default' && option('--permission-prompt-tool') === 'stdio';
    case 'codex': return codexPolicy;
    case 'pi': return option('--tools') === 'read,grep,find,ls';
    case 'grok': return option('--permission-mode') === 'default';
    case 'gemini': return option('--approval-mode') === 'default';
    case 'agy': return mode === 'default';
    case 'muse': return mode === 'promptUnmatched';
    case 'opencode': {
      const permission = JSON.parse(process.env.OPENCODE_CONFIG_CONTENT ?? '{}').permission;
      return permission?.['*'] === 'ask' && permission?.edit !== 'allow';
    }
    default: return false;
  }
}
let recorded = false;
function record(kind, text) {
  if (recorded) return;
  recorded = true;
  const rules = text.startsWith('<otto_instructions>') && text.includes('</otto_instructions>\n\n');
  const message = rules ? text.split('</otto_instructions>\n\n').slice(1).join('</otto_instructions>\n\n') : text;
  const receipt = kind === 'structured' && fixture.plain ? 'plain' : kind;
  writeFileSync(join(checkout, receipt + '.json'), JSON.stringify({
    exactText: message === fixture.prompt,
    rules,
    context: system.includes(fixture.marker),
    model: model === fixture.model,
    effort: effort === fixture.effort,
    ...(kind === 'structured' ? { supervised: supervised() } : {}),
  }), { mode: 0o600, flag: 'wx' });
}

// Echo the pasted bytes before Enter, as the real PTY submission path
// verifies the echo before submitting even a multiline prompt.
if (process.stdin.isTTY) {
  process.stdin.setRawMode(true);
  process.stdin.setEncoding('utf8');
  process.stdout.write('Ready for fixture input\r\n');
  let pending = '';
  process.stdin.on('data', data => {
    pending += data;
    process.stdout.write(data);
    const match = pending.match(/\x1b\[200~([\s\S]*?)\x1b\[201~[\r\n]/);
    if (match) {
      record('terminal', match[1]);
      process.stdout.write('Accepted\r\n');
    }
  });
} else {
  const emit = value => process.stdout.write(JSON.stringify(value) + '\n');
  const sessionId = 'fixture-thread';
  const text = blocks => blocks.find(block => block.type === 'text')?.text ?? '';
  for await (const line of createInterface({ input: process.stdin })) {
    if (!line) continue;
    const cmd = JSON.parse(line);
    const p = cmd.params ?? {};
    if (provider === 'claude') {
      if (cmd.type === 'control_request') {
        model = cmd.request.model ?? model;
        effort = cmd.request.settings?.effortLevel ?? effort;
        emit({ type: 'control_response', response: { subtype: 'success', request_id: cmd.request_id, response: {} } });
      } else if (cmd.type === 'user') {
        const content = cmd.message.content;
        record('structured', typeof content === 'string' ? content : text(content));
        emit({ type: 'result', subtype: 'success', is_error: false, result: 'Accepted' });
      }
    } else if (provider === 'pi') {
      if (cmd.type === 'set_thinking_level' && cmd.level === 'minimal') {
        emit({ id: cmd.id, type: 'response', command: cmd.type, success: false, error: 'Fixture refused minimal thinking' });
        continue;
      }
      if (cmd.type === 'set_thinking_level') effort = cmd.level;
      const data = cmd.type === 'get_state' ? { sessionId, thinkingLevel: effort } : {};
      emit({ id: cmd.id, type: 'response', command: cmd.type, success: true, data });
      if (cmd.type === 'prompt') {
        record('structured', cmd.message);
        emit({ type: 'agent_start' });
        emit({ type: 'agent_end', messages: [], willRetry: false });
        emit({ type: 'agent_settled', aborted: false });
      }
    } else if (provider === 'codex') {
      if (cmd.id == null) continue;
      const reply = result => emit({ id: cmd.id, result });
      if (cmd.method === 'thread/start') {
        model = p.model ?? model;
        reply({ thread: { id: sessionId }, model });
      } else if (cmd.method === 'turn/start') {
        model = p.model ?? model;
        effort = p.effort;
        codexPolicy = p.approvalPolicy === 'untrusted' && p.approvalsReviewer === 'user'
          && ['readOnly', 'externalSandbox'].includes(p.sandboxPolicy?.type);
        record('structured', text(p.input));
        const turn = { id: 'fixture-turn', status: 'completed' };
        reply({ turn });
        emit({ method: 'turn/completed', params: { threadId: sessionId, turn } });
      } else reply({ data: [] });
    } else {
      if (cmd.id == null) continue;
      const reply = result => emit({ jsonrpc: '2.0', id: cmd.id, result });
      if (cmd.method === 'initialize') reply({ protocolVersion: 1, agentCapabilities: {} });
      else if (cmd.method === 'session/new') {
        system += p._meta?.antigravity?.systemPrompt?.append ?? '';
        const modes = provider === 'muse' ?
          { currentModeId: mode, availableModes: ['onRequest', 'promptUnmatched'].map(id => ({ id, name: id })) } : undefined;
        reply({ sessionId, modes, configOptions: [{
          id: 'thought_level', category: 'thought_level', type: 'select', currentValue: 'medium',
          options: [{ value: 'medium' }, { value: 'high' }],
        }] });
      } else if (cmd.method === 'session/prompt') {
        record('structured', text(p.prompt));
        reply({ stopReason: 'end_turn' });
      } else {
        if (cmd.method === 'session/set_model') model = p.modelId;
        if (cmd.method === 'session/set_mode') mode = p.modeId;
        if (cmd.method === 'session/set_config_option') {
          if (p.configId === 'model') model = p.value;
          if (p.configId === 'thought_level') effort = p.value;
        }
        reply({});
      }
    }
  }
}
