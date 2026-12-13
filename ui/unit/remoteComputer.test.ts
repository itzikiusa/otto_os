import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseRemote, remoteSuggestion, remoteLabels, savedRemotes, tailnetMacs } from '../src/modules/settings/remoteComputer.ts';
import { availableSections, filterSections } from '../src/modules/settings/sections.ts';

const here = 'https://desk.example';

test('a remote address is the canonical HTTPS origin, with an optional explicit port', () => {
  for (const [input, origin] of [
    [' https://Studio.Tailnet.ts.net:443/ ', 'https://studio.tailnet.ts.net'],
    ['https://studio.local:7701', 'https://studio.local:7701'],
    ['https://192.168.10.7:5173/', 'https://192.168.10.7:5173'],
    ['https://[fd00::4]:7000/', 'https://[fd00::4]:7000'],
  ]) {
    assert.equal(parseRemote(input, here).origin, origin);
  }
});

test('a login target cannot be a credential, pairing code, guest URL, alternate scheme or local origin', () => {
  for (const input of [
    '', 'studio', 'http://studio.local', 'javascript:alert(1)', 'file:///example', '//foo',
    'https://', 'https:///host', 'https://host:0', 'https://host:65536', 'https://host:',
    'https://alice:pass@studio', 'https://@host', 'https://a\\@b', 'https://host?token=123',
    'https://host/#/s/1/abc', 'https://host/#/pair/123', 'https://host/a/../', 'https://host#',
    'https://host\n.evil', 'https://%73tudio', 'https://good.\u202Eevil', 'https://*.example',
    'https://127.0.0.2', 'https://127.1', 'https://0x7f000001', 'https://0.0.0.0',
    'https://[::1]', 'https://[::]', 'https://[::ffff:127.0.0.1]', 'https://LOCALHOST.',
    'https://tauri.localhost', 'https://desk.example:443/',
  ]) {
    const result = parseRemote(input, here);
    assert.equal(result.origin, null, input);
    assert.ok(result.error, input);
  }
});

test('saved addresses are validated again, deduplicated, and never include the current computer', () => {
  assert.deepEqual(savedRemotes('{', here), []);
  assert.deepEqual(savedRemotes('{"key":"bad"}', here), []);
  assert.deepEqual(savedRemotes(null, here), []);
  const saved = JSON.stringify([null, 1, here, 'https://lab.example:443', 'https://lab.example', 'file:///bad', 'https://second.example']);
  assert.deepEqual(savedRemotes(saved, here), ['https://lab.example', 'https://second.example']);
});

test('remote computers are discoverable without access to network administration', () => {
  const sections = availableSections({ isRoot: false, can: () => false });
  assert.equal(filterSections(sections, 'remote otto')[0]?.id, 'remote-computers');
  assert.equal(filterSections(sections, 'remote computers')[0]?.scope, 'device');
});

test('tailnet suggestions contain only other online Macs in the current MagicDNS domain', () => {
  const mac = { name: 'desk', dns_name: 'desk.tail42.ts.net', online: true, os: 'macOS', ips: [] };
  const devices = [
    mac, mac, { ...mac, dns_name: 'home.tail42.ts.net' }, { ...mac, dns_name: 'lab.tail42.ts.net', os: 'Darwin' },
    { ...mac, dns_name: 'offline.tail42.ts.net', online: false }, { ...mac, dns_name: 'other.tail43.ts.net' },
    { ...mac, dns_name: 'phone.tail42.ts.net', os: 'iOS' }, { ...mac, dns_name: null },
    { ...mac, dns_name: 'bad@evil.tail42.ts.net' }, { ...mac, dns_name: 'bad.tail42.ts.net/other' },
  ];
  assert.deepEqual(tailnetMacs({ self_name: 'home.tail42.ts.net', devices }, 'https://lab.tail42.ts.net'), ['https://desk.tail42.ts.net']);
  assert.deepEqual(tailnetMacs({ self_name: null, devices }, here), []);
});

test('only plain HTTPS paths offer a correction and labels stay scoped to saved origins', () => {
  assert.equal(remoteSuggestion('https://work.example/settings/appearance', here), 'https://work.example');
  for (const path of ['https://a@work.example/settings', 'https://localhost/path', 'https://work.example/../',
    'https://work.example/#/pair/private', 'https://work.example/?token=abc', here + '/settings']) {
    assert.equal(remoteSuggestion(path, here), null);
  }
  const saved = ['https://work.example'];
  assert.deepEqual(remoteLabels('{"https://work.example":" Studio ","https://gone.example":"Gone"}', saved), { [saved[0]]: 'Studio' });
  assert.deepEqual(remoteLabels('{', saved), {});
});
