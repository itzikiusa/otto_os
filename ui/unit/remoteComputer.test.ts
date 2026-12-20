import { test } from 'node:test';
import assert from 'node:assert/strict';
import { tailnetDirect, tailnetIPv4, isTailscaleServe, parseRemote, remoteComputerKey, remoteDisplayName, remoteSuggestion, remoteLabels, savedComputers, remoteFingerprint, serializeComputers, tailnetMacs } from '../src/lib/remoteComputer.ts';
import { availableSections, filterSections } from '../src/modules/settings/sections.ts';

const here = 'https://desk.example';

test('computer labels keep the exact address and port readable in a mixed-direction confirmation', () => {
  assert.equal(remoteDisplayName(here), here);
  assert.equal(remoteDisplayName(here, ' \u2069 '), here);
  assert.equal(remoteDisplayName(here + ':7701', 'משרד\u2069'), '\u2068משרד\u2069 (\u2066https://desk.example:7701\u2069)');
});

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
  assert.deepEqual(savedComputers('{', here), []);
  assert.deepEqual(savedComputers('{"key":"bad"}', here), []);
  assert.deepEqual(savedComputers(null, here), []);
  const saved = JSON.stringify([null, 1, here, 'https://lab.example:443', 'https://lab.example', 'file:///bad', 'https://second.example']);
  assert.deepEqual(savedComputers(saved, here).map(item => item.origin), ['https://lab.example', 'https://second.example']);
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

test('only a complete SHA-256 fingerprint can be saved', () => {
  const hex = 'aB'.repeat(32);
  assert.equal(remoteFingerprint(' ' + hex + '\n'), hex.toLowerCase());
  assert.equal(remoteFingerprint(Array(32).fill('AB').join(':')), hex.toLowerCase());
  for (const invalid of [null, {}, 1, '', hex.slice(1), ':' + hex, hex + ':', hex + 'ab', hex.replace('aB', 'ZZ'), hex + '\n' + hex]) {
    assert.equal(remoteFingerprint(invalid), null);
  }
});

test('pinned addresses keep their identity across legacy bookmarks, duplicates and malformed storage', () => {
  const fingerprint = '01'.repeat(32);
  const origin = 'https://lab.example:7701';
  const second = 'https://lab.example:7702';
  const saved = savedComputers(JSON.stringify([
    origin, { origin, fingerprint }, { origin, fingerprint: 'ab'.repeat(32) }, origin,
    second, { origin: 'https://other.example', fingerprint: 'bad' },
    { origin: 'https://other.example:443', fingerprint }, { origin: here, fingerprint },
  ]), here);
  assert.deepEqual(saved, [{ origin, fingerprint }, { origin: second, fingerprint: null }]);
  assert.deepEqual(JSON.parse(serializeComputers(saved)), [{ origin, fingerprint }, second]);
  assert.deepEqual(savedComputers(serializeComputers(saved), here), saved);
  assert.equal(serializeComputers(saved.slice(1)).includes(fingerprint), false);
});

test('desktop pane and settings share the existing per-account computer list', () => {
  assert.equal(remoteComputerKey(here, 'me'), 'otto.remoteComputers:https://desk.example:me');
  assert.notEqual(remoteComputerKey(here, 'me'), remoteComputerKey(here, 'another'));
  assert.notEqual(remoteComputerKey(here, 'me'), remoteComputerKey('https://lab.example', 'me'));
});

test('paired sign-in uses canonical v4 profile IDs only and keeps legacy formats', () => {
  const pair = { origin: 'https://lab.example', fingerprint: 'ab'.repeat(32) };
  const profile = '35a12731-c7b5-48e5-819f-47cab67b2eee';
  const bookmark = 'https://browser.example';
  const legacy = { ...pair, origin: 'https://other.example' };
  const raw = JSON.stringify([bookmark, legacy, { ...pair, profile }]);
  const list = savedComputers(raw, here);
  assert.deepEqual(list, [{ origin: bookmark, fingerprint: null }, legacy, { ...pair, profile }]);
  assert.equal(serializeComputers(list), raw);
  for (const invalid of [null, '', {}, profile.toUpperCase(), profile.replace('-4', '-5'), profile.replace('-8', '-7'), profile + '/']) {
    assert.deepEqual(savedComputers(JSON.stringify([{ ...pair, profile: invalid }]), here), [pair]);
  }
  assert.deepEqual(savedComputers(JSON.stringify([{ ...legacy, profile }, { ...pair, profile }]), here), [legacy, pair]);
  assert.equal(serializeComputers([{ origin: bookmark, fingerprint: null, profile }]), JSON.stringify([bookmark]));
});

test('Serve trust is restricted to exact Tailscale HTTPS origins', () => {
  assert.ok(isTailscaleServe('https://mac-1.tail42.ts.net'));
  for (const other of [null, 'https://mac.ts.net', 'https://mac.tail42.ts.net:7701',
    'https://mac.tail42.ts.net.attacker.invalid', 'https://user@mac.tail42.ts.net',
    'https://-mac.tail42.ts.net', 'http://mac.tail42.ts.net']) assert.equal(isTailscaleServe(other), false);
});

test('direct IP discovery works with DNS disabled and filters offline and non-Mac peers', () => {
  const mac = { name: 'studio', os: 'macOS', online: true, dns_name: null, ips: ['100.64.0.1'] };
  for (const ip of ['100.63.1.1', '100.128.1.1', '100.64.1.999', '100.64.1.2@evil', '127.0.0.1']) {
    assert.equal(tailnetIPv4([ip]), undefined);
  }
  assert.deepEqual(tailnetDirect({ self_ips: ['100.64.0.2'], devices: [
    mac, mac, { ...mac, ips: ['100.64.0.2'] }, { ...mac, os: 'iOS', ips: ['100.65.1.1'] },
    { ...mac, online: false, ips: ['100.65.1.2'] },
  ] }, here), [{ name: 'studio', origin: 'https://100.64.0.1:7701' }]);
});

test('Serve remembers only explicit profiles for canonical HTTPS names and never replaces a pin', () => {
  const origin = 'https://studio.tail42.ts.net';
  const profile = '35a12731-c7b5-48e5-819f-47cab67b2eee';
  const remembered = { origin, fingerprint: null, profile };
  const pin = { origin, fingerprint: 'ab'.repeat(32) };
  const read = (...entries: unknown[]) => savedComputers(JSON.stringify(entries), here);
  assert.deepEqual(savedComputers(serializeComputers([remembered]), here), [remembered]);
  assert.deepEqual(read({ origin, serve: true, profile }), [remembered]);
  assert.deepEqual(read({ origin, profile }, { origin, serve: true, profile: 'invalid' }), []);
  assert.deepEqual(read({ ...remembered, serve: true, fingerprint: 'broken' }), []);
  for (const host of ['https://studio.example', origin + ':7701', origin + '/']) {
    assert.deepEqual(read({ origin: host, serve: true, profile }), []);
  }
  const serve = { origin, serve: true, profile };
  assert.deepEqual(read(serve, origin), [remembered]);
  assert.deepEqual(read(pin, serve), [pin]);
  assert.deepEqual(read(serve, pin), [pin]);
});
