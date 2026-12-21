import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as reportQualityGovernance from '../src/modules/ide/security/reportQualityGovernance.ts';
import { componentFunctions } from './componentFunctions.ts';

const modulePath = new URL('../src/lib/downloadBlob.ts', import.meta.url);
const linkPath = new URL('../src/lib/downloadLink.ts', import.meta.url);
const max = 256 * 1024;
interface Request {
  kind: 'choose' | 'chunk' | 'abort';
  name?: string;
  offset?: number;
  data?: string;
  ticket?: string;
  size?: number;
}

function desktop(options: { cancel?: boolean; fail?: boolean; abort?: AbortController } = {}) {
  const requests: Request[] = [];
  const errors: string[] = [];
  const revoked: string[] = [];
  const source = new Blob(['preview']);
  let received = 0;
  let size = 0;
  const api = loadSource(modulePath, {
    '#desktop/core': {
      async invoke(cmd: string, { request }: { request: Request }) {
        assert.equal(cmd, 'save_export');
        requests.push(structuredClone(request));
        if (request.kind === 'choose') {
          size = request.size!;
          return options.cancel ? null : 'opaque-ticket';
        }
        assert.equal(request.ticket, 'opaque-ticket');
        if (request.kind === 'abort') return;
        if (options.fail) throw new Error('Could not write the file');
        assert.equal(request.offset, received);
        const bytes = Buffer.from(request.data!, 'base64');
        assert.ok(bytes.length <= max);
        received += bytes.length;
        options.abort?.abort();
        return received === size;
      },
    },
    './toastError': { toastError: (title: string) => errors.push(title) },
  }, {
    window: { __OTTO_DESKTOP__: {} },
    btoa, Blob,
    fetch: async (url: string) => { assert.equal(url, 'blob:preview'); return new Response(source); },
    URL: { revokeObjectURL: (url: string) => revoked.push(url) },
    setTimeout: (fn: () => void) => fn(),
  }, { relative: true });
  return { api, requests, errors, revoked };
}

test('Rune exports arbitrary bytes in acknowledged bounded chunks', async () => {
  const { api, requests, errors } = desktop();
  const bytes = Uint8Array.from({ length: max * 2 + 71 }, (_, index) => index % 256);
  const blob = new Blob([bytes]);
  blob.arrayBuffer = async () => { throw new Error('Tried to read the entire export'); };
  assert.equal(await api.downloadBlob(blob, 'test.bin'), true);
  assert.deepEqual(errors, []);
  assert.deepEqual(requests[0], { kind: 'choose', name: 'test.bin', size: bytes.length });
  assert.deepEqual(requests.slice(1).map(r => r.offset), [0, max, max * 2]);
  assert.deepEqual(Buffer.concat(requests.slice(1).map(r => Buffer.from(r.data!, 'base64'))), Buffer.from(bytes));
});

test('zero-byte exports obtain confirmation and send one empty chunk', async () => {
  const { api, requests } = desktop();
  assert.equal(await api.downloadBlob(new Blob(), 'empty.txt'), true);
  assert.deepEqual(requests[1], { kind: 'chunk', ticket: 'opaque-ticket', offset: 0, data: '' });
});

test('canceling a sheet reads no chunks, emits no errors and frees a temporary URL', async () => {
  const { api, requests, revoked, errors } = desktop({ cancel: true });
  assert.equal(await api.downloadBlobUrl('blob:preview', 'test.bin'), false);
  assert.deepEqual(requests, [{ kind: 'choose', size: 7, name: 'test.bin' }]);
  assert.deepEqual(revoked, ['blob:preview']);
  assert.deepEqual(errors, []);
});

test('write errors and a canceled transfer both release the ticket, only errors toast', async () => {
  for (const fail of [false, true]) {
    const abort = new AbortController();
    const { api, requests, errors } = desktop({ fail, abort });
    assert.equal(await api.downloadBlob(new Blob([new Uint8Array(max + 1)]), 'f', abort.signal), false);
    assert.deepEqual(requests.map(r => r.kind), ['choose', 'chunk', 'abort']);
    assert.equal(errors.length, fail ? 1 : 0);
  }
});

test('desktop preview links keep their URL, and no external URL is passed to the exporter', async () => {
  const { api, requests, revoked, errors } = desktop();
  let prevented = false;
  const link = loadSource(linkPath, { './downloadBlob': api });
  await link.downloadLink({
    currentTarget: { href: 'blob:preview', download: 'sample.pdf' },
    preventDefault() { prevented = true; },
  });
  assert.equal(prevented, true);
  assert.deepEqual(requests.map(r => r.kind), ['choose', 'chunk']);
  assert.deepEqual(revoked, []);
  assert.equal(await api.downloadBlobUrl('https://example.invalid/', 'remote.pdf'), false);
  assert.equal(requests.length, 2);
  assert.equal(errors.length, 1);
});

test('ordinary browsers still click synchronously and defer temporary URL cleanup', async () => {
  const events: string[] = [];
  const a = { href: '', download: '', click() { events.push(this.download); }, remove() { events.push('removed'); } };
  const api = loadSource(modulePath, { './toastError': {} }, {
    window: {}, document: { createElement: () => a, body: { appendChild() {} } },
    URL: { createObjectURL: () => 'blob:file', revokeObjectURL: (url: string) => events.push(url) },
    setTimeout: (fn: () => void, ms: number) => { assert.equal(ms, 1000); fn(); },
  });
  const link = loadSource(linkPath, { './downloadBlob': api });
  await link.downloadLink({ preventDefault() { assert.fail('An ordinary browser link was intercepted'); } });
  const result = api.downloadBlob(new Blob(['content']), 'file.txt');
  assert.deepEqual(events, ['file.txt', 'removed', 'blob:file']);
  assert.equal(await result, true);
});

test('text, JSON and CSV all return the result of the same Save request', async () => {
  for (const saved of [false, true]) {
    const writes: Blob[] = [];
    const exports = loadSource(new URL('../src/lib/components/exporters.ts', import.meta.url), {
      '../clipboard': {},
      '../downloadBlob': { downloadBlob: async (blob: Blob) => { writes.push(blob); return saved; } },
    }, { Blob, document: {} });
    assert.equal(await exports.downloadText('sample', 'a.txt'), saved);
    assert.equal(await exports.downloadJson({ key: 'value' }, 'b.json'), saved);
    assert.equal(await exports.exportCsv([{ title: 'one,two' }], 'c.csv'), saved);
    assert.deepEqual(writes.map(blob => blob.type), ['text/plain', 'application/json', 'text/csv']);
    assert.equal(await writes[2].text(), 'title\n"one,two"');
  }
});

test('settings backups acknowledge only completed transfers', async () => {
  for (const saved of [false, true]) {
    const success: string[] = [];
    const file = { excluded_keys: [], manifest: { workspace_count: 1 } };
    const c = componentFunctions(new URL('../src/modules/settings/BackupRestore.svelte', import.meta.url),
      ['exportSettings', 'downloadBackup'], {
        api: { get: async () => file }, toasts: { success: (s: string) => success.push(s) },
        dateSlug: () => '2026-01-01', plural: String, downloadJson: async () => saved,
        lastExport: {}, exporting: false, backingUp: false,
      });
    await c.exportSettings();
    await c.downloadBackup();
    assert.equal(c.lastExport, saved ? file : null);
    assert.deepEqual(success, saved ? ['Settings exported', 'Settings backup downloaded'] : []);
    assert.equal(c.exporting || c.backingUp, false);
  }
});

test('comparison notes stay dirty when canceled or edited during Save', async () => {
  for (const change of ['canceled', 'edited', 'different document', 'other notes', 'saved']) {
    const pending = deferred<boolean>();
    const c = componentFunctions(new URL('../src/modules/ide/security/SecurityCompare.svelte', import.meta.url),
      ['saveNotes'], {
        Blob, pair: {}, report: { details: {} }, notes: new Map(), editVersion: 1, dirty: true,
        exportNotes: () => ({}), downloadJson: () => pending.promise, noteError: '',
      });
    const saving = c.saveNotes();
    assert.equal(c.dirty, true);
    if (change === 'edited') c.editVersion++;
    if (change === 'different document') c.pair = {};
    if (change === 'other notes') c.notes = new Map();
    pending.resolve(change !== 'canceled');
    await saving;
    assert.equal(c.dirty, change !== 'saved', change);
  }
});

test('a dismissed report save shows neither a success nor a completeness warning', async () => {
  const path = new URL('../src/modules/ide/security/securityReportExport.ts', import.meta.url);
  const outcomes = loadSource(new URL('./sarifCompleteness.ts', path), {});
  for (const saved of [false, true]) {
    const messages: string[] = [];
    const { reportExports } = loadSource(path, {
      '../../../lib/api/client': {
        api: { get: async () => ({}) },
        rawRequest: async () => ({ text: async () => 'report' }),
      },
      '../../../lib/downloadBlob': { downloadBlob: async () => saved },
      './savedReviewCounts': { savedReviewCounts: () => ({ total: 0 }) },
      './sarifCompleteness.ts': outcomes,
      './reportQualityGovernance.ts': reportQualityGovernance,
    }, { Blob });
    const exports = reportExports({
      dismiss() {}, success: (name: string) => messages.push(name), warn: (name: string) => messages.push(name),
    });
    for (const format of ['markdown', 'json', 'status', 'sarif']) await exports.download(format, '/example', 'sample');
    assert.deepEqual(messages, saved ? [
      'Exported Markdown report', 'Exported JSON report', 'Exported review counts', 'Exported SARIF for an incomplete scan',
    ] : []);
  }
});
