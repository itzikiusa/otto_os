// "Attach to process…" and the Memory / Disassembly views (0.8 should #2, #11):
// what each debugger attaches to, the port a running debuggee already listens
// on, the launch sent to the daemon, and the hex dump / disassembly rows.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { attachKindFor, attachLaunch, filterProcesses, portFromCommand } from '../src/modules/ide/debug/ideAttach.ts';
import { addressOfResult, disasmRows, hexRows, literalAddress, sameAddress } from '../src/modules/ide/debug/ideMemoryModel.ts';

test('the active file picks the debugger; Python, JVM and Node attach by port only', () => {
  assert.deepEqual(attachKindFor('python').modes, ['port']);
  assert.equal(attachKindFor('kotlin').language, 'java');
  assert.deepEqual(attachKindFor('java').modes, ['port']);
  assert.deepEqual(attachKindFor('typescript').modes, ['port']);
  assert.deepEqual(attachKindFor('go').modes, ['process', 'port']);
  assert.equal(attachKindFor('rust').language, 'cpp');
  assert.deepEqual(attachKindFor('rust').modes, ['process', 'core']);
});

test('a running debuggee\'s port is read from its command line', () => {
  assert.equal(portFromCommand('jvm', 'java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005 -jar app.jar'), 5005);
  assert.equal(portFromCommand('jvm', 'java -Xrunjdwp:transport=dt_socket,address=127.0.0.1:8000,server=y Main'), 8000);
  assert.equal(portFromCommand('python', '/venv/bin/python -m debugpy --listen 127.0.0.1:5678 app.py'), 5678);
  assert.equal(portFromCommand('go', 'dlv exec --headless --listen=:2345 ./app'), 2345);
  assert.equal(portFromCommand('node', 'node --inspect=0.0.0.0:9230 server.js'), 9230);
  assert.equal(portFromCommand('node', 'node --inspect server.js'), 9229);
  assert.equal(portFromCommand('jvm', 'java -jar app.jar'), null);
  assert.equal(portFromCommand('python', 'python app.py --listen 80'), null);
});

test('the launch names exactly one of PID, port or core file', () => {
  const base = { pid: null, port: '', coreFile: '', executable: '', cwd: '/ws' };
  assert.equal(attachLaunch('process', base), 'Pick a process');
  assert.deepEqual(attachLaunch('process', { ...base, pid: 4242 }), { program: '', cwd: '/ws', attach_pid: 4242 });
  assert.equal(attachLaunch('port', { ...base, port: '70000' }), 'Enter a port from 1 to 65535');
  assert.deepEqual(attachLaunch('port', { ...base, port: ' 5005 ' }), { program: '', cwd: '/ws', attach_port: 5005 });
  assert.equal(attachLaunch('core', base), 'Enter the core file path');
  assert.deepEqual(attachLaunch('core', { ...base, coreFile: '/c/core', executable: '/c/app' }), { program: '/c/app', cwd: '/ws', core_file: '/c/core' });
});

test('processes filter by PID, name or command line', () => {
  const list = [{ pid: 10, name: 'java', command: 'java -jar a.jar' }, { pid: 11, name: 'node', command: 'node api.js' }];
  assert.deepEqual(filterProcesses(list, '11').map((p) => p.pid), [11]);
  assert.deepEqual(filterProcesses(list, 'a.jar').map((p) => p.pid), [10]);
  assert.equal(filterProcesses(list, ' ').length, 2);
});

test('an address is typed, or comes from an expression (lldb-dap answers &buf with the address)', () => {
  assert.equal(literalAddress('0x16FDFD5D8'), '0x16fdfd5d8');
  assert.equal(literalAddress('4096'), '0x1000');
  assert.equal(literalAddress('&buf'), null);
  assert.equal(addressOfResult({ result: '{1, 2}', memory_reference: '0x16FDFD5D8' }), '0x16FDFD5D8');
  assert.equal(addressOfResult({ result: '0x000000016fdfd5d8' }), '0x000000016fdfd5d8');
  assert.equal(addressOfResult({ result: '7' }), null);
});

test('a hex dump row is 16 bytes with ASCII; unreadable bytes show as ??', () => {
  // 0x44 0x33 0x22 0x11 'A' 'B' 0x00 (the lldb-dap answer for int buf[] = {0x11223344, …})
  const rows = hexRows('0xFFFFFFFFFFF0', btoa('\x44\x33\x22\x11AB\x00'), 2, 4);
  assert.deepEqual(rows.map((r) => r.address), ['0xfffffffffff0', '0xfffffffffff4', '0xfffffffffff8']);
  assert.deepEqual(rows[0].hex, ['44', '33', '22', '11']);
  assert.equal(rows[1].ascii, 'AB..');
  assert.deepEqual(rows[1].hex, ['41', '42', '00', '??']);
  assert.deepEqual(rows[2].hex, ['??']);
});

test('disassembly gets a file:line marker where the source line changes', () => {
  const rows = disasmRows([
    { address: '0x10', instruction: 'ldr w8, [sp]', path: '/p/main.cpp', line: 6 },
    { address: '0x14', instruction: 'add w8, w8, #1' },
    { address: '0x18', instruction: 'str w8, [sp]', line: 7 },
  ]);
  assert.deepEqual(rows.map((r) => (r.kind === 'source' ? r.label : r.ins.address)), ['main.cpp:6', '0x10', '0x14', 'main.cpp:7', '0x18']);
  assert.ok(sameAddress('0x10000057C', '0x10000057c'));
  assert.ok(!sameAddress('0x10', null));
});
