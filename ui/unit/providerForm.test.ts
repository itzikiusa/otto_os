import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  formToProvider,
  joinArgs,
  providerToForm,
  splitArgs,
} from '../src/modules/settings/providerForm.ts';

// Settings → Agents → Providers: Edit… then Save provider must write back the
// entry it opened. A whitespace join/split split any arg with a space into
// several argv elements and dropped keys the sheet doesn't show.

test('Edit → Save round-trips every field, including args with spaces and quotes', () => {
  const def = {
    cmd: 'opencode',
    args: ['--session', '{sid}', '--system', 'be terse', "it's", ''],
    resume_args: ['--resume', '{sid}'],
    update_command: 'npm i -g opencode',
    model_args: ['--model', '{model}'],
  };
  const form = providerToForm(def);
  assert.equal(form.args, `--session {sid} --system 'be terse' 'it'\\''s' ''`);
  assert.equal(form.resumeArgs, '--resume {sid}');
  assert.equal(form.updateCmd, 'npm i -g opencode');
  assert.equal(form.modelArgs, '--model {model}');
  assert.deepEqual(formToProvider(form, def), def);
});

test('unset optional fields stay unset; clearing a field removes its key', () => {
  const bare = { cmd: 'kilo', args: [] };
  assert.deepEqual(formToProvider(providerToForm(bare), bare), bare);

  const full = { cmd: 'grok', args: ['-x'], resume_args: ['-r'], update_command: 'up', model_args: ['-m', '{model}'] };
  const cleared = { ...providerToForm(full), resumeArgs: '  ', updateCmd: '', modelArgs: '' };
  assert.deepEqual(formToProvider(cleared, full), { cmd: 'grok', args: ['-x'] });
});

test('keys the sheet does not edit survive a save', () => {
  const prev = { cmd: 'x', args: [], extra: { keep: true } } as unknown as Parameters<typeof formToProvider>[1];
  const out = formToProvider({ cmd: ' y ', args: '', resumeArgs: '', updateCmd: '', modelArgs: '' }, prev);
  assert.deepEqual(out, { cmd: 'y', args: [], extra: { keep: true } });
});

test('typed quotes group words and never reach the CLI literally', () => {
  assert.deepEqual(splitArgs(`--system "be terse" -p 'a b'  c\\ d`), ['--system', 'be terse', '-p', 'a b', 'c d']);
  assert.deepEqual(splitArgs(`"say \\"hi\\""`), ['say "hi"']);
  assert.deepEqual(splitArgs(`'' ""`), ['', '']);
  assert.deepEqual(splitArgs('   '), []);
  assert.equal(joinArgs(null), '');
  for (const list of [['a b', `q'q`, 'back\\slash', '"dq"', '{cwd}'], ['']]) {
    assert.deepEqual(splitArgs(joinArgs(list)), list);
  }
});

test('provider preview expands templates within their own argument boundaries', async () => {
  const { previewProvider } = await import('../src/modules/settings/providerForm.ts');
  const f = { cmd: '/My Apps/tool', args: '--cwd {cwd} --system "keep short"', resumeArgs: '--resume {sid}', modelArgs: '--pick={model}', updateCmd: '' };
  const result = previewProvider(f, 'tool', '/My Work', 'model one');
  assert.deepEqual(result.launch, ['/My Apps/tool', '--cwd', '/My Work', '--system', 'keep short', '--pick=model one']);
  assert.deepEqual(result.resume, ['/My Apps/tool', '--resume', '00000000-0000-4000-8000-000000000001', '--pick=model one']);
  const codex = previewProvider({ ...f, cmd: 'codex', args: '--project={cwd}', resumeArgs: '', modelArgs: '' }, 'codex', 'a $& b', 'dev one');
  assert.deepEqual(codex.launch, ['codex', '--project=a $& b', '--model', 'dev one']);
  assert.deepEqual(codex.resume?.slice(0, 3), ['codex', 'resume', '--project=a $& b']);
  for (const cmd of ['claudeoffice', 'grok-office']) {
    const office = previewProvider({ ...f, cmd, args: '', resumeArgs: '', modelArgs: '' }, 'office', '/repo', '');
    assert.deepEqual(office.launch, [cmd, '--session-id', '00000000-0000-4000-8000-000000000001']);
    assert.deepEqual(office.resume, [cmd, '--resume', '00000000-0000-4000-8000-000000000001']);
  }
});

test('a saved family Otto no longer has opens as Auto-detect and is gone after a save', () => {
  const def = { cmd: 'office-cli', args: [], model_family: 'gemini' };
  const form = providerToForm(def);
  assert.equal(form.modelFamily, '');
  assert.deepEqual(formToProvider(form, def), { cmd: 'office-cli', args: [] });
  assert.equal(providerToForm({ ...def, model_family: 'agy' }).modelFamily, 'agy');
});

test('editing an override preserves an explicit empty resume command instead of enabling inferred flags', async () => {
  const { previewProvider } = await import('../src/modules/settings/providerForm.ts');
  const def = { cmd: 'codex', args: [], resume_args: [] };
  const form = providerToForm(def);
  assert.deepEqual(formToProvider(form, def), def);
  assert.deepEqual(previewProvider(form, 'work', '/tmp', '', def).resume, ['codex']);
});

test('resume preview prepends only missing inline arguments like the provider registry', async () => {
  const { previewProvider } = await import('../src/modules/settings/providerForm.ts');
  const form = providerToForm({ cmd: 'tool --verbose --profile work', resume_args: ['--profile', 'work', '--resume'] });
  assert.deepEqual(previewProvider(form, 'work', '/tmp', '').resume, ['tool', '--verbose', '--profile', 'work', '--resume']);
});
